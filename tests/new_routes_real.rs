//! SPEC 3 hard spots and SPEC 4 on the live collision data: the game's asset members kept in
//! out/asset-cache and sBot's route data in out/navdata-cache, read without the network (the asset
//! manifest is made from the cache by tests/new_routes_assets.rs).
//!
//! The walks are simulated as the kept tests do: the server walks each move in clipped steps of 5.

#[path = "new_routes_assets.rs"]
mod helper;

use std::{collections::HashMap, sync::Arc, time::Duration};

use nix_native::{
    assets::Assets,
    nav::{self, region_delta},
    route,
    route_search::{self, StepCheck},
    walk::{Step, Walk},
    wire::Pos,
};

async fn assets() -> Arc<Assets> {
    helper::test_data("real");
    helper::assets().await
}

/// The cached map files are here (else the test says it is skipped and does nothing).
async fn cached() -> bool {
    helper::test_data("real");
    helper::assets_if_cached().await.is_some()
}

/// The cached map files and these areas' route data are here.
async fn here(areas: &[&str]) -> bool {
    cached().await && areas.iter().all(|a| helper::navdata_cached(a))
}

async fn window(region: u16) -> Arc<nav::Product> {
    let a = assets().await;
    let p = route_search::window(&a, region).await.expect("collision");
    assert!(p.clipper_ready(), "clipper refused: {:?}", p.clip_error);
    p
}

const HOTAN: u16 = 0x5c87;
/// Hotan's arrival point, on the town deck.
const ARRIVAL: Pos = Pos { region: HOTAN, x: 1138.0, y: 244.28664, z: 153.0 };
const BRIDGE_END: Pos = Pos { region: 0x5c86, x: 40.0, y: 12.5, z: 520.0 };
const SPAWN: Pos = Pos { region: 0x62a8, x: 960.0, y: 20.0, z: 458.0 };
const MERCHANT: Pos = Pos { region: 0x61a8, x: 1562.0, y: 0.0, z: 1440.0 };
const SQUARE: Pos = Pos { region: 0x61a8, x: 969.0, y: 0.0, z: 1369.0 };
const RIM: Pos = Pos { region: 0x62a8, x: 1155.0, y: 19.674643, z: 296.08 };
const SEAM_NODE: Pos = Pos { region: 0x64ab, x: 1450.0, y: 243.4, z: 280.0 };
const SEAM_STARTS: [Pos; 3] = [
    Pos { region: 0x64ab, x: 1575.3, y: 241.0, z: 485.85 },
    Pos { region: 0x64ab, x: 1630.0, y: 211.0, z: 490.0 },
    Pos { region: 0x64ab, x: 1590.0, y: 232.9, z: 510.0 },
];
/// A level 38 spot on the plateau east of the Dead Ravine's first bridge.
const PLATEAU: Pos = Pos { region: 0x5f94, x: 805.0, y: 1100.0, z: 366.0 };

fn in_hotan(p: &Pos) -> bool {
    let (x, z) = region_delta(&Pos { region: HOTAN, x: 0.0, y: 0.0, z: 0.0 }, p).unwrap();
    (0.0..=2260.0).contains(&x) && (-660.0..=1620.0).contains(&z)
}

