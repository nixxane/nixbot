//! A window's graph build that panics gives its building slot back (one graph is built at a time:
//! a slot kept would keep every other window from its graph). Synthetic regions, each split by a
//! wall of closed tiles; `NIX_ROUTE_GRAPH_PANIC` names the region whose build panics.

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::Duration;

use helper::{RegionSpec, World};
use nix_native::{route_search, wire::Pos};

const FAILS: u16 = 0x3030;
const BUILDS: u16 = 0x3038;

fn split() -> RegionSpec {
    RegionSpec { blocked: Box::new(|x, _| x == 48), ..RegionSpec::open() }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_graph_build_that_panics_gives_its_slot_back() {
    let dir = helper::test_data("graph_panic");
    // SAFETY: the only test of this binary, before any search.
    unsafe { std::env::set_var("NIX_ROUTE_GRAPH_PANIC", format!("{FAILS:#06x}")) };
    let mut w = World::new(&dir);
    w.region(FAILS, &split(), true);
    w.region(BUILDS, &split(), true);
    let a = w.assets().await;
    let p = route_search::window(&a, FAILS).await.expect("collision");
    // Requests across the wall find nothing, and each asks for the window's graph: its build
    // panics.
    let at = |x, z| Pos { region: FAILS, x, y: 0.0, z };
    for z in [300.0, 900.0, 1500.0] {
        let r = p.plan(&at(300.0, z), &at(1500.0, z), 0.0, &[], usize::MAX).expect("coverage");
        assert!(r.is_empty());
    }
    assert!(!p.graph_ready(Duration::from_millis(500)), "a build that panics gives no graph");
    // Another window's graph is built all the same.
    let q = route_search::window(&a, BUILDS).await.expect("collision");
    assert!(q.graph_ready(Duration::from_secs(120)), "the slot was not given back");
    let b = |x, z| Pos { region: BUILDS, x, y: 0.0, z };
    assert!(q.plan(&b(300.0, 300.0), &b(1500.0, 300.0), 0.0, &[], usize::MAX).expect("coverage").is_empty());
}
