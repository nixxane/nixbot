//! SPEC 5: walking a corridor (walk_nav.rs through the kept walker): when a corridor point is passed,
//! a waypoint out of reach, and a leg's end that is only to be got near.

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::{Duration, Instant};

use nix_native::{
    nav::{region_delta, Avoid},
    route::{self, Graph, Plan},
    walk::{Ground, Step, Walk},
    wire::Pos,
};

/// A region no route area covers: a re-plan never finds route data here, whatever another test
/// of this binary has loaded meanwhile.
const REGION: u16 = 0x2020;

fn at(x: f32, z: f32) -> Pos {
    Pos { region: REGION, x, y: 0.0, z }
}

fn local(p: &Pos) -> Option<(f32, f32)> {
    region_delta(&at(0.0, 0.0), p)
}

/// A collision window that walks every chord, except to the points in `refused` (no way there:
/// Some([])). With `arrival` above 0 it answers a way that ends `arrival` short of the end (as a
/// plan to get near a place inside a rock does).
#[derive(Default)]
struct Fake {
    refused: Vec<Pos>,
    rock: Option<f32>,
    /// Every plan asked for: (to, arrival).
    asked: std::cell::RefCell<Vec<(Pos, f32)>>,
    /// No collision coverage while set (plan answers None).
    blind: std::cell::Cell<bool>,
}

