//! Walking sBot's node path where the collision map has no way (walk.rs trail): a synthetic
//! corridor, a collision window that refuses every route, and a server that walks straight moves
//! but stops them where the ground ends (a band around sBot's path).

use std::time::{Duration, Instant};

use nix_native::{
    nav::{region_delta, Avoid},
    route::{self, Graph},
    walk::{Ground, Step, Steps, Walk, STEPS_KEPT, STEP_EVERY},
    wire::Pos,
};

const REGION: u16 = 0x62a8;

/// A collision window that finds no way anywhere (Some([]): "no walkable route").
struct Refuses;

/// One that walks every chord.
struct Open;

fn local(p: &Pos) -> Option<(f32, f32)> {
    region_delta(&Pos { region: REGION, x: 0.0, y: 0.0, z: 0.0 }, p)
}

impl Ground for Refuses {
    fn serial(&self) -> u64 {
        1
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        local(p)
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

impl Ground for Open {
    fn serial(&self) -> u64 {
        1
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        local(p)
    }
    fn plan(&self, _: &Pos, to: &Pos, _: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        Some(vec![*to])
    }
    fn leg_point(&self, _: &Pos, _: &Pos, _: f32) -> Option<Pos> {
        None
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

fn at(x: f32, z: f32) -> Pos {
    Pos { region: REGION, x, y: 0.0, z }
}

/// A chain of nodes 16 apart through `corners` (region-local), as sBot's graph has them.
fn chain(corners: &[(f32, f32)]) -> (Graph, Vec<(f32, f32)>) {
    chain_spaced(corners, 16.0)
}

/// A chain of nodes about `step` apart (sBot's nodes stand about 200 apart around Jangan).
fn chain_spaced(corners: &[(f32, f32)], step: f32) -> (Graph, Vec<(f32, f32)>) {
    let mut pts = vec![corners[0]];
    for w in corners.windows(2) {
        let (a, b) = (w[0], w[1]);
        let n = (((b.0 - a.0).hypot(b.1 - a.1)) / step).round().max(1.0) as usize;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            pts.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    let (ox, oz) = route::absolute(&at(0.0, 0.0));
    let count = pts.len();
    let mut offsets = vec![0u32];
    let mut neighbours = vec![];
    for i in 0..count {
        if i > 0 {
            neighbours.push((i - 1) as u16);
        }
        if i + 1 < count {
            neighbours.push((i + 1) as u16);
        }
        offsets.push(neighbours.len() as u32);
    }
    let g = Graph {
        name: "test".into(),
        count,
        x: pts.iter().map(|p| (ox + p.0 as f64) as i32).collect(),
        z: pts.iter().map(|p| (oz + p.1 as f64) as i32).collect(),
        y: vec![0; count],
        offsets,
        neighbours,
        dungeon: false,
    };
    (g, pts)
}

fn off_path(pts: &[(f32, f32)], p: (f32, f32)) -> f32 {
    pts.windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let d = (b.0 - a.0, b.1 - a.1);
            let len = d.0 * d.0 + d.1 * d.1;
            let t = if len > 0.0 { (((p.0 - a.0) * d.0 + (p.1 - a.1) * d.1) / len).clamp(0.0, 1.0) } else { 0.0 };
            (p.0 - a.0 - d.0 * t).hypot(p.1 - a.1 - d.1 * t)
        })
        .fold(f32::INFINITY, f32::min)
}

struct Run {
    done: bool,
    stop: Option<String>,
    notes: Vec<String>,
    moves: usize,
    seconds: f32,
}

/// Tick the walk every 100 ms; the server walks the last move at 50 units/s but stops where the
/// ground (within `band` of sBot's path) ends. `frozen`: the character never moves.
fn run(walk: &mut Walk, ground: &dyn Ground, start: Pos, pts: &[(f32, f32)], band: f32, frozen: bool, limit: Duration) -> Run {
    let t0 = Instant::now();
    let mut pose = start;
    let mut target: Option<Pos> = None;
    let mut out = Run { done: false, stop: None, notes: vec![], moves: 0, seconds: 0.0 };
    let mut clock = t0;
    while clock.duration_since(t0) < limit {
        match walk.tick_on(Some(ground), &pose, clock) {
            Step::Move(p) => {
                target = Some(p);
                out.moves += 1;
            }
            Step::Idle => {}
            Step::Done => {
                out.done = true;
                break;
            }
            Step::Stop(e) => {
                out.stop = Some(e);
                break;
            }
        }
        out.notes.extend(walk.notes.drain(..));
        if let (Some(t), false) = (target, frozen) {
            let (x, z) = (pose.x, pose.z);
            let (dx, dz) = (t.x - x, t.z - z);
            let d = dx.hypot(dz);
            if d > 0.01 {
                let s = d.min(5.0);
                let next = (x + dx / d * s, z + dz / d * s);
                if off_path(pts, next) <= band {
                    pose = at(next.0, next.1);
                } else {
                    target = None; // the server stops the move at the edge
                }
            }
        }
        clock += Duration::from_millis(100);
    }
    out.notes.extend(walk.notes.drain(..));
    out.seconds = clock.duration_since(t0).as_secs_f32();
    out
}

fn count(notes: &[String], text: &str) -> usize {
    notes.iter().filter(|n| n.contains(text)).count()
}

#[test]
fn a_refused_corridor_walks_along_sbots_nodes_to_the_end() {
    // An L: 800 east, then 640 north (the palace stairs and a turn onto the square).
    let (g, pts) = chain(&[(200.0, 300.0), (1000.0, 300.0), (1000.0, 940.0)]);
    let (from, to) = (at(200.0, 300.0), at(1000.0, 940.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    assert_eq!(plan.path.len(), g.count, "the whole node path is kept");
    assert_eq!(plan.marks.len(), plan.points.len());
    for (m, p) in plan.marks.iter().zip(&plan.points) {
        assert!(plan.path[*m].dist(p).unwrap() < 0.01, "each waypoint is its node");
    }
    let mut walk = Walk::on_plan(to, &from, "the square", Instant::now(), plan.clone()).unwrap();
    let r = run(&mut walk, &Refuses, from, &pts, 14.0, false, Duration::from_secs(120));
    assert!(r.done, "reached the end: stop {:?} after {}s; notes {:?}", r.stop, r.seconds, r.notes);
    assert_eq!(count(&r.notes, "following sBot's path (the collision map disagrees here)"), 1, "{:?}", r.notes);
    assert_eq!(count(&r.notes, "walking in legs"), 0, "{:?}", r.notes);
    assert_eq!(count(&r.notes, "re-planned"), 0, "{:?}", r.notes);
    // 1440 units at 50/s is about 29 s; the moves keep it going.
    assert!(r.seconds < 45.0, "took {}s", r.seconds);
}

#[test]
fn a_switchback_is_walked_without_jumping_across() {
    // Stairs that fold back: up 400, across 48, back down 400; the ground is a narrow band.
    let (g, pts) = chain(&[(500.0, 200.0), (500.0, 600.0), (548.0, 600.0), (548.0, 200.0), (900.0, 200.0)]);
    let (from, to) = (at(500.0, 200.0), at(900.0, 200.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    let mut walk = Walk::on_plan(to, &from, "the square", Instant::now(), plan).unwrap();
    let r = run(&mut walk, &Refuses, from, &pts, 10.0, false, Duration::from_secs(120));
    assert!(r.done, "reached the end: stop {:?} after {}s; notes {:?}", r.stop, r.seconds, r.notes);
}

#[test]
fn no_progress_on_sbots_path_still_falls_back() {
    let (g, pts) = chain(&[(200.0, 300.0), (1000.0, 300.0), (1000.0, 940.0)]);
    let (from, to) = (at(200.0, 300.0), at(1000.0, 940.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    let mut walk = Walk::on_plan(to, &from, "the square", Instant::now(), plan).unwrap();
    let r = run(&mut walk, &Refuses, from, &pts, 14.0, true, Duration::from_secs(120));
    assert!(!r.done);
    assert!(r.moves > 5, "it kept sending moves on the path: {}", r.moves);
    assert_eq!(count(&r.notes, "following sBot's path"), 1, "{:?}", r.notes);
    // No route area is loaded here, so no re-plan: the legs, which find no way either.
    assert_eq!(count(&r.notes, "no progress on the route"), 1, "{:?}", r.notes);
    assert!(r.stop.is_some(), "the walk ends: {:?}", r.notes);
    assert!((20.0..30.0).contains(&r.seconds), "after NO_PROGRESS: {}s", r.seconds);
}

#[test]
fn a_working_collision_map_walks_the_corridor_as_before() {
    let (g, pts) = chain(&[(200.0, 300.0), (1000.0, 300.0), (1000.0, 940.0)]);
    let (from, to) = (at(200.0, 300.0), at(1000.0, 940.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    let mut walk = Walk::on_plan(to, &from, "the square", Instant::now(), plan).unwrap();
    let r = run(&mut walk, &Open, from, &pts, 100.0, false, Duration::from_secs(120));
    assert!(r.done, "stop {:?}; {:?}", r.stop, r.notes);
    assert_eq!(count(&r.notes, "following sBot's path"), 0, "{:?}", r.notes);
}

#[test]
fn nodes_200_apart_are_walked_node_by_node_without_cutting_corners() {
    // Jangan's nodes: 200 apart, farther than the place is looked for along the path (120).
    let (g, pts) = chain_spaced(&[(200.0, 300.0), (1000.0, 300.0), (1000.0, 940.0)], 200.0);
    let (from, to) = (at(200.0, 300.0), at(1000.0, 940.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    let mut walk = Walk::on_plan(to, &from, "the square", Instant::now(), plan).unwrap();
    let r = run(&mut walk, &Refuses, from, &pts, 14.0, false, Duration::from_secs(120));
    assert!(r.done, "reached the end: stop {:?} after {}s; notes {:?}", r.stop, r.seconds, r.notes);
    assert_eq!(count(&r.notes, "walking in legs") + count(&r.notes, "re-planned"), 0, "{:?}", r.notes);
    // 1440 units at 50/s is about 29 s; no stop at every node (2.5 s each) to find the place.
    assert!(r.seconds < 38.0, "took {}s", r.seconds);
}

/// The server stops every move at once, but the pose it reports jitters by 4 units (the move's
/// start is replayed): sBot's path makes no gain and the walk falls back in about 30 s, not after
/// the 5-minute no-gain limit.
#[test]
fn a_jittering_stop_on_sbots_path_falls_back_in_half_a_minute() {
    let (g, _) = chain(&[(200.0, 300.0), (1000.0, 300.0), (1000.0, 940.0)]);
    let (from, to) = (at(200.0, 300.0), at(1000.0, 940.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(to, &from, "the square", t0, plan).unwrap();
    let (mut clock, mut notes, mut stop) = (t0, vec![], None);
    for i in 0..1200 {
        let pose = at(200.0 - if i % 10 < 5 { 0.0 } else { 4.0 }, 300.0);
        if let Step::Stop(e) = walk.tick_on(Some(&Refuses), &pose, clock) {
            stop = Some(e);
        }
        notes.extend(walk.notes.drain(..));
        if stop.is_some() || notes.iter().any(|n: &String| n.contains("walking in legs")) {
            break;
        }
        clock += Duration::from_millis(100);
    }
    let seconds = clock.duration_since(t0).as_secs_f32();
    assert_eq!(count(&notes, "following sBot's path"), 1, "{notes:?}");
    assert_eq!(count(&notes, "no progress on sBot's path"), 1, "{notes:?} {stop:?}");
    assert!((29.0..40.0).contains(&seconds), "after TRAIL_GIVE_UP: {seconds}s");
}

/// A collision window that has no way from the start but one from anywhere else (a character
/// pressed against a rim, which its first pose does not get away from).
struct OpensAway(Pos);

impl Ground for OpensAway {
    fn serial(&self) -> u64 {
        1
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        local(p)
    }
    fn plan(&self, from: &Pos, to: &Pos, _: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        Some(if from.dist(&self.0).unwrap() < 2.0 { vec![] } else { vec![*to] })
    }
    fn leg_point(&self, _: &Pos, _: &Pos, _: f32) -> Option<Pos> {
        None
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

#[test]
fn a_stuck_trail_asks_the_collision_map_again_and_takes_its_way() {
    let (g, _) = chain(&[(200.0, 300.0), (1000.0, 300.0), (1000.0, 940.0)]);
    let (from, to) = (at(200.0, 300.0), at(1000.0, 940.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).expect("a corridor");
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(to, &from, "the square", t0, plan).unwrap();
    // The server never walks a move on sBot's path; the pose moves 3 off the start after 4 s.
    let ground = OpensAway(from);
    let (mut clock, mut notes, mut away) = (t0, vec![], None);
    for i in 0..400 {
        let pose = if i < 40 { from } else { at(200.0, 303.0) };
        if let Step::Move(p) = walk.tick_on(Some(&ground), &pose, clock) {
            if !walk.on_trail() && notes.iter().any(|n: &String| n.contains("following sBot's path")) {
                away = Some((clock.duration_since(t0).as_secs_f32(), p));
                notes.extend(walk.notes.drain(..));
                break;
            }
        }
        notes.extend(walk.notes.drain(..));
        clock += Duration::from_millis(100);
    }
    let (seconds, p) = away.unwrap_or_else(|| panic!("never left the trail: {notes:?}"));
    assert_eq!(count(&notes, "leaving sBot's path"), 1, "{notes:?}");
    assert!((8.0..12.0).contains(&seconds), "after TRAIL_STUCK: {seconds}s");
    // Straight to the corridor's waypoint ahead (no longer a node a step away).
    assert!((p.z - 300.0).abs() < 1.0 && p.x > 400.0, "the collision map's way to the waypoint: {p:?}");
}

/// A character the moves leave exactly where it stands steps aside (perpendicular, each side in
/// turn) every 2.5 s; one that moves never does.
#[test]
fn a_frozen_character_steps_aside() {
    let t0 = Instant::now();
    let pose = Pos { region: REGION, x: 500.0, y: 0.0, z: 500.0 };
    let dest = Pos { region: REGION, x: 300.0, y: 0.0, z: 500.0 };
    let mut walk = Walk::start(dest, &pose, "west", t0).unwrap();
    let mut moves = vec![];
    for k in 0..60 {
        if let Step::Move(m) = walk.tick_on(Some(&Open), &pose, t0 + Duration::from_millis(100 * k)) {
            moves.push(m);
        }
    }
    let aside: Vec<&Pos> = moves.iter().filter(|m| m.dist(&dest).unwrap() > 1.0).collect();
    assert_eq!(aside.len(), 2, "{moves:?}");
    for (m, z) in aside.iter().zip([476.0, 524.0]) {
        assert!((m.x - 500.0).abs() < 0.01 && (m.z - z).abs() < 0.01, "{m:?}");
    }
    assert!(walk.notes.iter().any(|n| n.contains("stepping aside")), "{:?}", walk.notes);
    // Walking: no step aside.
    let mut walk = Walk::start(dest, &pose, "west", t0).unwrap();
    let mut at = pose;
    for k in 0..60 {
        if let Step::Move(m) = walk.tick_on(Some(&Open), &at, t0 + Duration::from_millis(100 * k)) {
            assert!(m.dist(&dest).unwrap() < 1.0, "{m:?}");
        }
        at.x -= 3.0;
    }
}

/// The steps a character walked along `pts` (one look every 5 units, as at 50 units/s).
fn walked(pts: &[(f32, f32)]) -> Steps {
    let mut steps = Steps::default();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let n = ((b.0 - a.0).hypot(b.1 - a.1) / 5.0).ceil().max(1.0) as usize;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            steps.note(&at(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    steps
}

#[test]
fn steps_are_kept_apart_start_again_after_a_jump_and_stay_bounded() {
    let mut steps = Steps::default();
    for i in 0..100 {
        steps.note(&at(i as f32, 0.0));
    }
    assert_eq!(steps.kept.len(), 4, "0, 30, 60, 90: {:?}", steps.kept);
    assert!(steps.kept.iter().zip(steps.kept.iter().skip(1)).all(|(a, b)| a.dist(b).unwrap() >= STEP_EVERY));
    // A scroll home: the steps start again where it landed.
    steps.note(&at(5000.0, 5000.0));
    assert_eq!(steps.kept.len(), 1);
    for i in 0..20_000 {
        steps.note(&at(5000.0 + i as f32, 5000.0));
    }
    assert_eq!(steps.kept.len(), STEPS_KEPT);
}

/// Hotan south (leonor's report): the character walked from the square along sBot's path into a
/// corner the collision map walls in. No planned way leads out; its own steps do.
#[test]
fn a_walled_in_corner_is_left_the_way_the_character_came() {
    // From the square east, then south into the corner; the ground is the band it walked.
    let pts = [(200.0, 900.0), (700.0, 900.0), (700.0, 300.0)];
    let steps = walked(&pts);
    let (square, corner) = (at(200.0, 900.0), at(700.0, 300.0));
    let mut walk = steps.back_toward(&square, &corner, "the Hotan square", Instant::now()).expect("a way back");
    let r = run(&mut walk, &Refuses, corner, &pts, 14.0, false, Duration::from_secs(120));
    assert!(r.done, "back at the square: stop {:?} after {}s; notes {:?}", r.stop, r.seconds, r.notes);
    assert_eq!(count(&r.notes, "following sBot's path"), 1, "{:?}", r.notes);
    // 1100 units at 50/s is 22 s.
    assert!(r.seconds < 40.0, "took {}s", r.seconds);
}

#[test]
fn no_way_back_without_steps_away_from_here() {
    let corner = at(700.0, 300.0);
    // Logged in at the corner (a restart): no steps yet.
    assert!(Steps::default().back_toward(&at(200.0, 900.0), &corner, "the square", Instant::now()).is_none());
    // Steps only around where it stands.
    let mut steps = Steps::default();
    steps.note(&corner);
    steps.note(&at(735.0, 300.0));
    assert!(steps.back_toward(&at(200.0, 900.0), &corner, "the square", Instant::now()).is_none());
}
