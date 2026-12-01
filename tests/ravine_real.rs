//! The first bridge over the Dead Ravine (Tarim Basin, 0x5f93, south-west of Donwhang), on the
//! real collision (public asset packs, kept in out/asset-cache) and sBot's nav02 (out/navdata-cache).
//!
//! The bridge deck stands about 1000 over the ravine floor, and sBot's flat graph links deck nodes
//! to floor nodes beneath them (3387 on the floor to 3292 over the deck's west end; 3319 to 3251
//! towards its east end). Each of those edges walked on one level, so the route check passed a
//! corridor along the ravine floor that then had to "step" onto the deck, and a walk from
//! Donwhang to the plateau spots ends under the bridge: 0x5f93 (1200, 650), (1050, 850), (650, 1250).

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use nix_native::{
    assets::Assets,
    nav::{self, region_delta},
    route_search::{self, StepCheck},
    route,
    walk::{Step, Walk},
    wire::Pos,
};

async fn assets() -> Arc<Assets> {
    let cache = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("asset-cache");
    Assets::open(reqwest::Client::new(), "https://opensro.online", Some(cache)).await.expect("asset manifest")
}

async fn window(assets: &Assets, region: u16) -> Arc<nav::Product> {
    let p = route_search::window(assets, region).await.expect("collision");
    assert!(p.clipper_ready(), "clipper refused: {:?}", p.clip_error);
    p
}

/// Node `i` of the graph at its own height.
fn node(g: &route::Graph, i: usize) -> Pos {
    g.node_pose(i, g.y[i] as f32).unwrap()
}

/// A level 38 spot on the plateau east of the bridge (leveling.json).
const SPOT: Pos = Pos { region: 0x5f94, x: 805.0, y: 1100.0, z: 366.0 };

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_floor_to_deck_edge_does_not_walk() {
    let assets = assets().await;
    let g = route::load_named("nav02").await.expect("nav02");
    let p = window(&assets, 0x5f93).await;
    // The deck and the floor under it.
    let deck = node(&g, 3274);
    assert!((p.floors_y(&deck)[0] - 1010.0).abs() < 5.0 && p.terrain_y(&deck).unwrap() < -200.0, "{deck:?}");
    // Floor to deck: the walk ends under the deck, never on it.
    for (u, v) in [(3387, 3292), (3251, 3164), (3251, 3219)] {
        assert_eq!(p.edge_walks(&node(&g, u), &node(&g, v)), StepCheck::Blocked, "{u} -> {v}");
    }
    // Along the deck, and along the ravine floor (3251 stands on it, whatever its graph height),
    // the edges still walk.
    for (u, v) in [(3292, 3274), (3274, 3219), (3219, 3164), (3350, 3274), (3492, 3387), (3319, 3251)] {
        assert_eq!(p.edge_walks(&node(&g, u), &node(&g, v)), StepCheck::Walks, "{u} -> {v}");
    }
}

/// A checked walk (as long walks take it), the server simulated by the
/// client's clipper: 5 units per 100 ms along each move, each step clipped (the stall at the
/// deck's east end, 0x5f93 (1440, 684), stands only where such short steps stop).
/// Ok(the pose it arrived at) or Err(why).
async fn walk(assets: &Arc<Assets>, windows: &mut HashMap<u16, Arc<nav::Product>>, start: Pos, spot: Pos) -> Result<Pos, String> {
    let t0 = std::time::Instant::now();
    let mut walk = Walk::start_routed(spot, &start, "the spot", t0, 0.0).unwrap();
    let (mut pose, mut clock, mut target, mut notes) = (start, t0, None::<Pos>, vec![]);
    let trace = std::env::var("RAVINE_TRACE").is_ok();
    while clock.duration_since(t0) < Duration::from_secs(40 * 60) {
        if !windows.contains_key(&pose.region) {
            let w = window(assets, pose.region).await;
            windows.insert(pose.region, w);
        }
        let w = windows[&pose.region].clone();
        let step = walk.tick(Some(&w), &pose, clock);
        let fresh: Vec<String> = walk.notes.drain(..).collect();
        if trace {
            for n in &fresh {
                eprintln!("{:.1} {n}", clock.duration_since(t0).as_secs_f32());
            }
        }
        notes.extend(fresh);
        match step {
            Step::Move(m) => {
                if trace {
                    eprintln!("{:.1} at {:x}({:.1},{:.1},{:.1}) move {:x}({:.0},{:.0},{:.0})", clock.duration_since(t0).as_secs_f32(), pose.region, pose.x, pose.y, pose.z, m.region, m.x, m.y, m.z);
                }
                target = Some(m)
            }
            Step::Done => {
                eprintln!("from {start:?}: {:.0}s; {notes:?}", clock.duration_since(t0).as_secs_f32());
                if notes.iter().any(|n| n.contains("walking in legs")) {
                    return Err(format!("arrived off the checked corridor: {notes:?}"));
                }
                return Ok(pose);
            }
            Step::Stop(e) => return Err(format!("stopped at {pose:?}: {e}; {notes:?}")),
            Step::Idle => {}
        }
        if walk.planning() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        if let Some(t) = target {
            let d = region_delta(&pose, &t).unwrap();
            let len = d.0.hypot(d.1);
            if len > 0.5 {
                let s = len.min(5.0) / len;
                let step = Pos { x: pose.x + d.0 * s, z: pose.z + d.1 * s, ..pose };
                pose = w.clip_pose(&pose, &step).unwrap_or(pose);
            }
        }
        clock += Duration::from_millis(100);
    }
    Err(format!("still walking at {pose:?}; {notes:?}"))
}

