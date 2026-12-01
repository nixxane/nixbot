//! SPEC 3 (routes in one window) on a synthetic world: a wall of closed tiles with a gate in it, a
//! closed building, open ground. The clipper refuses every move over a closed tile here, as the
//! game does over closed terrain. The hard spots on the real collision are in new_routes_real.rs.

#[path = "new_routes_assets.rs"]
mod helper;

use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use helper::{RegionSpec, World};
use nix_native::{
    assets::Assets,
    nav::{region_delta, Avoid, Product},
    route_search::{self, StepCheck},
    wire::Pos,
};

/// A wall of closed tiles across x 800..860, with a gate at z 900..960.
const GATE: u16 = 0x3020;
/// A closed building at x 1200..1300, z 1200..1300.
const BUILDING: u16 = 0x3022;
const OPEN: u16 = 0x3024;
/// The gate's wall again (its failures are counted alone).
const BOUND: u16 = 0x3026;
/// Closed squares to put the far node of a graph step in.
const ROCKS: u16 = 0x3028;
/// A wall of closed tiles from edge to edge at x 960..980: no way across.
const SPLIT: u16 = 0x302a;

fn at(region: u16, x: f32, z: f32) -> Pos {
    Pos { region, x, y: 0.0, z }
}

async fn assets() -> Arc<Assets> {
    static S: tokio::sync::OnceCell<Arc<Assets>> = tokio::sync::OnceCell::const_new();
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    S.get_or_init(|| async {
        let dir = DIR.get_or_init(|| helper::test_data("plan")).clone();
        let mut w = World::new(&dir);
        w.region(GATE, &RegionSpec { blocked: Box::new(|x, z| (40..=42).contains(&x) && !(45..=47).contains(&z)), ..RegionSpec::open() }, true);
        w.region(BUILDING, &RegionSpec { blocked: Box::new(|x, z| (60..=64).contains(&x) && (60..=64).contains(&z)), ..RegionSpec::open() }, true);
        w.region(OPEN, &RegionSpec::open(), true);
        w.region(BOUND, &RegionSpec { blocked: Box::new(|x, z| (40..=42).contains(&x) && !(45..=47).contains(&z)), ..RegionSpec::open() }, true);
        // Closed squares: tiles 50..54 (x, z 1000..1100) and 70..77 (1400..1560 by 1000..1160),
        // and small ones of 4 and 5 tiles at z 400.
        w.region(ROCKS, &RegionSpec {
            blocked: Box::new(|x, z| {
                (50..=54).contains(&x) && (50..=54).contains(&z)
                    || (70..=77).contains(&x) && (50..=57).contains(&z)
                    || (50..=53).contains(&x) && (18..=21).contains(&z)
                    || (70..=74).contains(&x) && (18..=22).contains(&z)
            }),
            ..RegionSpec::open()
        }, true);
        w.region(SPLIT, &RegionSpec { blocked: Box::new(|x, _| x == 48), ..RegionSpec::open() }, true);
        w.assets().await
    })
    .await
    .clone()
}

async fn window(region: u16) -> Arc<Product> {
    let a = assets().await;
    let p = route_search::window(&a, region).await.expect("a window");
    assert!(p.clipper_ready(), "{:?}", p.clip_error);
    p
}

/// Where the route crosses x = 830 (the wall's middle), if it does.
fn crossing(from: &Pos, route: &[Pos]) -> Option<f32> {
    let mut a = *from;
    for b in route {
        let (ax, bx) = (a.x, b.x);
        if (ax - 830.0) * (bx - 830.0) <= 0.0 && ax != bx {
            let t = (830.0 - ax) / (bx - ax);
            return Some(a.z + (b.z - a.z) * t);
        }
        a = *b;
    }
    None
}

