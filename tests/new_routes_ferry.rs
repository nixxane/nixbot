//! The level 19-24 spots south-west of Jangan, across the river from it: nav01's bounds cover them,
//! but its nodes stop at the river (the game's navigation has no walk across there). Once the route
//! data is in memory, such a pair is no walk and the journey takes Jangan's ferry. Synthetic route
//! files in this binary's own out folder (NIXDECK_OUT_DIR), as tests/new_routes_check.rs.

#[path = "new_routes_assets.rs"]
mod helper;

use std::{collections::HashSet, time::Instant};

use nix_native::{
    route,
    travel::{self, Journey, Part},
    wire::Pos,
};

fn rides(parts: &[Part]) -> Vec<(u32, u32, u64)> {
    parts.iter().filter_map(|p| if let Part::Ride { from, to, fee } = p { Some((*from, *to, *fee)) } else { None }).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spot_across_the_river_from_jangan_is_reached_by_the_ferry_once_the_route_data_is_read() {
    let dir = helper::test_data("ferry");
    // SAFETY: set before any route data is read; the only test of this binary.
    unsafe { std::env::set_var("NIXDECK_OUT_DIR", &dir) };
    let navdata = dir.join("navdata-cache");
    std::fs::create_dir_all(&navdata).unwrap();
    let write = |area: &str, nodes: &[(i32, i32, i16)], links: &[(u16, u16)]| {
        let m = route::meta(area).unwrap();
        std::fs::write(navdata.join(format!("{}-{}.bin", m.name, m.rev)), helper::nvl1(nodes, links)).unwrap();
    };
    // nav01: from Jangan west along the river bank to Jangan's west ferry (as the real data, no node
    // across). nav02: from the ferry's landing across the river to the level 20 spots.
    write("nav01", &[(323500, 187600, 0), (318000, 187800, 0), (313000, 187900, 0), (309500, 188000, 0)], &[(0, 1), (1, 2), (2, 3)]);
    write("nav02", &[(309760, 193480, 0), (309870, 193930, 0), (306300, 193660, 0), (304280, 193160, 0)], &[(0, 1), (1, 2), (2, 3)]);
    let jangan = Pos { region: 25000, x: 969.0, y: 0.0, z: 1369.0 };
    // The level 20 spot 26017:748:14 (leveling.json) and the level 21 one at 25758:919:1156.
    let spot = Pos { region: 26017, x: 748.0, y: 84.0, z: 14.0 };
    let other = Pos { region: 25758, x: 919.0, y: 22.0, z: 1156.0 };
    let names: Vec<&str> = route::common_areas(&jangan, &spot).iter().map(|m| m.name).collect();
    assert_eq!(names, vec!["nav01"], "only nav01's bounds cover Jangan and the spot");
    // Before the route data is read the bounds are all there is: a walk, as before.
    assert!(travel::on_foot(&jangan, &spot));
    // Read: nav01 has no node near the spot, so no walk; Jangan's ferry (3 -> 9, 500 gold) and a
    // walk from its landing.
    route::load_named("nav01").await.unwrap();
    route::load_named("nav02").await.unwrap();
    assert!(!route::joins(&jangan, &spot));
    assert!(!travel::on_foot(&jangan, &spot));
    assert!(!travel::on_foot(&jangan, &other));
    for to in [spot, other] {
        let plan = travel::plan_journey(&jangan, &to, &HashSet::new(), 1000, 20).expect("a journey");
        assert_eq!(rides(&plan), vec![(3, 9, 500)], "{plan:?}");
        assert_eq!(plan.last(), Some(&Part::OnFoot { to, teleporter: None }));
        assert!(Journey::begin(&jangan, &to, "the hunting spot", 1000, 20, Instant::now()).is_some());
    }
    // Without the fee: nothing (the walk is tried, as before).
    assert!(travel::plan_journey(&jangan, &spot, &HashSet::new(), 499, 20).is_none());
    assert!(Journey::begin(&jangan, &spot, "the hunting spot", 499, 20, Instant::now()).is_none());
    // Both ends on one bank stay a walk: Jangan and its ferry, the landing and the spots.
    let (ferry, landing) = (travel::teleporter(3).unwrap().pos(), travel::teleporter(9).unwrap().landing());
    assert!(travel::on_foot(&jangan, &ferry));
    assert!(travel::on_foot(&landing, &spot) && travel::on_foot(&landing, &other));
    assert!(route::joins(&landing, &other));
}
