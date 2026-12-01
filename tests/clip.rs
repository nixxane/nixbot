//! The client's movement clipper (clip.rs) and the route search on the live Hotan window
//! (region 0x5c87, read from the public asset packs and kept in out/asset-cache).

use std::{path::PathBuf, sync::Arc};

use nix_native::{assets::Assets, nav, route_search, wire::Pos};
use serde_json::Value;

const HOTAN: u16 = 0x5c87;
/// The arrival point, standing on the town deck (terrain 232.1 under it).
const START: Pos = Pos { region: HOTAN, x: 1138.0, y: 244.28664, z: 153.0 };

async fn hotan() -> Arc<nav::Product> {
    let cache = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("asset-cache");
    let assets = Assets::open(reqwest::Client::new(), "https://opensro.online", Some(cache)).await.expect("asset manifest");
    let p = route_search::window(&assets, HOTAN).await.expect("Hotan collision");
    assert!(p.clipper_ready(), "clipper refused: {:?}", p.clip_error);
    p
}

fn pos(v: &Value) -> Pos {
    Pos { region: v["regionId"].as_u64().unwrap() as u16, x: v["x"].as_f64().unwrap() as f32, y: v["y"].as_f64().unwrap() as f32, z: v["z"].as_f64().unwrap() as f32 }
}

/// The flat grid's town box: the bounds its flood fill reaches from the arrival point.
fn in_town(p: &Pos) -> bool {
    let (x, z) = nav::region_delta(&Pos { region: HOTAN, x: 0.0, y: 0.0, z: 0.0 }, p).unwrap();
    (0.0..=2260.0).contains(&x) && (-660.0..=1620.0).contains(&z)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn clip_on_open_deck_reaches_the_target() {
    let p = hotan().await;
    for (dx, dz) in [(200.0, 0.0), (0.0, 200.0), (-200.0, 0.0), (40.0, 40.0)] {
        let to = Pos { x: START.x + dx, z: START.z + dz, ..START };
        let got = p.clip_pose(&START, &to).expect("a clipped move");
        assert!(got.dist(&to).unwrap() < 0.01, "({dx},{dz}) stopped at {got:?}");
        assert!((got.y - 244.29).abs() < 0.1, "stays on the deck: {got:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn clip_into_the_town_wall_stops_short() {
    let p = hotan().await;
    // Straight west through the town's west wall: the clip rests inside the town.
    let to = Pos { x: START.x - 1500.0, ..START };
    let got = p.clip_pose(&START, &to).expect("a clipped move");
    let left = got.dist(&to).unwrap();
    assert!(left > 100.0, "walked through the wall: {got:?}");
    assert!(got.dist(&START).unwrap() > 1.0 && in_town(&got), "rests inside the town: {got:?}");
    // The same move again from where it rested goes no further.
    let again = p.clip_pose(&got, &to).expect("a clipped move");
    assert!(again.dist(&got).unwrap() < 1.0, "{again:?}");
}

/// 400 clips recorded from the upstream clipper.ts on the same product (100 refused, 150 stopped
/// short, 150 through): the port gives the same rest pose.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn clip_matches_the_upstream_clipper() {
    let p = hotan().await;
    let data: Value = serde_json::from_str(include_str!("data/clip-hotan.json")).unwrap();
    let probes = data["probes"].as_array().unwrap();
    assert_eq!(probes.len(), 400);
    let mut wrong = vec![];
    for (i, pr) in probes.iter().enumerate() {
        let want = (!pr["got"].is_null()).then(|| pos(&pr["got"]));
        let got = p.clip_pose(&pos(&pr["from"]), &pos(&pr["to"]));
        let ok = match (want, got) {
            (None, None) => true,
            (Some(w), Some(g)) => w.dist(&g).is_some_and(|d| d < 1e-3) && (w.y - g.y).abs() < 1e-3,
            _ => false,
        };
        if !ok {
            wrong.push((i, want, got));
        }
    }
    assert!(wrong.is_empty(), "{} of {} differ, first {:?}", wrong.len(), probes.len(), wrong.first());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_route_leaves_hotan() {
    let p = hotan().await;
    // The west bridge end at the window edge (y 12.5), well outside the town box.
    let goal = Pos { region: 0x5c86, x: 40.0, y: 12.5, z: 520.0 };
    assert!(!in_town(&goal));
    // The flat grid closes the town: no route.
    assert_eq!(p.plan_tiles(&START, &goal, 0.0, &[], 60000).map(|r| r.len()), Some(0));
    // The clipper finds one, and every stretch of it walks.
    let route = p.way_by_clipper(&START, &goal, 0.0, &[]);
    assert!(!route.is_empty(), "no clipper route out of Hotan");
    assert!(route.last().unwrap().dist(&goal).unwrap() <= 5.0, "ends at {:?}", route.last());
    assert!(route.iter().any(|q| !in_town(q)));
    assert!(p.walks_through(&START, &route));
    // The flat route fails, so the clipper's route answers.
    let planned = p.plan(&START, &goal, 0.0, &[], 60000).expect("coverage");
    assert!(!planned.is_empty() && planned.last().unwrap().dist(&goal).unwrap() <= 5.0);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn walks_through_refuses_a_flat_route_through_a_wall() {
    let p = hotan().await;
    // A straight route west through the wall: the clipper's check stops it.
    let to = Pos { x: START.x - 1500.0, ..START };
    assert!(!p.walks_through(&START, &[to]));
    assert!(p.walks_through(&START, &[Pos { x: START.x + 200.0, ..START }]));
}