/// `at` on the terrain.
async fn ground(assets: &Assets, at: Pos) -> Pos {
    Pos { y: window(assets, at.region).await.terrain_y(&at).unwrap(), ..at }
}

/// The checked corridor from the Donwhang side to the plateau spot climbs the road and crosses on
/// the deck, from places on the ravine floor too.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_walk_from_the_ravine_floor_reaches_the_plateau_spot() {
    let assets = assets().await;
    route::set_assets(assets.clone());
    let mut windows = HashMap::new();
    // On the corridor from Donwhang (nav02 node 3820), and on the floor under the deck.
    let at = |region, x, z| Pos { region, x, y: 0.0, z };
    for start in [at(0x6093, 1660.0, 260.0), at(0x5f93, 1160.0, 1040.0), at(0x5f93, 1050.0, 850.0), at(0x5f93, 650.0, 1250.0)] {
        let start = ground(&assets, start).await;
        let end = walk(&assets, &mut windows, start, SPOT).await.unwrap_or_else(|e| panic!("from {start:?}: {e}"));
        assert!((end.y - SPOT.y).abs() < 40.0, "on the plateau: {end:?}");
    }
}

/// Westward over the bridge (from the plateau east of it to a level 36 spot). sBot's
/// line onto the deck's east end (z 680) meets a seam at x 1440 that the server's short steps do
/// not cross: every move west, sBot's node or the collision map's, leaves the character there. A step aside crosses beside it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_walk_west_over_the_bridge_reaches_the_spot() {
    let assets = assets().await;
    route::set_assets(assets.clone());
    let mut windows = HashMap::new();
    let spot = Pos { region: 0x6092, x: 1271.0, y: 945.0, z: 185.0 };
    let start = ground(&assets, Pos { region: 0x5f93, x: 1610.0, y: 0.0, z: 700.0 }).await;
    let p = window(&assets, 0x5f93).await;
    // The seam: short steps west along z 684 stop at it, a longer one crosses.
    let seam = Pos { region: 0x5f93, x: 1440.01, y: 1115.7401, z: 683.58325 };
    assert!(p.clip_pose(&seam, &Pos { x: seam.x - 5.0, ..seam }).unwrap().dist(&seam).unwrap() < 0.1);
    assert!(p.clip_pose(&seam, &Pos { x: seam.x - 20.0, ..seam }).unwrap().x < 1421.0);
    walk(&assets, &mut windows, start, spot).await.unwrap_or_else(|e| panic!("from {start:?}: {e}"));
}

/// Hotan (0x5c87): from sBot's node (750, 1000) by the potion merchant the way out is open on the
/// collision.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network: reads the game's asset manifest from the network"]
async fn a_walk_out_of_hotan_from_the_merchant_reaches_the_spot() {
    let assets = assets().await;
    route::set_assets(assets.clone());
    let mut windows = HashMap::new();
    let spot = Pos { region: 0x5a88, x: 1743.0, y: 90.0, z: 323.0 };
    for (x, z) in [(749.6, 999.6), (844.0, 1055.0)] {
        let start = ground(&assets, Pos { region: 0x5c87, x, y: 0.0, z }).await;
        walk(&assets, &mut windows, start, spot).await.unwrap_or_else(|e| panic!("from {start:?}: {e}"));
    }
}
