//! The windows of neighbouring regions hold one copy of each region they both cover (a window
//! spans its region and the eight around it), and the memory report counts it once. A synthetic
//! world of three regions side by side (tests/new_routes_assets.rs); the windows are found as the
//! fleet finds them (`route_search::window`), and the answers are those of a window built alone.

#[path = "new_routes_assets.rs"]
mod helper;

use helper::{RegionSpec, World};
use nix_native::{nav, route_search, wire::Pos};

const WEST: u16 = 0x3010;
const MIDDLE: u16 = 0x3011;
const EAST: u16 = 0x3012;
/// Alone: open, no neighbours.
const LONE: u16 = 0x3020;

#[tokio::test(flavor = "multi_thread")]
async fn neighbouring_windows_share_the_regions_they_both_cover() {
    let dir = helper::test_data("window-sharing");
    let mut w = World::new(&dir);
    w.region(WEST, &RegionSpec::open(), true);
    // A closed tile and a wall in the middle region, so its grid is not that of the others.
    w.region(MIDDLE, &RegionSpec { blocked: Box::new(|x, z| (x, z) == (10, 10)), walls: vec![((500.0, 160.0), (600.0, 160.0))], ..RegionSpec::open() }, true);
    w.region(EAST, &RegionSpec::open(), true);
    w.region(LONE, &RegionSpec::open(), true);
    let a = w.assets().await;
    let build = |r| {
        let a = a.clone();
        async move { tokio::time::timeout(std::time::Duration::from_secs(60), route_search::window(&a, r)).await.expect("in time").expect("a window") }
    };
    let west = build(WEST).await;
    let middle = build(MIDDLE).await;
    let east = build(EAST).await;
    assert_eq!((west.regions().len(), middle.regions().len(), east.regions().len()), (2, 3, 2));
    assert!(west.same_grid(&middle, WEST) && west.same_grid(&middle, MIDDLE), "west and middle cover both");
    assert!(middle.same_grid(&east, MIDDLE) && west.same_grid(&east, MIDDLE), "every window covering the middle holds one copy");
    assert!(!west.same_grid(&east, EAST), "the west window does not cover the east region");
    assert_eq!(nav::grids_held(), 3, "three regions, three grids");
    // The report counts a shared grid once: less than the windows each counted whole.
    let whole: usize = [&west, &middle, &east].iter().map(|p| p.heap_bytes().total()).sum();
    let grid = west.heap_bytes().grids / 2;
    let counted = route_search::windows_bytes();
    assert!(counted < whole && whole - counted >= 3 * grid * 9 / 10, "{counted} of {whole} ({grid} a grid)");
    // The shared middle grid answers as it does in its own window: the closed tile and the wall.
    let at = |x, z| Pos { region: MIDDLE, x, y: 0.0, z };
    for p in [&west, &middle, &east] {
        let open = |x: f32, z: f32| {
            let l = p.local(&at(x, z)).unwrap();
            p.open(l.0, l.1, &[])
        };
        assert!(!open(210.0, 210.0), "{:#06x}: the closed tile", p.region);
        assert!(open(250.0, 250.0), "{:#06x}: an open tile", p.region);
        let (a, b) = (p.local(&at(550.0, 150.0)).unwrap(), p.local(&at(550.0, 170.0)).unwrap());
        assert!(!p.clear(a, b, &[]), "{:#06x}: across the wall", p.region);
    }
    // A window's graph keeps no room it grew into: one node per lattice point of the open region
    // (96 by 96), some 60 bytes each and the cell starts (with the room, some 1 MB).
    let lone = build(LONE).await;
    let ready = {
        let p = lone.clone();
        tokio::time::timeout(std::time::Duration::from_secs(120), tokio::task::spawn_blocking(move || p.graph_ready(std::time::Duration::from_secs(100)))).await.expect("in time").unwrap()
    };
    assert!(ready, "the graph was built");
    let nodes = 96 * 96;
    assert_eq!(lone.heap_bytes().graph, (nodes + 1) * 4 + nodes * (4 + 8 + 8 + 32 + 4 + 4));
}