impl Ground for Fake {
    fn serial(&self) -> u64 {
        1
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        local(p)
    }
    fn plan(&self, from: &Pos, to: &Pos, arrival: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        self.asked.borrow_mut().push((*to, arrival));
        if self.blind.get() {
            return None;
        }
        if self.refused.iter().any(|r| r.dist(to).unwrap() < 1.0) {
            return Some(vec![]);
        }
        if let Some(rock) = self.rock {
            // The end stands inside a rock `rock` wide: only a plan that may end near it has a way.
            let d = region_delta(from, to)?;
            let len = d.0.hypot(d.1);
            if len <= rock {
                return Some(vec![*from]);
            }
            if arrival < rock {
                return Some(vec![]);
            }
            let s = (len - rock) / len;
            return Some(vec![Pos { x: from.x + d.0 * s, z: from.z + d.1 * s, ..*from }]);
        }
        Some(vec![*to])
    }
    fn leg_point(&self, from: &Pos, to: &Pos, length: f32) -> Option<Pos> {
        let d = region_delta(from, to)?;
        let len = d.0.hypot(d.1);
        let s = length.min(len) / len;
        Some(Pos { x: from.x + d.0 * s, z: from.z + d.1 * s, ..*from })
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

fn open() -> Fake {
    Fake::default()
}

fn refusing(refused: Vec<Pos>) -> Fake {
    Fake { refused, ..Fake::default() }
}

/// A corridor without the graph's node path: waypoints only.
fn bare_plan(points: Vec<Pos>) -> Plan {
    let length = points.windows(2).map(|w| w[0].dist(&w[1]).unwrap()).sum();
    Plan { area: "test", nodes: points.len(), points, length, snap: 0.0, path: vec![], marks: vec![] }
}

/// A chain of graph nodes about `step` apart through `corners`.
fn chain(corners: &[(f32, f32)], step: f32) -> Graph {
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
    Graph {
        name: "test".into(),
        count,
        x: pts.iter().map(|p| (ox + p.0 as f64) as i32).collect(),
        z: pts.iter().map(|p| (oz + p.1 as f64) as i32).collect(),
        y: vec![0; count],
        offsets,
        neighbours,
        dungeon: false,
    }
}

/// "waypoint i/n" of the walk's status.
fn waypoint(walk: &Walk, pose: &Pos) -> usize {
    let s = walk.status(pose);
    let w = s.split("waypoint ").nth(1).unwrap_or_else(|| panic!("{s}"));
    w.split('/').next().unwrap().parse().unwrap()
}

struct Run {
    done: bool,
    stop: Option<String>,
    notes: Vec<String>,
    pose: Pos,
}

/// Ticks every 100 ms; the server walks the last move at 50 units/s.
/// `t0`: when the walk was made (the simulated clock starts there, whatever the real one says).
fn run(walk: &mut Walk, ground: &dyn Ground, start: Pos, t0: Instant, limit: Duration) -> Run {
    let (mut pose, mut clock, mut target) = (start, t0, None::<Pos>);
    let mut out = Run { done: false, stop: None, notes: vec![], pose };
    while clock.duration_since(t0) < limit {
        match walk.tick_on(Some(ground), &pose, clock) {
            Step::Move(p) => target = Some(p),
            Step::Done => {
                out.done = true;
                break;
            }
            Step::Stop(e) => {
                out.stop = Some(e);
                break;
            }
            Step::Idle => {}
        }
        out.notes.extend(walk.notes.drain(..));
        if let Some(t) = target {
            let d = region_delta(&pose, &t).unwrap();
            let len = d.0.hypot(d.1);
            if len > 0.01 {
                let s = len.min(5.0) / len;
                pose = Pos { x: pose.x + d.0 * s, z: pose.z + d.1 * s, ..pose };
            }
        }
        clock += Duration::from_millis(100);
    }
    out.notes.extend(walk.notes.drain(..));
    out.pose = pose;
    out
}

fn count(notes: &[String], text: &str) -> usize {
    notes.iter().filter(|n| n.contains(text)).count()
}

#[test]
fn a_a_waypoint_30_away_is_passed_100_away_is_not() {
    let points = vec![at(200.0, 300.0), at(600.0, 300.0), at(1000.0, 300.0)];
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(points[2], &at(100.0, 300.0), "the end", t0, bare_plan(points.clone())).unwrap();
    let ground = open();
    // 30 from the first waypoint: passed.
    let pose = at(230.0, 300.0);
    assert_eq!(waypoint(&walk, &pose), 1);
    walk.tick_on(Some(&ground), &pose, t0);
    assert_eq!(waypoint(&walk, &pose), 2, "30 away: passed");
    // 100 from the second: not.
    let pose = at(500.0, 300.0);
    for k in 1..5 {
        walk.tick_on(Some(&ground), &pose, t0 + Duration::from_millis(100 * k));
    }
    assert_eq!(waypoint(&walk, &pose), 2, "100 away: not passed");
}

#[test]
fn b_the_destination_is_passed_only_within_stop() {
    // One waypoint (passed at once), then the destination 30 from where the character stands.
    let points = vec![at(560.0, 300.0)];
    let dest = at(600.0, 300.0);
    let t0 = Instant::now();
    let ground = open();
    let pose = at(570.0, 300.0);
    // stop 12: 30 away is not there.
    let mut walk = Walk::on_plan(dest, &pose, "the end", t0, bare_plan(points.clone())).unwrap();
    let mut done = false;
    for k in 0..20 {
        if matches!(walk.tick_on(Some(&ground), &pose, t0 + Duration::from_millis(100 * k)), Step::Done) {
            done = true;
        }
    }
    assert!(!done, "30 from the destination with stop 12");
    assert_eq!(waypoint(&walk, &pose), 2, "on to the destination");
    // stop 150: it is.
    let mut walk = Walk::on_plan(dest, &pose, "the end", t0, bare_plan(points)).unwrap().with_stop(150.0);
    let mut done = false;
    for k in 0..20 {
        if matches!(walk.tick_on(Some(&ground), &pose, t0 + Duration::from_millis(100 * k)), Step::Done) {
            done = true;
            break;
        }
    }
    assert!(done, "30 from the destination with stop 150");
}

#[test]
fn c_on_one_stair_flight_the_other_flights_waypoint_is_not_passed() {
    // Stairs that fold back: up 600 along x 500, across 100, back down along x 600.
    let g = chain(&[(500.0, 200.0), (500.0, 800.0), (600.0, 800.0), (600.0, 200.0), (1200.0, 200.0)], 20.0);
    let (from, to) = (at(500.0, 200.0), at(1200.0, 200.0));
    let plan = route::plan_graph(&g, "test", &from, &to, None).unwrap();
    // A waypoint on the second flight, beside a place on the first.
    let (k, w) = plan.points.iter().enumerate().find(|(_, p)| (p.x - 600.0).abs() < 1.0 && p.z < 700.0).expect("a waypoint on the second flight");
    let beside = at(500.0, w.z);
    assert!((beside.dist(w).unwrap() - 100.0).abs() < 1.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(to, &from, "the end", t0, plan.clone()).unwrap();
    let ground = open();
    let mut t = t0;
    // The waypoints before it passed where they stand: the one on the second flight is next.
    for p in &plan.points[..k] {
        walk.tick_on(Some(&ground), p, t);
        t += Duration::from_millis(100);
    }
    assert_eq!(waypoint(&walk, &beside), k + 1);
    // On the first flight beside it: not passed.
    for _ in 0..10 {
        walk.tick_on(Some(&ground), &beside, t);
        t += Duration::from_millis(100);
    }
    assert_eq!(waypoint(&walk, &beside), k + 1, "the other flight's waypoint is not passed from {beside:?}");
    // On its own flight beside it: passed.
    walk.tick_on(Some(&ground), &at(600.0, w.z + 30.0), t);
    assert_eq!(waypoint(&walk, &beside), k + 2);
}

#[test]
fn d_without_a_node_path_an_unreachable_waypoint_is_left_out_and_the_walk_arrives() {
    let points = vec![at(200.0, 300.0), at(500.0, 300.0), at(800.0, 300.0), at(1100.0, 300.0)];
    let ground = refusing(vec![points[1]]);
    let start = at(150.0, 300.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(at(1400.0, 300.0), &start, "the end", t0, bare_plan(points.clone())).unwrap();
    let r = run(&mut walk, &ground, start, t0, Duration::from_secs(120));
    assert!(r.done, "arrived: {:?} {:?}", r.stop, r.notes);
    assert_eq!(count(&r.notes, "out of reach"), 1, "{:?}", r.notes);
    assert_eq!(count(&r.notes, "walking in legs"), 0, "{:?}", r.notes);
    // After it, the follower plans afresh to the next waypoint.
    let asked = ground.asked.borrow();
    let refused_at = asked.iter().position(|(to, _)| to.dist(&points[1]).unwrap() < 1.0).unwrap();
    assert!(asked[refused_at + 1..].iter().any(|(to, _)| to.dist(&points[2]).unwrap() < 1.0), "{asked:?}");
}

#[test]
fn d_a_waypoint_passed_starts_the_count_anew() {
    // Out of reach: the 1st, then (after the 2nd is passed) the 3rd and the 4th: three in all,
    // never more than two in a row.
    let points: Vec<Pos> = (0..6).map(|i| at(200.0 + 200.0 * i as f32, 300.0)).collect();
    let ground = refusing(vec![points[0], points[2], points[3]]);
    let start = at(20.0, 300.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(at(1500.0, 300.0), &start, "the end", t0, bare_plan(points)).unwrap();
    let r = run(&mut walk, &ground, start, t0, Duration::from_secs(120));
    assert!(r.done, "{:?} {:?}", r.stop, r.notes);
    assert_eq!(count(&r.notes, "out of reach"), 3, "{:?}", r.notes);
}

#[test]
fn d_leaving_a_waypoint_out_starts_the_no_progress_time_anew() {
    // No collision coverage for 18 s (the character stands still), then the waypoint turns out to
    // be out of reach: the walk goes on to the next one, not into the 20 s no-progress fallback.
    let points = vec![at(400.0, 300.0), at(700.0, 300.0)];
    let ground = refusing(vec![points[0]]);
    ground.blind.set(true);
    let start = at(150.0, 300.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(at(1000.0, 300.0), &start, "the end", t0, bare_plan(points)).unwrap();
    let mut clock = t0;
    let mut notes = vec![];
    while clock < t0 + Duration::from_secs(18) {
        assert!(matches!(walk.tick_on(Some(&ground), &start, clock), Step::Idle));
        notes.extend(walk.notes.drain(..));
        clock += Duration::from_millis(100);
    }
    ground.blind.set(false);
    let r = run(&mut walk, &ground, start, clock, Duration::from_secs(60));
    notes.extend(r.notes);
    assert!(r.done, "{:?} {notes:?}", r.stop);
    assert_eq!(count(&notes, "out of reach"), 1, "{notes:?}");
    assert_eq!(count(&notes, "no progress"), 0, "{notes:?}");
}

#[test]
fn a_plan_towards_a_waypoint_ends_where_it_counts_as_passed() {
    let points = vec![at(600.0, 300.0)];
    let ground = open();
    let start = at(150.0, 300.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(at(1000.0, 300.0), &start, "the end", t0, bare_plan(points.clone())).unwrap();
    walk.tick_on(Some(&ground), &start, t0);
    let (to, arrival) = ground.asked.borrow()[0];
    assert!(to.dist(&points[0]).unwrap() < 1.0);
    // It may end short of the waypoint, but where the follower (7 short of its last point) still
    // counts the waypoint (60) as passed.
    assert!(arrival > 0.0 && arrival + 7.0 <= 60.0, "{arrival}");
}

#[test]
fn a_plan_towards_the_destination_keeps_inside_the_stop() {
    let t0 = Instant::now();
    for (stop, lo, hi) in [(150.0f32, 100.0f32, 143.0f32), (12.0, 0.0, 5.0)] {
        let ground = open();
        let pose = at(570.0, 300.0);
        let mut walk = Walk::on_plan(at(900.0, 300.0), &pose, "the end", t0, bare_plan(vec![at(560.0, 300.0)])).unwrap().with_stop(stop);
        for k in 0..3 {
            walk.tick_on(Some(&ground), &pose, t0 + Duration::from_millis(100 * k));
        }
        let asked = ground.asked.borrow();
        let (_, arrival) = asked.iter().find(|(to, _)| to.dist(&at(900.0, 300.0)).unwrap() < 1.0).expect("a plan to the destination");
        assert!((lo..=hi).contains(arrival), "stop {stop}: {arrival}");
    }
}

#[test]
fn e_with_every_waypoint_out_of_reach_it_falls_back_after_a_couple() {
    let points: Vec<Pos> = (0..6).map(|i| at(200.0 + 200.0 * i as f32, 300.0)).collect();
    let dest = at(1500.0, 300.0);
    let mut refused = points.clone();
    refused.push(dest);
    let ground = refusing(refused);
    let start = at(150.0, 300.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(dest, &start, "the end", t0, bare_plan(points)).unwrap();
    let r = run(&mut walk, &ground, start, t0, Duration::from_secs(60));
    assert!(!r.done);
    assert_eq!(count(&r.notes, "out of reach"), 2, "a couple in a row, then the fallback: {:?}", r.notes);
    assert!(count(&r.notes, "walking in legs") + r.stop.iter().count() >= 1, "{:?} {:?}", r.notes, r.stop);
}

#[test]
fn f_the_destination_out_of_reach_is_not_left_out() {
    let points = vec![at(200.0, 300.0)];
    let dest = at(500.0, 300.0);
    let ground = refusing(vec![dest]);
    let start = at(150.0, 300.0);
    let t0 = Instant::now();
    let mut walk = Walk::on_plan(dest, &start, "the end", t0, bare_plan(points)).unwrap();
    let r = run(&mut walk, &ground, start, t0, Duration::from_secs(60));
    assert!(!r.done);
    assert_eq!(count(&r.notes, "out of reach"), 0, "{:?}", r.notes);
}

#[test]
fn g_a_legs_end_inside_a_rock_is_got_near_and_the_next_leg_begins() {
    // The leg ends 2400 out, inside a rock 100 wide: plans with an arrival of at least 100 have a way.
    let ground = Fake { rock: Some(100.0), ..Fake::default() };
    let start = at(100.0, 300.0);
    let dest = Pos { region: REGION + 3, x: 100.0, y: 0.0, z: 300.0 };
    assert!(start.dist(&dest).unwrap() > 5000.0);
    let t0 = Instant::now();
    let mut walk = Walk::start(dest, &start, "far", t0).unwrap();
    let r = run(&mut walk, &ground, start, t0, Duration::from_secs(90));
    assert!(r.stop.is_none(), "{:?} {:?}", r.stop, r.notes);
    let status = walk.status(&r.pose);
    assert!(status.contains("leg 2/") || status.contains("leg 3/"), "the next leg began: {status}");
    assert!(start.dist(&r.pose).unwrap() > 2300.0, "{:?}", r.pose);
}

/// The wait for a corridor and its note, without a check and then with one. A runtime on this
/// thread that is never yielded to while the walk ticks: the corridor job never answers, so the wait
/// alone decides when the walk gives up on it.
#[tokio::test(flavor = "current_thread")]
async fn the_corridor_wait_and_its_note() {
    helper::test_data("walk");
    // Far apart in nav01 (Jangan's area): the walk waits for a corridor.
    let a = Pos { region: 25000, x: 969.0, y: 0.0, z: 1369.0 };
    let b = Pos { region: 24996, x: 969.0, y: 0.0, z: 1369.0 };
    let ground = open();
    let planning_at = |check_note: &str, secs: f32| {
        let t0 = Instant::now();
        let mut walk = Walk::start(b, &a, "the spot", t0).unwrap();
        assert!(walk.planning());
        let note = walk.notes.first().cloned().unwrap_or_default();
        assert!(note.contains("nav01") && note.contains(check_note), "{note}");
        assert_eq!(note.contains("not checked"), check_note == "not checked", "{note}");
        walk.tick_on(Some(&ground), &a, t0 + Duration::from_secs_f32(secs));
        walk.planning()
    };
    // Unchecked: the wait handed in (the walker's 6 s).
    assert!(planning_at("not checked", 5.0));
    assert!(!planning_at("not checked", 7.0));
    // Checked against the game map: slightly more than the check's own limit.
    route::set_assets(helper::open(br#"{"assets":[]}"#.to_vec(), helper::cache_dir()).await);
    let longest = nix_native::route_check::longest().as_secs_f32();
    assert!((60.0..=180.0).contains(&longest), "{longest}");
    assert!(planning_at("checked against the game map", longest + 1.0), "a last-moment result is still used");
    assert!(!planning_at("checked against the game map", longest + 30.0));
}
