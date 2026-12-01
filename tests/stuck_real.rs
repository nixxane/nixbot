//! Places where characters get stuck, on the real collision (public asset packs, kept in
//! out/asset-cache): pressed against a rim or an object seam, where
//! the nearest way on is refused while another, a few steps round, is open.

use std::{path::PathBuf, sync::Arc};

use nix_native::{
    assets::Assets,
    nav::{self, region_delta},
    route_search,
    walk::{Step, Walk},
    wire::Pos,
};

async fn window(region: u16) -> Arc<nav::Product> {
    let cache = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("asset-cache");
    let assets = Assets::open(reqwest::Client::new(), "https://opensro.online", Some(cache)).await.expect("asset manifest");
    let p = route_search::window(&assets, region).await.expect("collision");
    assert!(p.clipper_ready(), "clipper refused: {:?}", p.clip_error);
    p
}

/// A new character appears on Jangan's palace terrace (height 20); the straight move to the
/// potion merchant stops on its south rim.
const SPAWN: Pos = Pos { region: 0x62a8, x: 960.0, y: 20.0, z: 458.0 };
const MERCHANT: Pos = Pos { region: 0x61a8, x: 1562.0, y: 0.0, z: 1440.0 };
const SQUARE: Pos = Pos { region: 0x61a8, x: 969.0, y: 0.0, z: 1369.0 };
const RIM: Pos = Pos { region: 0x62a8, x: 1155.0, y: 19.674643, z: 296.08 };

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn the_palace_rim_has_a_way_down() {
    let p = window(0x62a8).await;
    let stop = p.clip_pose(&SPAWN, &MERCHANT).expect("a clipped move");
    assert!((stop.z - 296.0).abs() < 1.0 && (stop.y - 19.7).abs() < 0.5, "the straight move ends on the rim: {stop:?}");
    for from in [RIM, stop] {
        let route = p.plan(&from, &SQUARE, 0.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty(), "a way from the rim at {from:?}");
        assert!(route.last().unwrap().dist(&SQUARE).unwrap() <= 5.0, "{route:?}");
        let route = p.plan(&from, &MERCHANT, 12.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty(), "a way to the merchant from {from:?}");
    }
}

/// The walk from the rim to the square, the server simulated by the client's clipper (5 units
/// per 100 ms along each move).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_walk_from_the_palace_rim_reaches_the_square() {
    let p = window(0x62a8).await;
    let t0 = std::time::Instant::now();
    let mut walk = Walk::start(SQUARE, &RIM, "the Jangan square", t0).unwrap();
    let (mut pose, mut clock, mut target, mut notes) = (RIM, t0, None::<Pos>, vec![]);
    let mut done = false;
    for _ in 0..1200 {
        match walk.tick(Some(&p), &pose, clock) {
            Step::Move(m) => target = Some(m),
            Step::Done => {
                done = true;
                break;
            }
            Step::Stop(e) => panic!("stopped at {pose:?}: {e}; {notes:?}"),
            Step::Idle => {}
        }
        notes.extend(walk.notes.drain(..));
        if let Some(t) = target {
            let d = region_delta(&pose, &t).unwrap();
            let len = d.0.hypot(d.1);
            if len > 0.5 {
                let s = len.min(5.0) / len;
                let step = Pos { x: pose.x + d.0 * s, z: pose.z + d.1 * s, ..pose };
                pose = p.clip_pose(&pose, &step).unwrap_or(pose);
                // Region frames: the clipper answers in the step's region.
            }
        }
        clock += std::time::Duration::from_millis(100);
    }
    assert!(done, "reached the square; at {pose:?}; {notes:?}");
}

/// North-east of Jangan (0x64ab) the corridor climbs stairs whose top pieces meet in a seam the
/// clipper does not cross straight; a route from the seam goes round it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_stair_seam_has_a_way_on() {
    let p = window(0x64ab).await;
    let node = Pos { region: 0x64ab, x: 1450.0, y: 243.4, z: 280.0 };
    for from in [Pos { region: 0x64ab, x: 1575.3, y: 241.0, z: 485.85 }, Pos { region: 0x64ab, x: 1630.0, y: 211.0, z: 490.0 }, Pos { region: 0x64ab, x: 1590.0, y: 232.9, z: 510.0 }] {
        let route = p.plan(&from, &node, 0.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty(), "a way from {from:?}");
        assert!(p.walks_through(&from, &route), "the clipper walks it: {route:?}");
    }
}