/// The kept walker on one window from `from` to `to`, the server simulated by the clipper: 5 units
/// per 100 ms along each move. Ok(where it arrived) or Err(why).
fn walk_on(p: &nav::Product, from: Pos, to: Pos, stop: f32) -> Result<Pos, String> {
    let t0 = std::time::Instant::now();
    let mut walk = Walk::start(to, &from, "there", t0).unwrap().with_stop(stop);
    let (mut pose, mut clock, mut target, mut notes) = (from, t0, None::<Pos>, vec![]);
    for _ in 0..3000 {
        match walk.tick(Some(p), &pose, clock) {
            Step::Move(m) => target = Some(m),
            Step::Done => return Ok(pose),
            Step::Stop(e) => return Err(format!("stopped at {pose:?}: {e}; {notes:?}")),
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
            }
        }
        clock += Duration::from_millis(100);
    }
    Err(format!("still walking at {pose:?}; {notes:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cached_collision_is_the_game_clippers() {
    if !cached().await {
        return;
    }
    // The upstream clipper's 400 recorded moves on Hotan's window come out the same: the cache
    // and the manifest made from it are the game's data.
    let p = window(HOTAN).await;
    let data: serde_json::Value = serde_json::from_str(include_str!("data/clip-hotan.json")).unwrap();
    let pos = |v: &serde_json::Value| Pos { region: v["regionId"].as_u64().unwrap() as u16, x: v["x"].as_f64().unwrap() as f32, y: v["y"].as_f64().unwrap() as f32, z: v["z"].as_f64().unwrap() as f32 };
    let wrong = data["probes"].as_array().unwrap().iter().filter(|pr| {
        let want = (!pr["got"].is_null()).then(|| pos(&pr["got"]));
        match (want, p.clip_pose(&pos(&pr["from"]), &pos(&pr["to"]))) {
            (None, None) => false,
            (Some(w), Some(g)) => !(w.dist(&g).is_some_and(|d| d < 1e-3) && (w.y - g.y).abs() < 1e-3),
            _ => true,
        }
    }).count();
    assert_eq!(wrong, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn hotan_from_the_arrival_point_to_the_bridge_end() {
    if !cached().await {
        return;
    }
    let p = window(HOTAN).await;
    assert!(!in_hotan(&BRIDGE_END));
    assert_eq!(p.plan_tiles(&ARRIVAL, &BRIDGE_END, 0.0, &[], 60000).map(|r| r.len()), Some(0), "the tile map shows a closed town");
    let way = p.way_by_clipper(&ARRIVAL, &BRIDGE_END, 0.0, &[]);
    assert!(!way.is_empty());
    assert!(way.last().unwrap().dist(&BRIDGE_END).unwrap() <= 5.0);
    assert!(way.iter().any(|q| !in_hotan(q)));
    assert!(p.walks_through(&ARRIVAL, &way));
    let route = p.plan(&ARRIVAL, &BRIDGE_END, 0.0, &[], 60000).expect("coverage");
    assert!(!route.is_empty() && route.last().unwrap().dist(&BRIDGE_END).unwrap() <= 5.0);
    assert!(p.walks_through(&ARRIVAL, &route), "every stretch walks");
    // The kept walker walks it, in clipped steps of 5.
    let end = walk_on(&p, ARRIVAL, BRIDGE_END, 12.0).unwrap();
    assert!(end.dist(&BRIDGE_END).unwrap() <= 12.0);
    // A straight move through the town wall: refused by walks_through.
    assert!(!p.walks_through(&ARRIVAL, &[Pos { x: ARRIVAL.x - 1500.0, ..ARRIVAL }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn jangan_palace_from_the_spawn_and_the_rim_to_the_square_and_the_merchant() {
    if !cached().await {
        return;
    }
    let p = window(0x62a8).await;
    let stop = p.clip_pose(&SPAWN, &MERCHANT).expect("a clipped move");
    assert!((stop.z - 296.0).abs() < 1.0 && (stop.y - 19.7).abs() < 0.5, "the straight move ends on the south rim: {stop:?}");
    for from in [SPAWN, RIM, stop] {
        let route = p.plan(&from, &SQUARE, 0.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty(), "a way to the square from {from:?}");
        assert!(route.last().unwrap().dist(&SQUARE).unwrap() <= 5.0);
        assert!(p.walks_through(&from, &route));
        let route = p.plan(&from, &MERCHANT, 12.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty() && route.last().unwrap().dist(&MERCHANT).unwrap() <= 12.0, "{route:?}");
        assert!(p.walks_through(&from, &route));
        for (to, stop) in [(SQUARE, 12.0), (MERCHANT, 12.0)] {
            walk_on(&p, from, to, stop).unwrap_or_else(|e| panic!("from {from:?} to {to:?}: {e}"));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn north_east_of_jangan_the_stair_seam_has_a_way_on() {
    if !cached().await {
        return;
    }
    let p = window(0x64ab).await;
    for from in SEAM_STARTS {
        let route = p.plan(&from, &SEAM_NODE, 0.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty(), "a way from {from:?}");
        assert!(route.last().unwrap().dist(&SEAM_NODE).unwrap() <= 5.0);
        assert!(p.walks_through(&from, &route), "{route:?}");
        walk_on(&p, from, SEAM_NODE, 12.0).unwrap_or_else(|e| panic!("from {from:?}: {e}"));
    }
}

/// Requests that ran out of time although a walkable way exists (found in a benchmark of random
/// requests): each gets its way, and it walks.
#[tokio::test(flavor = "multi_thread")]
async fn ways_once_lost_to_the_time_limit() {
    if !cached().await {
        return;
    }
    let p = |region, x, y, z| Pos { region, x, y, z };
    let cases = [
        (p(0x5c87, 1210.0, 244.3, 370.0), p(0x5d87, 560.0, 82.0, 0.0)),
        (p(0x5c87, 1060.0, 146.6, 1900.0), p(0x5c87, 998.0, 140.0, 2097.0)),
        (p(0x5c87, 1210.0, 243.9, 1490.0), p(0x5c87, 1217.0, 244.0, 1660.0)),
        (p(0x5c95, 1720.0, 618.5, 0.0), p(0x5d96, 1440.0, 534.0, 80.0)),
        (p(0x5c95, 1760.0, 619.1, 60.0), p(0x5d96, 290.0, 809.0, 670.0)),
    ];
    for (from, to) in cases {
        let w = window(from.region).await;
        // The window's graph (built once, beside the searches, after the first long one).
        assert!(w.graph_ready(Duration::from_secs(600)), "the window's graph");
        let t = std::time::Instant::now();
        let route = w.plan(&from, &to, 0.0, &[], 60000).expect("coverage");
        let took = t.elapsed();
        assert!(!route.is_empty(), "{from:?} -> {to:?}: no way after {took:?}");
        let budget = Duration::from_millis(if cfg!(debug_assertions) { 2500 } else { 250 });
        assert!(took < budget, "{took:?}");
        assert!(route.last().unwrap().dist(&to).unwrap() <= 5.0, "{route:?}");
        assert!(w.walks_through(&from, &route), "{from:?}: {route:?}");
        eprintln!("{from:?} -> {to:?}: {} points in {took:?}", route.len());
    }
}

/// The length of a way from `from`.
fn length(from: Pos, route: &[Pos]) -> f32 {
    let mut a = from;
    route.iter().map(|b| std::mem::replace(&mut a, *b).dist(b).unwrap()).sum()
}

/// A way is joined into straight stretches as far as they walk; where one cannot go on from where
/// the walker stands (a hair off a wall), only that stretch falls back to the way's own moves: a
/// way across a window has few points, with the window's graph and without.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_way_has_few_points() {
    if !cached().await {
        return;
    }
    let from = Pos { region: 0x617f, x: 10.0, y: 488.9, z: 1040.0 };
    let to = Pos { region: 0x627e, x: 1490.0, y: 499.0, z: 20.0 };
    let w = window(from.region).await;
    for graph in [false, true] {
        if graph {
            assert!(w.graph_ready(Duration::from_secs(600)), "the window's graph");
        }
        let route = w.plan(&from, &to, 0.0, &[], 60000).expect("coverage");
        assert!(!route.is_empty() && route.last().unwrap().dist(&to).unwrap() <= 5.0, "{route:?}");
        assert!(w.walks_through(&from, &route), "{route:?}");
        // (Once 72: the whole way as its moves.)
        assert!(route.len() <= 20, "graph {graph}: {} points: {route:?}", route.len());
    }
}

/// A move of the graph's way that walks but lands on another floor than the graph's (its start a
/// few hundredths higher: a ledge over a drop) is gone on from, not given up for a way round:
/// 1495 long by the search alone, once 4246 over the graph.
#[tokio::test(flavor = "multi_thread")]
async fn a_graph_move_onto_another_floor_is_gone_on_from() {
    if !cached().await {
        return;
    }
    let from = Pos { region: 0x65ab, x: 80.0, y: 433.1, z: 1280.0 };
    let to = Pos { region: 0x65ab, x: 880.0, y: 331.0, z: 240.0 };
    let w = window(from.region).await;
    assert!(w.graph_ready(Duration::from_secs(600)), "the window's graph");
    let route = w.plan(&from, &to, 0.0, &[], 60000).expect("coverage");
    assert!(!route.is_empty() && route.last().unwrap().dist(&to).unwrap() <= 5.0, "{route:?}");
    assert!(w.walks_through(&from, &route), "{route:?}");
    let l = length(from, &route);
    assert!(l <= 1650.0, "{l} long: {route:?}");
}

/// A move is judged in pieces of some tens of units: one long jump lets through what pieces do
/// not (the palace), and the server's short steps stop at the ravine deck's seam where pieces of
/// some tens cross.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_is_judged_in_pieces_of_some_tens_of_units() {
    if !cached().await {
        return;
    }
    let p = window(0x62a8).await;
    let (from, to) = (Pos { region: 0x62a8, x: 584.8659, y: 19.997448, z: 339.3175 }, Pos { region: 0x62a8, x: 496.29352, y: 19.997448, z: 334.17062 });
    assert!(p.clip_pose(&from, &to).is_some_and(|e| e.dist(&to).unwrap() < 0.5), "one jump of 89 completes");
    assert!(!p.walks_through(&from, &[to]), "its pieces do not");
    let r = window(0x5f93).await;
    let seam = Pos { region: 0x5f93, x: 1440.01, y: 1115.7401, z: 683.58325 };
    let west = Pos { x: seam.x - 100.0, ..seam };
    assert!(r.clip_pose(&seam, &Pos { x: seam.x - 5.0, ..seam }).unwrap().dist(&seam).unwrap() < 0.1, "a step of 5 stops");
    assert!(r.walks_through(&seam, &[west]), "pieces cross");
}

/// A start pressed against a wall in Hotan: no move to the lattice points around it walks, a short
/// move in another direction does, and from there the way goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_pressed_start_finds_its_way_off_by_short_moves() {
    if !cached().await {
        return;
    }
    let p = window(HOTAN).await;
    let from = Pos { region: HOTAN, x: 700.90027, y: 293.97525, z: 1672.7758 };
    for ix in 34..=36 {
        for iz in 82..=85 {
            let (x, z) = (ix as f32 * 20.0, iz as f32 * 20.0);
            if (x - from.x).hypot(z - from.z) <= 30.0 {
                assert!(!p.walks_through(&from, &[Pos { x, z, ..from }]), "the lattice point ({x}, {z}) is refused");
            }
        }
    }
    let to = Pos { x: from.x + 400.0, ..from };
    let way = p.way_by_clipper(&from, &to, 40.0, &[]);
    assert!(!way.is_empty(), "a way off");
    assert!(p.walks_through(&from, &way) && way.last().unwrap().dist(&to).unwrap() <= 40.0, "{way:?}");
}

/// Steps whose far node stands on an edge, out of reach by 30 to 60: the walker (passing a
/// waypoint at 60) passes them, and so must the check.
#[tokio::test(flavor = "multi_thread")]
async fn steps_to_a_node_on_an_edge_walk() {
    if !here(&["nav01", "nav02"]).await {
        return;
    }
    for (area, u, v) in [("nav01", 1023, 1157), ("nav01", 1165, 1157), ("nav01", 10845, 10846), ("nav01", 9901, 9704), ("nav02", 10983, 11021)] {
        let g = route::load_named(area).await.expect(area);
        let (a, b) = (node(&g, u), node(&g, v));
        let p = window(a.region).await;
        assert_eq!(p.edge_walks(&a, &b), StepCheck::Walks, "{area} {u} -> {v}: {a:?} -> {b:?}");
    }
}

/// The far node's height picks the floor a graph step must arrive on, where there are two.
#[tokio::test(flavor = "multi_thread")]
async fn the_far_nodes_height_picks_the_floor() {
    if !here(&["nav02"]).await {
        return;
    }
    let g = route::load_named("nav02").await.expect("nav02");
    let p = window(0x5f93).await;
    let (a, b) = (node(&g, 3292), node(&g, 3274));
    let deck = p.floors_y(&b)[0];
    let floor = p.terrain_y(&b).unwrap();
    // Along the deck: a node height nearer the deck than the floor (even 300 off) picks the deck.
    for off in [0.0, 20.0, -20.0, 300.0, -300.0] {
        assert_eq!(p.edge_walks(&a, &Pos { y: deck + off, ..b }), StepCheck::Walks, "{off}");
    }
    // (From the deck the ravine floor can be reached too: off the deck's corner at (880, 800),
    // a drop of 1200 the clipper allows.) From the ravine floor under the start: a node height
    // clearly nearer the deck picks the deck, which cannot be climbed to...
    let low = Pos { y: p.terrain_y(&a).unwrap(), ..a };
    assert!(low.y < -200.0 && p.floors_y(&a)[0] > 1000.0, "{low:?}");
    for off in [0.0, -50.0, -300.0] {
        assert_eq!(p.edge_walks(&low, &Pos { y: deck + off, ..b }), StepCheck::Blocked, "{off}");
    }
    // ...one clearly nearer the floor picks the floor, along which the step walks...
    for off in [0.0, 50.0, 300.0] {
        assert_eq!(p.edge_walks(&low, &Pos { y: floor + off, ..b }), StepCheck::Walks, "{off}");
    }
    // ...and half way between them it picks neither: doubt favours the step.
    assert_eq!(p.edge_walks(&low, &Pos { y: (deck + floor) / 2.0 - 30.0, ..b }), StepCheck::Walks);
}

/// Node `i` of a graph at its own height.
fn node(g: &route::Graph, i: usize) -> Pos {
    g.node_pose(i, g.y[i] as f32).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ravine_deck_and_floor_are_two_places() {
    if !here(&["nav02"]).await {
        return;
    }
    let g = route::load_named("nav02").await.expect("nav02 (out/navdata-cache)");
    let p = window(0x5f93).await;
    let (deck, floor) = (node(&g, 3274), node(&g, 3387));
    let under = Pos { y: p.terrain_y(&deck).unwrap(), ..deck };
    assert!((p.floors_y(&deck)[0] - 1010.0).abs() < 5.0 && under.y < -200.0, "{deck:?} {under:?}");
    // (The tiles under this deck are open: the ravine floor.) A start on a deck over closed tiles,
    // in Hotan: the tile planner cannot tell, the clipper's ground is searched.
    let hotan = window(HOTAN).await;
    let closed_deck = Pos { region: HOTAN, x: 121.0, y: 293.97525, z: 1083.0 };
    assert!(!hotan.open(121.0, 1083.0, &[]) && hotan.terrain_y(&closed_deck).unwrap() < 200.0);
    assert_eq!(hotan.plan_tiles(&closed_deck, &ARRIVAL, 0.0, &[], 60000), None, "the tile planner cannot tell");
    let from_closed = hotan.plan(&closed_deck, &ARRIVAL, 0.0, &[], 60000).expect("the clipper's ground");
    assert!(!from_closed.is_empty() && hotan.walks_through(&closed_deck, &from_closed), "{from_closed:?}");
    // Two starts at one x, z: each route walks from its own floor, and not from the other.
    let on_deck = p.plan(&deck, &node(&g, 3219), 0.0, &[], 60000).expect("coverage");
    assert!(!on_deck.is_empty() && p.walks_through(&deck, &on_deck));
    assert!(on_deck.iter().all(|q| q.y > 900.0), "{on_deck:?}");
    let below = p.plan(&under, &floor, 0.0, &[], 60000).expect("coverage");
    assert!(!below.is_empty() && p.walks_through(&under, &below), "{below:?}");
    assert!(below.iter().all(|q| q.y < 0.0), "{below:?}");
    // From the floor nothing leads straight onto the deck: a move there stays on the floor.
    for q in &on_deck {
        assert!(p.clip_pose(&under, q).is_none_or(|e| e.y < 0.0), "{q:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ravine_steps_of_the_graph_walk_or_not() {
    if !here(&["nav02"]).await {
        return;
    }
    let g = route::load_named("nav02").await.expect("nav02");
    let p = window(0x5f93).await;
    for (u, v) in [(3387, 3292), (3251, 3164), (3251, 3219)] {
        let t = std::time::Instant::now();
        assert_eq!(p.edge_walks(&node(&g, u), &node(&g, v)), StepCheck::Blocked, "{u} -> {v}");
        assert!(t.elapsed() < Duration::from_secs(if cfg!(debug_assertions) { 10 } else { 1 }), "{u} -> {v}: {:?}", t.elapsed());
    }
    for (u, v) in [(3292, 3274), (3274, 3219), (3219, 3164), (3350, 3274), (3492, 3387), (3319, 3251)] {
        assert_eq!(p.edge_walks(&node(&g, u), &node(&g, v)), StepCheck::Walks, "{u} -> {v}");
    }
    // Where there is one surface only, a wrong node height does not refuse the step.
    let (a, b) = (node(&g, 3492), node(&g, 3387));
    assert_eq!(p.edge_walks(&a, &Pos { y: 900.0, ..b }), StepCheck::Walks);
    assert_eq!(p.edge_walks(&Pos { y: f32::NAN, ..a }, &Pos { y: f32::NAN, ..b }), StepCheck::Walks);
    // No data: a dungeon, a start off the window.
    assert_eq!(p.edge_walks(&Pos { region: 0x8001, ..a }, &b), StepCheck::NoData);
    assert_eq!(p.edge_walks(&Pos { region: 0x5f99, ..a }, &b), StepCheck::NoData);
}

/// A walk as long walks take it (with the route graph checked against the collision), the server
/// simulated by the clipper on the window of the character's region.
async fn corridor_walk(windows: &mut HashMap<u16, Arc<nav::Product>>, start: Pos, spot: Pos) -> Result<(Pos, Vec<String>), String> {
    let t0 = std::time::Instant::now();
    let mut walk = Walk::start_routed(spot, &start, "the spot", t0, 0.0).unwrap();
    let (mut pose, mut clock, mut target, mut notes) = (start, t0, None::<Pos>, vec![]);
    while clock.duration_since(t0) < Duration::from_secs(40 * 60) {
        if !windows.contains_key(&pose.region) {
            let w = window(pose.region).await;
            windows.insert(pose.region, w);
        }
        let w = windows[&pose.region].clone();
        let step = walk.tick(Some(&w), &pose, clock);
        notes.extend(walk.notes.drain(..));
        match step {
            Step::Move(m) => target = Some(m),
            Step::Done => {
                if notes.iter().any(|n| n.contains("walking in legs")) {
                    return Err(format!("arrived off the checked corridor: {notes:?}"));
                }
                return Ok((pose, notes));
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

async fn ground(at: Pos) -> Pos {
    Pos { y: window(at.region).await.terrain_y(&at).unwrap(), ..at }
}

#[tokio::test(flavor = "multi_thread")]
async fn g_from_the_ravine_floor_the_corridor_climbs_the_road_and_crosses_on_the_deck() {
    if !here(&["nav02"]).await {
        return;
    }
    route::set_assets(assets().await);
    let mut windows = HashMap::new();
    let at = |region, x, z| Pos { region, x, y: 0.0, z };
    for start in [at(0x5f93, 1160.0, 1040.0), at(0x5f93, 1050.0, 850.0), at(0x5f93, 650.0, 1250.0), at(0x6093, 1660.0, 260.0)] {
        let start = ground(start).await;
        // The checked corridor itself.
        let (plan, notes) = route::checked_now(start, PLATEAU).await;
        let plan = plan.unwrap_or_else(|e| panic!("from {start:?}: {e} {notes:?}"));
        assert!(notes.iter().any(|n| n.contains("nav02")), "{notes:?}");
        assert!(!plan.points.is_empty());
        // The walk ends on the plateau.
        let (end, notes) = corridor_walk(&mut windows, start, PLATEAU).await.unwrap_or_else(|e| panic!("from {start:?}: {e}"));
        assert!((end.y - PLATEAU.y).abs() < 40.0, "on the plateau at about y 1100: {end:?} {notes:?}");
    }
    // The floor-to-deck steps are left out for the area.
    let out = nix_native::route_check::left_out("nav02");
    assert!(out.contains(&(3387, 3292)) && out.contains(&(3292, 3387)), "{out:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn west_over_the_deck_from_the_plateau() {
    if !here(&["nav02"]).await {
        return;
    }
    route::set_assets(assets().await);
    let mut windows = HashMap::new();
    let spot = Pos { region: 0x6092, x: 1271.0, y: 945.0, z: 185.0 };
    let start = ground(Pos { region: 0x5f93, x: 1610.0, y: 0.0, z: 700.0 }).await;
    corridor_walk(&mut windows, start, spot).await.unwrap_or_else(|e| panic!("from {start:?}: {e}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn out_of_hotan_from_beside_the_potion_merchant() {
    if !here(&["nav03"]).await {
        return;
    }
    route::set_assets(assets().await);
    let mut windows = HashMap::new();
    let spot = Pos { region: 0x5a88, x: 1743.0, y: 90.0, z: 323.0 };
    for (x, z) in [(749.6, 999.6), (844.0, 1055.0)] {
        let start = ground(Pos { region: HOTAN, x, y: 0.0, z }).await;
        corridor_walk(&mut windows, start, spot).await.unwrap_or_else(|e| panic!("from {start:?}: {e}"));
    }
}