#[tokio::test(flavor = "multi_thread")]
async fn a_a_wall_with_a_gate_between_the_ends_the_route_uses_the_gate() {
    let p = window(GATE).await;
    let (from, to) = (at(GATE, 400.0, 300.0), at(GATE, 1400.0, 1500.0));
    assert!(p.clip_pose(&from, &to).is_none_or(|e| e.dist(&to).unwrap() > 1.0), "the straight move does not walk");
    let route = p.plan(&from, &to, 0.0, &[], 60000).expect("coverage");
    assert!(!route.is_empty());
    assert!(route.last().unwrap().dist(&to).unwrap() <= 5.0, "{route:?}");
    let z = crossing(&from, &route).expect("it crosses the wall's line");
    assert!((900.0..=960.0).contains(&z), "through the gate: {z} {route:?}");
    assert!(p.walks_through(&from, &route));
    // Back the other way, and the clipper's own search.
    let back = p.way_by_clipper(&to, &from, 0.0, &[]);
    assert!(!back.is_empty() && p.walks_through(&to, &back));
    assert!((900.0..=960.0).contains(&crossing(&to, &back).unwrap()));
    // Not needlessly cornered: a handful of points, the stretches at most 600.
    assert!(route.len() <= 6, "{route:?}");
    let mut a = from;
    for b in &route {
        assert!(a.dist(b).unwrap() <= 600.5, "{a:?} -> {b:?}");
        a = *b;
    }
    // Reasonably short: the gate is on the way.
    let length: f32 = std::iter::once(&from).chain(route.iter()).collect::<Vec<_>>().windows(2).map(|w| w[0].dist(w[1]).unwrap()).sum();
    assert!(length < 1.3 * from.dist(&to).unwrap(), "{length}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b_a_failed_request_repeated_at_once_is_quick_and_without_the_place_to_avoid_it_is_looked_at_anew() {
    let p = window(GATE).await;
    let (from, to) = (at(GATE, 400.0, 1700.0), at(GATE, 1400.0, 200.0));
    let gate = [Avoid { x: 830.0, z: 930.0, r: 70.0 }];
    let t = Instant::now();
    let first = p.plan(&from, &to, 0.0, &gate, 60000);
    let took = t.elapsed();
    assert_eq!(first, Some(vec![]), "no way with the gate avoided");
    // Within the budget (250 ms in a release build; the debug build is allowed ten times that).
    let budget = Duration::from_millis(if cfg!(debug_assertions) { 2500 } else { 250 });
    assert!(took < budget + budget / 2, "{took:?}");
    let t = Instant::now();
    assert_eq!(p.plan(&from, &to, 0.0, &gate, 60000), Some(vec![]));
    let again = t.elapsed();
    assert!(again < Duration::from_millis(50) && again * 5 < took, "remembered: {again:?} after {took:?}");
    // Another start a step away on the same side: remembered too.
    let t = Instant::now();
    assert_eq!(p.plan(&at(GATE, 410.0, 1700.0), &to, 0.0, &gate, 60000), Some(vec![]));
    assert!(t.elapsed() < Duration::from_millis(50));
    // Not for another destination, another arrival, other places to avoid.
    let other = p.plan(&from, &to, 0.0, &[], 60000).unwrap();
    assert!(!other.is_empty(), "without the place to avoid: looked at anew");
    assert!(!p.plan(&from, &at(GATE, 300.0, 200.0), 0.0, &gate, 60000).unwrap().is_empty(), "another destination on this side");
    assert!(!p.plan(&from, &to, 1100.0, &gate, 60000).unwrap().is_empty(), "another arrival");
    // Nor a start on the other side of the wall.
    assert!(!p.plan(&at(GATE, 900.0, 1700.0), &to, 0.0, &gate, 60000).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn c_a_start_inside_a_place_to_avoid_has_a_route_all_the_same() {
    let p = window(GATE).await;
    let (from, to) = (at(GATE, 400.0, 300.0), at(GATE, 1400.0, 1500.0));
    let here = [Avoid { x: 405.0, z: 305.0, r: 40.0 }];
    let route = p.plan(&from, &to, 0.0, &here, 60000).unwrap();
    assert!(!route.is_empty() && route.last().unwrap().dist(&to).unwrap() <= 5.0);
    assert!(!p.way_by_clipper(&from, &to, 0.0, &here).is_empty());
    // The other places to avoid still count: the gate avoided, no way.
    let both = [here[0], Avoid { x: 830.0, z: 930.0, r: 70.0 }];
    assert_eq!(p.plan(&from, &to, 0.0, &both, 60000), Some(vec![]));
}

#[tokio::test(flavor = "multi_thread")]
async fn d_with_arrival_200_a_destination_inside_a_building_ends_within_200() {
    let p = window(BUILDING).await;
    let (from, to) = (at(BUILDING, 300.0, 300.0), at(BUILDING, 1250.0, 1250.0));
    assert_eq!(p.plan(&from, &to, 0.0, &[], 60000), Some(vec![]), "no way into it");
    let route = p.plan(&from, &to, 200.0, &[], 60000).unwrap();
    assert!(!route.is_empty());
    assert!(route.last().unwrap().dist(&to).unwrap() <= 200.0, "{route:?}");
    assert!(p.walks_through(&from, &route));
}

#[tokio::test(flavor = "multi_thread")]
async fn e_a_start_within_arrival_is_not_an_empty_list() {
    let p = window(BUILDING).await;
    let from = at(BUILDING, 1150.0, 1250.0);
    let to = at(BUILDING, 1250.0, 1250.0);
    let route = p.plan(&from, &to, 120.0, &[], 60000).unwrap();
    assert!(!route.is_empty());
    assert!(route.last().unwrap().dist(&to).unwrap() <= 120.0);
    let p = window(OPEN).await;
    let route = p.plan(&at(OPEN, 500.0, 500.0), &at(OPEN, 550.0, 500.0), 100.0, &[], 60000).unwrap();
    assert!(!route.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn f_what_this_window_cannot_tell_is_none() {
    let p = window(OPEN).await;
    let from = at(OPEN, 500.0, 500.0);
    // A destination in a dungeon.
    assert_eq!(p.plan(&from, &Pos { region: 0x8001, x: 10.0, y: 0.0, z: 10.0 }, 0.0, &[], 60000), None);
    // A start off the window's ground.
    assert_eq!(p.plan(&at(OPEN, -500.0, 500.0), &from, 0.0, &[], 60000), None);
    // The straight line will do: the destination alone.
    let to = at(OPEN, 900.0, 900.0);
    let route = p.plan(&from, &to, 0.0, &[], 60000).unwrap();
    assert_eq!(route.len(), 1);
    assert!(route[0].dist(&to).unwrap() < 0.01);
    // A destination outside the window: the tile planner's part of the way towards it.
    let far = at(OPEN + 0x0400, 900.0, 900.0);
    let part = p.plan(&from, &far, 0.0, &[], 60000).expect("a part of the way");
    assert!(!part.is_empty());
    let end = part.last().unwrap();
    assert!(end.dist(&far).unwrap() < from.dist(&far).unwrap());
    // Without a clipper (plan_tiles) the tile planner alone; a non-finite height does no harm.
    let nan = Pos { y: f32::NAN, ..from };
    let route = p.plan(&nan, &to, 0.0, &[], 60000).unwrap();
    assert!(!route.is_empty() && route.iter().all(|q| q.y.is_finite()), "{route:?}");
    assert!(!p.plan_tiles(&from, &to, 0.0, &[], 60000).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn walks_through_judges_each_move_from_where_the_last_ended() {
    let p = window(GATE).await;
    let from = at(GATE, 400.0, 300.0);
    assert!(p.walks_through(&from, &[]));
    assert!(p.walks_through(&from, &[at(GATE, 700.0, 300.0), at(GATE, 700.0, 930.0), at(GATE, 1000.0, 930.0)]));
    assert!(!p.walks_through(&from, &[at(GATE, 1000.0, 300.0)]), "through the wall");
    assert!(!p.walks_through(&from, &[at(GATE, 700.0, 300.0), at(GATE, 1000.0, 300.0), at(GATE, 1000.0, 930.0)]));
    let _ = region_delta;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_searched_route_ends_within_a_few_units_of_the_destination() {
    let p = window(GATE).await;
    // Off the lattice (the nearest lattice point is 5 away), through the gate: the search's way.
    for (fx, fz, tx, tz) in [(400.0, 300.0, 1404.0, 1503.0), (420.0, 1700.0, 1393.0, 207.0), (1500.0, 1400.0, 313.0, 1286.0)] {
        let (from, to) = (at(GATE, fx, fz), at(GATE, tx, tz));
        let route = p.plan(&from, &to, 0.0, &[], 60000).unwrap();
        assert!(!route.is_empty());
        let off = route.last().unwrap().dist(&to).unwrap();
        assert!(off <= 2.5, "{off} from the destination: {route:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_place_to_avoid_on_the_straight_line_is_gone_round() {
    let p = window(OPEN).await;
    let (from, to) = (at(OPEN, 300.0, 500.0), at(OPEN, 1100.0, 500.0));
    assert_eq!(p.plan(&from, &to, 0.0, &[], 60000).unwrap().len(), 1, "the straight line");
    let avoid = [Avoid { x: 700.0, z: 505.0, r: 40.0 }];
    let route = p.plan(&from, &to, 0.0, &avoid, 60000).unwrap();
    assert!(route.len() > 1, "{route:?}");
    let mut a = from;
    for b in &route {
        let (ax, az, bx, bz) = (a.x, a.z, b.x, b.z);
        let (dx, dz) = (bx - ax, bz - az);
        let t = (((700.0 - ax) * dx + (505.0 - az) * dz) / (dx * dx + dz * dz)).clamp(0.0, 1.0);
        let d = (ax + dx * t - 700.0).hypot(az + dz * t - 505.0);
        assert!(d >= 40.0, "a stretch passes {d} from the place to avoid: {route:?}");
        a = *b;
    }
    assert!(p.walks_through(&from, &route));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_finite_start_height_leaves_the_tile_planner_alone() {
    let p = window(GATE).await;
    let (from, to) = (at(GATE, 400.0, 300.0), at(GATE, 1400.0, 1500.0));
    for y in [f32::NAN, f32::INFINITY] {
        let route = p.plan(&Pos { y, ..from }, &to, 0.0, &[], 60000).unwrap();
        assert_eq!(route, p.plan_tiles(&from, &to, 0.0, &[], 60000).unwrap(), "the tile planner's route");
        assert!(route.iter().all(|q| q.y.is_finite()));
        assert!(!p.walks_through(&Pos { y, ..from }, &route), "nothing walks from an unknown height");
    }
}

/// A graph step from `from` to a node at `to` (on the flat ground, its own height `y`).
async fn step(from: (f32, f32), to: (f32, f32), y: f32) -> StepCheck {
    let p = window(ROCKS).await;
    p.edge_walks(&at(ROCKS, from.0, from.1), &Pos { y, ..at(ROCKS, to.0, to.1) })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_graph_step_arrives_as_near_as_the_walker_passes_a_waypoint() {
    // Far nodes inside closed squares; the walk ends at the square's edge.
    // 200 long, 50 off (a node on a rock edge, out of reach): it walks.
    assert_eq!(step((850.0, 1050.0), (1050.0, 1050.0), 0.0).await, StepCheck::Walks);
    // 200 long, 80 off: it does not.
    assert_eq!(step((1280.0, 1080.0), (1480.0, 1080.0), 0.0).await, StepCheck::Blocked);
    // 70 long: at most 0.6 of it, 42: 40 off walks, 50 off does not.
    assert_eq!(step((970.0, 400.0), (1040.0, 400.0), 0.0).await, StepCheck::Walks);
    assert_eq!(step((1380.0, 410.0), (1450.0, 410.0), 0.0).await, StepCheck::Blocked);
    // A single surface: a wrong node height does not refuse the step.
    assert_eq!(step((850.0, 1050.0), (1050.0, 1050.0), 600.0).await, StepCheck::Walks);
    assert_eq!(step((300.0, 300.0), (500.0, 320.0), -400.0).await, StepCheck::Walks);
}

#[tokio::test(flavor = "multi_thread")]
async fn remembered_failures_are_bounded() {
    let p = window(BOUND).await;
    let from = at(BOUND, 400.0, 1700.0);
    // Seventy requests with no way (the gate avoided, a place to avoid of its own each).
    for k in 0..70 {
        let avoid = [Avoid { x: 830.0, z: 930.0, r: 70.0 }, Avoid { x: 100.0 + k as f32, z: 100.0, r: 1.0 }];
        assert_eq!(p.plan(&from, &at(BOUND, 1400.0, 200.0 + 10.0 * k as f32), 0.0, &avoid, 60000), Some(vec![]));
    }
    let (failures, places, moves) = p.remembered();
    assert!(failures <= 64, "{failures}");
    assert!(places <= 200_000 && moves <= 300_000, "{places} {moves}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moving_character_with_no_way_does_not_search_all_the_time() {
    let p = window(SPLIT).await;
    let to = at(SPLIT, 1500.0, 900.0);
    // Asks every 250 ms while it walks at 50 units a second for 20 s (west of the wall, round in a
    // square).
    let mut planning = Duration::ZERO;
    let mut slow = 0;
    for k in 0..80 {
        let s = k as f32 * 12.5;
        let side = (s / 250.0) as i32 % 4;
        let d = s % 250.0;
        let (x, z) = match side {
            0 => (300.0 + d, 600.0),
            1 => (550.0, 600.0 + d),
            2 => (550.0 - d, 850.0),
            _ => (300.0, 850.0 - d),
        };
        let t = Instant::now();
        assert_eq!(p.plan(&at(SPLIT, x, z), &to, 0.0, &[], 60000), Some(vec![]));
        let took = t.elapsed();
        planning += took;
        if took > Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 5 }) {
            slow += 1;
        }
    }
    // About half a second to a second in a release build (ten times that in a debug one).
    let most = Duration::from_millis(if cfg!(debug_assertions) { 10_000 } else { 1_000 });
    assert!(planning <= most, "{planning:?} planning");
    assert!(slow <= 3, "{slow} asks searched again");
}
