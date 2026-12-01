//! Requests and graph steps answered while a window has no graph (`NIX_ROUTE_NO_GRAPH`: the search
//! alone), on the cached live data: ways the search once gave up on although they exist.
//! Skipped (with a line saying so) without out/asset-cache or the route data.

#[path = "new_routes_assets.rs"]
mod helper;

use std::sync::Arc;

use nix_native::{nav::Product, route, route_search::{self, StepCheck}, wire::Pos};

async fn ready(areas: &[&str]) -> bool {
    helper::test_data("nograph");
    // SAFETY: the same for every test of this binary, before any search.
    unsafe { std::env::set_var("NIX_ROUTE_NO_GRAPH", "1") };    helper::assets_if_cached().await.is_some() && areas.iter().all(|a| helper::navdata_cached(a))
}

async fn window(region: u16) -> Arc<Product> {
    let a = helper::assets().await;
    route_search::window(&a, region).await.expect("collision")
}

#[tokio::test(flavor = "multi_thread")]
async fn ways_found_by_the_search_alone_each_time() {
    if !ready(&[]).await {
        return;
    }
    let p = |region, x, y, z| Pos { region, x, y, z };
    for (from, to) in [
        // A way found but, as first handed out, not walking.
        (p(0x5c94, 850.0, 630.0, 1820.0), p(0x5d95, 1300.0, 937.0, 940.0)),
        // The destination's side runs dry at once; the start's own moves get there.
        (p(0x5ca4, 1840.0, 390.2, 1040.0), p(0x5ca4, 2081.0, 394.0, 819.0)),
        // A side ran dry after 3066 places although a way exists.
        (p(0x62aa, 480.0, 13.7, 1260.0), p(0x62a9, 1040.0, 30.0, 1040.0)),
    ] {
        let w = window(from.region).await;
        for k in 0..2 {
            let route = w.plan(&from, &to, 0.0, &[], 60000).expect("coverage");
            assert!(!route.is_empty(), "{from:?} -> {to:?}: no way (try {k})");
            assert!(route.last().unwrap().dist(&to).unwrap() <= 5.0, "{route:?}");
            assert!(w.walks_through(&from, &route), "{route:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn graph_steps_once_refused_for_good_walk() {
    if !ready(&["nav01", "nav03"]).await {
        return;
    }
    // (u, v, both ways). 1464 -> 1436 climbs a cliff of 350 and has no way at all.
    let steps: [(&str, usize, usize, bool); 9] = [
        ("nav01", 1436, 1464, false),
        ("nav01", 10843, 10844, false),
        ("nav01", 11092, 11186, true),
        ("nav03", 6105, 6166, false),
        ("nav03", 6981, 7073, false),
        ("nav03", 8378, 8447, false),
        ("nav03", 8548, 8463, false),
        ("nav03", 8561, 8451, false),
        ("nav03", 8853, 8868, false),
    ];
    let mut wrong = vec![];
    for (area, u, v, both) in steps {
        let g = route::load_named(area).await.expect(area);
        let node = |i: usize| g.node_pose(i, g.y[i] as f32).unwrap();
        for (a, b) in [(u, v), (v, u)].into_iter().take(if both { 2 } else { 1 }) {
            let w = window(node(a).region).await;
            let got = w.edge_walks(&node(a), &node(b));
            if got != StepCheck::Walks {
                wrong.push(format!("{area} {a} -> {b}: {got:?} ({:?} -> {:?})", node(a), node(b)));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
