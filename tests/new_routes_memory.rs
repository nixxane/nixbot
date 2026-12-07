//! What a window remembers of failed searches stays bounded: at most 64 failures and 200 000
//! places they tell of, however many different requests fail. A synthetic region with two closed
//! rings of tiles: a small pocket (some 25 lattice places) and a large one of 1200 by 1200 (some
//! 3700). Every request starts in a pocket and wants a place outside, each with its own destination
//! and place to avoid (so none is answered from memory). The window's graph is off
//! (`NIX_ROUTE_NO_GRAPH`), a search has time enough to run dry (`NIX_ROUTE_PLAN_MS`) and failures
//! are kept for the whole test (`NIX_ROUTE_REMEMBER_MS`): every failure tells of every place of its pocket.

#[path = "new_routes_assets.rs"]
mod helper;

use helper::{RegionSpec, World};
use nix_native::{nav::Avoid, route_search, wire::Pos};

const REGION: u16 = 0x3434;

#[tokio::test(flavor = "multi_thread")]
async fn failures_remembered_are_bounded() {
    let dir = helper::test_data("memory");
    // SAFETY: the only test of this binary, before any search.
    unsafe {
        std::env::set_var("NIX_ROUTE_NO_GRAPH", "1");
        std::env::set_var("NIX_ROUTE_PLAN_MS", "60000");
        // Failures are forgotten after 20 s; on a slow machine the 140 requests take longer than that,
        // and the first ones would be gone before the bound is reached.
        std::env::set_var("NIX_ROUTE_REMEMBER_MS", "3600000");
    }
    let mut w = World::new(&dir);
    let ring = |lo: usize, hi: usize, x: usize, z: usize| {
        let edge = |v: usize| v == lo || v == hi;
        (edge(x) && (lo..=hi).contains(&z)) || (edge(z) && (lo..=hi).contains(&x))
    };
    w.region(REGION, &RegionSpec { blocked: Box::new(move |x, z| ring(10, 71, x, z) || ring(80, 86, x, z)), ..RegionSpec::open() }, true);
    let a = w.assets().await;
    let p = route_search::window(&a, REGION).await.expect("collision");
    let at = |x, z| Pos { region: REGION, x, y: 0.0, z };
    let mut i = 0;
    let mut fail_from = |start: Pos| {
        i += 1;
        let to = at(1850.0, 200.0 + 5.0 * i as f32);
        let local = p.local(&at(1900.0, 100.0 + 10.0 * i as f32)).expect("in the window");
        let avoid = [Avoid { x: local.0, z: local.1, r: 3.0 }];
        let r = p.plan(&start, &to, 0.0, &avoid, usize::MAX).expect("coverage");
        assert!(r.is_empty(), "request {i}: the pocket is closed");
        let (failures, places, _) = p.remembered();
        assert!(failures <= 64 && places <= 200_000, "after {i} requests: {failures} failures, {places} places");
        (failures, places)
    };
    // Many failures telling of few places: the number of failures is bounded.
    let mut most = 0;
    for _ in 0..70 {
        most = most.max(fail_from(at(1670.0, 1670.0)).0);
    }
    assert_eq!(most, 64, "each failure remembered, up to the bound");
    // Failures telling of many places: the places are bounded.
    let mut most = 0;
    for _ in 0..70 {
        most = most.max(fail_from(at(800.0, 800.0)).1);
    }
    assert!(most > 150_000, "{most}: the failures were remembered, up to the bound");
}
