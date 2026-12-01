//! While a window's graph is being built (held back here: `NIX_ROUTE_GRAPH_DELAY_MS`), a
//! destination that failed lately gets a short look only: a character asking again and again as it
//! walks does not search the whole time each time. Three by three synthetic regions split by a wall
//! of closed tiles from edge to edge, so that a search is cut off by its time (it does not run dry).

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::{Duration, Instant};

use helper::{RegionSpec, World};
use nix_native::{route_search, wire::Pos};

const CENTRE: u16 = 0x4848;

fn budget() -> Duration {
    Duration::from_millis(if cfg!(debug_assertions) { 2500 } else { 250 })
}

#[tokio::test(flavor = "multi_thread")]
async fn while_the_graph_is_built_a_failed_destination_gets_a_short_look() {
    let dir = helper::test_data("building");
    // SAFETY: the only test of this binary, before any search.
    unsafe { std::env::set_var("NIX_ROUTE_GRAPH_DELAY_MS", "600000") };
    let mut w = World::new(&dir);
    for dz in -1i32..=1 {
        for dx in -1i32..=1 {
            let r = (CENTRE as i32 + dx + 256 * dz) as u16;
            let wall = dx == 0;
            w.region(r, &RegionSpec { blocked: Box::new(move |x, _| wall && x == 48), ..RegionSpec::open() }, true);
        }
    }
    let a = w.assets().await;
    let p = route_search::window(&a, CENTRE).await.expect("collision");
    let at = |x, z| Pos { region: CENTRE, x, y: 0.0, z };
    let to = at(1500.0, 900.0);
    // The first: the whole time, and it asks for the graph (whose build is held back).
    let t = Instant::now();
    assert!(p.plan(&at(300.0, 300.0), &to, 0.0, &[], usize::MAX).unwrap().is_empty());
    assert!(t.elapsed() >= budget() / 2, "{:?}", t.elapsed());
    assert!(!p.graph_ready(Duration::ZERO));
    // Then twenty more from places 25 apart west of the wall (none answered from the memory of
    // another start, 24 at most): a tenth each.
    let t = Instant::now();
    for k in 1..=20 {
        assert!(p.plan(&at(300.0 + 25.0 * k as f32, 300.0), &to, 0.0, &[], usize::MAX).unwrap().is_empty());
    }
    let took = t.elapsed();
    // A tenth each is two budgets for twenty; the whole time each would be twenty.
    assert!(took <= budget() * 4, "{took:?} for twenty");
    // Another destination is looked for the whole time.
    let t = Instant::now();
    assert!(p.plan(&at(300.0, 1300.0), &at(1500.0, 1500.0), 0.0, &[], usize::MAX).unwrap().is_empty());
    assert!(t.elapsed() >= budget() / 2, "another destination: {:?}", t.elapsed());
}
