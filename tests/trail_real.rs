//! A short walk on real route data (nav01, Jangan; read from out/navdata-cache, fetched when it
//! is missing): from the palace, where new characters appear, to
//! the town square, with a collision map that finds no way. The legs give up at once, sBot's
//! corridor loads, and the walk follows its nodes to the square.

use std::time::{Duration, Instant};

use nix_native::{
    nav::{region_delta, Avoid},
    route,
    walk::{Ground, Step, Walk},
    wire::Pos,
};

struct Refuses;

impl Ground for Refuses {
    fn serial(&self) -> u64 {
        1
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        region_delta(&Pos { region: 0x62a8, x: 0.0, y: 0.0, z: 0.0 }, p)
    }
    fn plan(&self, _: &Pos, _: &Pos, _: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        Some(vec![])
    }
    fn leg_point(&self, _: &Pos, _: &Pos, _: f32) -> Option<Pos> {
        None
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

#[tokio::test]
#[ignore = "network: route data"]
async fn the_palace_to_the_square_follows_sbots_nodes_when_the_legs_find_no_way() {
    let palace = Pos { region: 0x62a8, x: 1164.0, y: 0.0, z: 296.0 };
    let square = Pos { region: 0x61a8, x: 969.0, y: 0.0, z: 1369.0 };
    let graph = route::load(route::common_area(&palace, &square).expect("one area")).await.expect("nav01");
    let t0 = Instant::now();
    let mut walk = Walk::start(square, &palace, "the Jangan square", t0).unwrap();
    let mut pose = palace;
    let (mut clock, mut notes, mut target, mut moves) = (t0, vec![], None::<Pos>, vec![]);
    let mut done = false;
    while clock.duration_since(t0) < Duration::from_secs(180) {
        let step = walk.tick_on(Some(&Refuses), &pose, clock);
        notes.extend(walk.notes.drain(..));
        match step {
            Step::Move(p) => {
                target = Some(p);
                moves.push(p);
            }
            Step::Done => {
                done = true;
                break;
            }
            Step::Stop(e) => panic!("stopped: {e}; {notes:?}"),
            Step::Idle => {}
        }
        if walk.planning() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        // The server walks the move at 50 units/s.
        if let Some(t) = target {
            let d = region_delta(&pose, &t).unwrap();
            let len = d.0.hypot(d.1);
            if len > 0.01 {
                let s = len.min(5.0) / len;
                let (ax, az) = route::absolute(&pose);
                pose = route::pose(ax + (d.0 * s) as f64, az + (d.1 * s) as f64, 0.0).unwrap();
            }
        }
        clock += Duration::from_millis(100);
    }
    assert!(done, "reached the square: {notes:?}");
    assert!(notes.iter().any(|n| n.contains("loading sBot's path in nav01")), "{notes:?}");
    assert_eq!(notes.iter().filter(|n| n.contains("following sBot's path (the collision map disagrees here)")).count(), 1, "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("walking in legs")), "{notes:?}");
    // Every move goes to one of sBot's nodes, a short step ahead, or (at the end) the square.
    for m in moves.iter().filter(|m| m.dist(&square).unwrap() > 1.0) {
        let (x, z) = route::absolute(m);
        let (_, d) = graph.nearest(x, z, 5.0).unwrap_or_else(|| panic!("a move off sBot's nodes: {m:?}"));
        assert!(d < 1.0);
    }
    eprintln!("{} moves in {:.0}s; {notes:?}", moves.len(), clock.duration_since(t0).as_secs_f32());
}

/// A town walk that made no progress (town.rs) goes onto sBot's path: from the palace to the
/// potion merchant, with a collision map that finds no way.
#[tokio::test]
#[ignore = "network: route data"]
async fn a_town_walk_from_the_palace_follows_sbots_nodes_to_the_merchant() {
    let palace = Pos { region: 0x62a8, x: 1155.0, y: 0.0, z: 296.0 };
    let merchant = Pos { region: 0x61a8, x: 1562.0, y: 0.0, z: 1440.0 };
    route::load(route::common_area(&palace, &merchant).expect("one area")).await.expect("nav01");
    let t0 = Instant::now();
    let mut walk = Walk::trail_to(merchant, &palace, "the potion merchant", t0, "the way there made no progress").expect("sBot's corridor requested");
    let mut pose = palace;
    let (mut clock, mut notes, mut target, mut done) = (t0, vec![], None::<Pos>, false);
    while clock.duration_since(t0) < Duration::from_secs(180) {
        let step = walk.tick_on(Some(&Refuses), &pose, clock);
        notes.extend(walk.notes.drain(..));
        match step {
            Step::Move(p) => target = Some(p),
            Step::Done => {
                done = true;
                break;
            }
            Step::Stop(e) => panic!("stopped: {e}; {notes:?}"),
            Step::Idle => {}
        }
        if walk.planning() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        if let Some(t) = target {
            let d = region_delta(&pose, &t).unwrap();
            let len = d.0.hypot(d.1);
            if len > 0.01 {
                let s = len.min(5.0) / len;
                let (ax, az) = route::absolute(&pose);
                pose = route::pose(ax + (d.0 * s) as f64, az + (d.1 * s) as f64, 0.0).unwrap();
            }
        }
        clock += Duration::from_millis(100);
    }
    assert!(done, "reached the merchant: {notes:?}");
    assert!(notes.iter().any(|n| n.contains("loading sBot's path in nav01")), "{notes:?}");
}

#[test]
fn a_town_walk_has_no_sbot_path_without_a_runtime() {
    let palace = Pos { region: 0x62a8, x: 1155.0, y: 0.0, z: 296.0 };
    let merchant = Pos { region: 0x61a8, x: 1562.0, y: 0.0, z: 1440.0 };
    assert!(Walk::trail_to(merchant, &palace, "the potion merchant", Instant::now(), "why").is_none());
}
