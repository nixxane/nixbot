//! The route graph (route.rs): a real area decodes, a corridor plans inside it, and
//! a trip between two areas has none (the walker then uses legs). Fetches nav03 on first use (cached under out/navdata-cache).

use nix_native::{route, wire::Pos};

fn hotan() -> Pos {
    Pos { region: 0x5c87, x: 1138.0, y: 244.0, z: 153.0 }
}
fn dead_end() -> Pos {
    Pos { region: 0x5b7c, x: 1680.0, y: 0.0, z: 840.0 }
}
fn spot() -> Pos {
    Pos { region: 0x5c70, x: 200.0, y: 0.0, z: 901.0 }
}

#[tokio::test]
#[ignore = "network: route data"]
async fn nav03_decodes_and_plans_hotan_to_the_west_bridge_road() {
    let area = route::common_area(&hotan(), &dead_end()).expect("one area covers both");
    assert_eq!(area.name, "nav03");
    let g = route::load(area).await.expect("nav03 loads");
    assert_eq!(g.count, area.nodes as usize, "node count as the index says");
    let plan = route::plan(&hotan(), &dead_end()).expect("a corridor");
    assert_eq!(plan.area, "nav03");
    assert!(plan.points.len() > 20 && plan.length > 18_000.0, "{} points, {} units", plan.points.len(), plan.length);
    // Waypoints are thinned to short steps the local planner can walk.
    for w in plan.points.windows(2) {
        assert!(w[0].dist(&w[1]).unwrap() <= 460.0);
    }
}

#[test]
fn no_area_joins_the_dead_end_and_the_spot() {
    assert!(route::common_area(&dead_end(), &spot()).is_none());
    assert_eq!(route::area_for(&dead_end()).map(|a| a.name), Some("nav03"));
    assert_eq!(route::area_for(&spot()).map(|a| a.name), Some("nav06"));
}
