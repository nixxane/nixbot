//! SPEC 4: checking a corridor of the route graph (route_check.rs) on synthetic route areas: graph
//! files written into this binary's own out folder (NIXDECK_OUT_DIR), synthetic collision windows
//! (closed tiles the clipper refuses) served as the game's assets.
//!
//! `NIX_ROUTE_STEP_MS` and `NIX_ROUTE_CHECK_MS` shorten a step's and a check's time where a test
//! wants it to run out; the tests here run one after another.

#[path = "new_routes_assets.rs"]
mod helper;

use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use helper::{RegionSpec, World};
use nix_native::{
    route::{self, Plan},
    route_check,
    wire::Pos,
};

/// One test at a time: the step and check limits are environment variables.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Region origin (absolute) of a region id.
fn origin(region: u16) -> (i32, i32) {
    ((region & 0xff) as i32 * 1920, (region >> 8) as i32 * 1920)
}

fn pos(region: u16, x: f32, z: f32) -> Pos {
    Pos { region, x, y: 0.0, z }
}

/// A ring A(200, 200) B(400, 200) C(400, 1600) D(200, 1600) in `region`; links A-B, B-C, C-D, D-A.
fn ring(region: u16) -> (Vec<(i32, i32, i16)>, Vec<(u16, u16)>) {
    let (ox, oz) = origin(region);
    let nodes = vec![(ox + 200, oz + 200, 0), (ox + 400, oz + 200, 0), (ox + 400, oz + 1600, 0), (ox + 200, oz + 1600, 0)];
    (nodes, vec![(0, 1), (1, 2), (2, 3), (3, 0)])
}

/// Closed tiles across A-B (x 300..320, z 0..820): its neighbourhood has no way round.
fn barrier() -> RegionSpec {
    RegionSpec { blocked: Box::new(|x, z| x == 15 && z <= 40), ..RegionSpec::open() }
}

// Synthetic route areas (the kept table's bounds), each with a region inside it.
const RING: (&str, u16) = ("nav10", 0x73c1);
const REFUSED: (&str, u16) = ("nav11", 0x7ac1);
const UNPUBLISHED: (&str, u16) = ("nav12", 0x7ab4);
const CUT: (&str, u16) = ("nav14", 0x7cec);
const DOWNLOAD: (&str, u16) = ("nav15", 0x7be4);
const HALF: (&str, u16) = ("nav16", 0x6ee3);
const CROWD: (&str, u16) = ("nav17", 0x6cf3);
/// A ring of its own whose window is never had (each download takes 400 ms): the progress shows.
const PROGRESS: (&str, u16) = ("nav44", 0x6cd8);
/// Three by three regions, a wall of closed tiles down the middle column, and twenty long steps
/// across it: each check runs out of its time.
const AT_ONCE: (&str, u16) = ("nav13", 0x5acd);
/// Overlapping bounds (the real table's): the larger area has no nodes where the smaller one has.
const OVERLAP_NEAR: &str = "nav01";
const OVERLAP_FAR: &str = "nav02";
/// How long a download takes here.
const DOWNLOAD_TIME: Duration = Duration::from_millis(400);

struct Setup {
    world: std::sync::Mutex<World>,
}

async fn setup() -> &'static Setup {
    static S: tokio::sync::OnceCell<&'static Setup> = tokio::sync::OnceCell::const_new();
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    S.get_or_init(|| async {
        let dir = DIR.get_or_init(|| helper::test_data("check")).clone();
        // SAFETY: set before any route data is read, the same for every test of this binary.
        unsafe { std::env::set_var("NIXDECK_OUT_DIR", &dir) };
        let navdata = dir.join("navdata-cache");
        std::fs::create_dir_all(&navdata).unwrap();
        let write = |area: &str, nodes: &[(i32, i32, i16)], links: &[(u16, u16)]| {
            let m = route::meta(area).unwrap();
            std::fs::write(navdata.join(format!("{}-{}.bin", m.name, m.rev)), helper::nvl1(nodes, links)).unwrap();
        };
        let mut w = World::new(&dir);
        for (area, region) in [RING, CUT, DOWNLOAD, CROWD] {
            let (nodes, links) = ring(region);
            write(area, &nodes, &links);
            w.region(region, &barrier(), area != DOWNLOAD.0);
        }
        // Two nodes and a barrier between them, no other way.
        let (ox, oz) = origin(REFUSED.1);
        write(REFUSED.0, &[(ox + 200, oz + 200, 0), (ox + 400, oz + 200, 0)], &[(0, 1)]);
        w.region(REFUSED.1, &barrier(), true);
        // Nodes in a region the game publishes nothing for (not in the catalog).
        let (ox, oz) = origin(UNPUBLISHED.1);
        write(UNPUBLISHED.0, &[(ox + 200, oz + 200, 0), (ox + 600, oz + 200, 0), (ox + 200, oz + 600, 0)], &[(0, 1), (0, 2)]);
        // A line A-B-C-D-E along z 200, the last step over the barrier at x 1500.
        let (ox, oz) = origin(HALF.1);
        let line: Vec<(i32, i32, i16)> = [200, 500, 800, 1100, 1700].iter().map(|x| (ox + x, oz + 200, 0)).collect();
        write(HALF.0, &line, &[(0, 1), (1, 2), (2, 3), (3, 4)]);
        // (Beyond the step's neighbourhood: 1.5 times its 600 off the line.)
        w.region(HALF.1, &RegionSpec { blocked: Box::new(|x, z| x == 75 && z <= 70), ..RegionSpec::open() }, true);
        let (nodes, links) = ring(PROGRESS.1);
        write(PROGRESS.0, &nodes, &links);
        w.region(PROGRESS.1, &barrier(), false);
        // Twenty pairs (100, z) - (1800, z) across a wall at x 960 that runs through three regions.
        let (ox, oz) = origin(AT_ONCE.1);
        let mut nodes = vec![];
        let mut links = vec![];
        for i in 0..20 {
            nodes.push((ox + 100, oz + 50 + 90 * i, 0));
            nodes.push((ox + 1800, oz + 50 + 90 * i, 0));
            links.push(((2 * i) as u16, (2 * i + 1) as u16));
        }
        write(AT_ONCE.0, &nodes, &links);
        for dz in -1i32..=1 {
            for dx in -1i32..=1 {
                let r = (AT_ONCE.1 as i32 + dx + 256 * dz) as u16;
                let wall = dx == 0;
                w.region(r, &RegionSpec { blocked: Box::new(move |x, _| wall && x == 48), ..RegionSpec::open() }, true);
            }
        }
        // nav01 and nav02 overlap west of Jangan: nav02 (the larger) has nodes only far south of
        // them, nav01 a line from a Jangan character (0x609f) to the level 19 spot (0x61a0).
        write(OVERLAP_NEAR, &[(306800, 184880, 0), (307800, 186200, 0), (308780, 187500, 0)], &[(0, 1), (1, 2)]);
        write(OVERLAP_FAR, &[(303280, 195000, 0), (306530, 196000, 0)], &[(0, 1)]);
        route::set_assets(w.assets_with(DOWNLOAD_TIME, Arc::new(helper::Counter::default())).await);
        &*Box::leak(Box::new(Setup { world: std::sync::Mutex::new(w) }))
    })
    .await
}

fn set_env(step_ms: Option<u64>, check_ms: Option<u64>) {
    // SAFETY: the tests of this binary run one at a time (SERIAL).
    unsafe {
        match step_ms {
            Some(v) => std::env::set_var("NIX_ROUTE_STEP_MS", v.to_string()),
            None => std::env::remove_var("NIX_ROUTE_STEP_MS"),
        }
        match check_ms {
            Some(v) => std::env::set_var("NIX_ROUTE_CHECK_MS", v.to_string()),
            None => std::env::remove_var("NIX_ROUTE_CHECK_MS"),
        }
    }
}

/// The node path of a plan, as region-local (x, z).
fn path(plan: &Plan) -> Vec<(f32, f32)> {
    plan.path.iter().map(|p| (p.x.round(), p.z.round())).collect()
}

/// "N looked at" in the check's line.
fn looked(notes: &[String]) -> usize {
    let line = notes.iter().find(|n| n.contains("looked at")).unwrap_or_else(|| panic!("no outcome line: {notes:?}"));
    let before = line.split(" looked at").next().unwrap();
    before.rsplit(' ').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_and_d_a_ring_with_one_side_refused_takes_the_other_sides_and_the_same_road_again_looks_at_nothing() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    let (area, region) = RING;
    let (from, to) = (pos(region, 200.0, 200.0), pos(region, 400.0, 200.0));
    let unchecked = route::plan_graph(&route::load_named(area).await.unwrap(), "ring", &from, &to, None).unwrap();
    assert_eq!(path(&unchecked), vec![(200.0, 200.0), (400.0, 200.0)], "the graph's own plan is the refused side");
    let (plan, notes) = route::checked_now(from, to).await;
    let plan = plan.unwrap_or_else(|e| panic!("{e} {notes:?}"));
    assert_eq!(path(&plan), vec![(200.0, 200.0), (200.0, 1600.0), (400.0, 1600.0), (400.0, 200.0)], "round the other sides: {notes:?}");
    let out = route_check::left_out(area);
    assert!(out.contains(&(0, 1)) && out.contains(&(1, 0)), "both directions: {out:?}");
    assert_eq!(out.len(), 2, "nothing else: {out:?}");
    assert_eq!(notes.iter().filter(|n| n.contains(area)).count(), 1, "one line: {notes:?}");
    assert_eq!(looked(&notes), 4);
    // The same road again: nothing is looked at, and the plan is the same.
    let (again, notes) = route::checked_now(from, to).await;
    assert_eq!(path(&again.unwrap()), path(&plan));
    assert_eq!(looked(&notes), 0, "{notes:?}");
    // And the reverse road knows the refused side too.
    let (back, _) = route::checked_now(to, from).await;
    assert_eq!(path(&back.unwrap()).len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn b_when_every_way_is_refused_the_graphs_own_plan_with_a_log_line() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    let (area, region) = REFUSED;
    let (from, to) = (pos(region, 200.0, 200.0), pos(region, 400.0, 200.0));
    let (plan, notes) = route::checked_now(from, to).await;
    let plan = plan.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(path(&plan), vec![(200.0, 200.0), (400.0, 200.0)], "the graph's plan as it is");
    assert!(notes.iter().any(|n| n.contains("every way") && n.contains(area)), "{notes:?}");
    assert!(route_check::left_out(area).contains(&(0, 1)));
    // route::plan (with the steps left out) has none; the walker's corridor is the graph's own.
    assert!(route::plan(&from, &to).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn c_a_step_without_collision_data_stays_and_its_region_is_not_asked_for_again() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    let (area, region) = UNPUBLISHED;
    let (a, b, c) = (pos(region, 200.0, 200.0), pos(region, 600.0, 200.0), pos(region, 200.0, 600.0));
    let (plan, notes) = route::checked_now(a, b).await;
    assert_eq!(path(&plan.unwrap()), vec![(200.0, 200.0), (600.0, 200.0)]);
    assert!(notes.iter().any(|n| n.contains("1 without collision data")), "{notes:?}");
    assert!(route_check::left_out(area).is_empty());
    let (_, notes) = route::checked_now(a, b).await;
    assert_eq!(looked(&notes), 0, "not tried again: {notes:?}");
    // Another step in that region: the region is not asked for again.
    let (plan, notes) = route::checked_now(a, c).await;
    assert!(plan.is_ok());
    assert_eq!(looked(&notes), 0, "{notes:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn c_a_step_cut_off_stays_in_this_corridor_and_the_next_check_leaves_it_out() {
    let _one = SERIAL.lock().await;
    setup().await;
    let (area, region) = CUT;
    let (from, to) = (pos(region, 200.0, 200.0), pos(region, 400.0, 200.0));
    // No time for a step: the refused side is cut off, not decided.
    set_env(Some(0), None);
    let (plan, notes) = route::checked_now(from, to).await;
    set_env(None, None);
    assert_eq!(path(&plan.unwrap()), vec![(200.0, 200.0), (400.0, 200.0)], "it stays in this corridor: {notes:?}");
    assert!(notes.iter().any(|n| n.contains("1 undecided")), "{notes:?}");
    assert!(route_check::left_out(area).is_empty(), "time running out leaves nothing out");
    // The next check looks at it again and leaves it out.
    let (plan, notes) = route::checked_now(from, to).await;
    assert_eq!(path(&plan.unwrap()).len(), 4, "{notes:?}");
    assert!(route_check::left_out(area).contains(&(0, 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn c_a_window_that_cannot_be_had_leaves_its_steps_in_until_it_can() {
    let _one = SERIAL.lock().await;
    let s = setup().await;
    set_env(None, None);
    let (area, region) = DOWNLOAD;
    let (from, to) = (pos(region, 200.0, 200.0), pos(region, 400.0, 200.0));
    let (plan, notes) = route::checked_now(from, to).await;
    assert_eq!(path(&plan.unwrap()), vec![(200.0, 200.0), (400.0, 200.0)], "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("1 undecided")), "{notes:?}");
    assert!(route_check::left_out(area).is_empty());
    // Not remembered as walkable: once the window can be had, the next check leaves the step out.
    s.world.lock().unwrap().release(region);
    let (plan, notes) = route::checked_now(from, to).await;
    assert_eq!(path(&plan.unwrap()).len(), 4, "{notes:?}");
    assert!(route_check::left_out(area).contains(&(1, 0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn e_time_up_half_way_leaves_nothing_unchecked_out_and_a_plan_comes_back() {
    let _one = SERIAL.lock().await;
    setup().await;
    let (area, region) = HALF;
    let (a, c, e) = (pos(region, 200.0, 200.0), pos(region, 800.0, 200.0), pos(region, 1700.0, 200.0));
    set_env(None, None);
    // The first half is checked.
    let (plan, notes) = route::checked_now(a, c).await;
    assert!(plan.is_ok(), "{notes:?}");
    assert_eq!(looked(&notes), 2);
    // The whole road with no time: the known half is passed, the rest is not looked at.
    set_env(None, Some(0));
    let (plan, notes) = route::checked_now(a, e).await;
    set_env(None, None);
    assert_eq!(path(&plan.unwrap()).len(), 5, "a plan comes back: {notes:?}");
    assert!(notes.iter().any(|n| n.contains("time up") && n.contains("2 steps unchecked")), "{notes:?}");
    assert!(route_check::left_out(area).is_empty(), "nothing unchecked is left out");
    // With time, the last step is found not to walk (and with no other way, the graph's own plan).
    let (plan, notes) = route::checked_now(a, e).await;
    assert!(plan.is_ok());
    assert!(route_check::left_out(area).contains(&(3, 4)), "{notes:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn f_no_common_area_is_an_error() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    let e = route_check::corridor(pos(RING.1, 200.0, 200.0), pos(REFUSED.1, 200.0, 200.0), None).await.err().expect("an error");
    assert!(e.contains("No route data covers both"), "{e}");
    assert!(route_check::corridor(pos(0x8001, 1.0, 1.0), pos(0x8001, 5.0, 5.0), None).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn g_of_two_areas_whose_bounds_cover_both_ends_the_one_whose_nodes_reach_them_is_used() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    // A Jangan character and the level 19 spot at 24992:1580:1262 (leveling.json).
    let (from, to) = (pos(0x609f, 1517.0, 558.0), pos(24992, 1580.0, 1262.0));
    let names: Vec<&str> = route::common_areas(&from, &to).iter().map(|m| m.name).collect();
    assert_eq!(names, vec![OVERLAP_FAR, OVERLAP_NEAR], "both cover the ends, the larger first");
    let (plan, notes) = route::checked_now(from, to).await;
    let plan = plan.unwrap_or_else(|e| panic!("{e} {notes:?}"));
    assert_eq!(plan.area, OVERLAP_NEAR, "{notes:?}");
    assert_eq!(plan.path.len(), 3);
    // Both graphs in memory now: the walker's own plan and its area agree.
    assert_eq!(route::common_area(&from, &to).map(|m| m.name), Some(OVERLAP_NEAR));
    assert_eq!(route::plan(&from, &to).map(|p| p.area), Ok(OVERLAP_NEAR));
    // Where neither reaches both ends, the larger is still the one asked (as before).
    let south = Pos { region: 0x659f, x: 1000.0, y: 0.0, z: 1000.0 };
    assert!(route::checked_now(from, south).await.0.is_err());
    assert_eq!(route::common_area(&from, &south).map(|m| m.name), Some(OVERLAP_FAR));
}

#[tokio::test(flavor = "multi_thread")]
async fn h_twenty_characters_at_once_are_all_answered_in_time_and_share_the_work() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    let region = CROWD.1;
    let (from, to) = (pos(region, 200.0, 200.0), pos(region, 400.0, 200.0));
    let t0 = Instant::now();
    let tasks: Vec<_> = (0..20).map(|_| tokio::spawn(route::checked_now(from, to))).collect();
    let mut total = 0;
    for t in tasks {
        let (plan, notes) = t.await.unwrap();
        assert_eq!(path(&plan.unwrap()).len(), 4, "{notes:?}");
        total += looked(&notes);
    }
    assert!(t0.elapsed() <= route_check::longest());
    assert_eq!(total, 4, "each step looked at once for all twenty");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_progress_shows_while_it_runs_and_is_gone_afterwards() {
    let _one = SERIAL.lock().await;
    setup().await;
    set_env(None, None);
    let region = PROGRESS.1;
    let job: route::Job = Arc::new(std::sync::Mutex::new(route::JobState::default()));
    let run = tokio::spawn(route_check::corridor(pos(region, 400.0, 1600.0), pos(region, 200.0, 200.0), Some(job.clone())));
    // While the window is downloaded (400 ms), the message says what it does.
    let mut seen = String::new();
    let t0 = Instant::now();
    while seen.is_empty() || !seen.contains("checking") {
        seen = job.lock().unwrap().message.clone();
        assert!(t0.elapsed() < Duration::from_secs(30), "no progress shown");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(seen.contains(PROGRESS.0) && seen.contains("step 1 of"), "{seen}");
    assert!(run.await.unwrap().is_ok());
    let j = job.lock().unwrap();
    assert_eq!(j.message, "", "gone afterwards");
    assert_eq!(j.notes.len(), 1, "one line with the outcome: {:?}", j.notes);
    assert!(j.notes[0].contains("looked at") && j.notes[0].contains("undecided"), "{:?}", j.notes);
}

#[tokio::test(flavor = "multi_thread")]
async fn longest_is_a_minute_to_three() {
    let _one = SERIAL.lock().await;
    set_env(None, None);
    let l = route_check::longest();
    assert!(l >= Duration::from_secs(60) && l <= Duration::from_secs(180), "{l:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn step_checks_run_a_few_at_once() {
    let _one = SERIAL.lock().await;
    setup().await;
    // Each step is cut off at once (no time) and holds its place 200 ms: twenty of them, however
    // fast the machine.
    set_env(Some(0), None);
    // SAFETY: the tests of this binary run one at a time (SERIAL).
    unsafe { std::env::set_var("NIX_ROUTE_STEP_PAUSE_MS", "200") };
    let region = AT_ONCE.1;
    let t0 = Instant::now();
    let tasks: Vec<_> = (0..20).map(|i| {
        let z = 50.0 + 90.0 * i as f32;
        tokio::spawn(route::checked_now(pos(region, 100.0, z), pos(region, 1800.0, z)))
    }).collect();
    let mut results = vec![];
    for t in tasks {
        results.push(t.await.unwrap());
    }
    // SAFETY: as above.
    unsafe { std::env::remove_var("NIX_ROUTE_STEP_PAUSE_MS") };
    set_env(None, None);
    let took = t0.elapsed();
    for (plan, notes) in results {
        assert!(plan.is_ok(), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("1 undecided")), "cut off, not decided: {notes:?}");
    }
    // Four at once, never more (twenty waiting): five rounds of 200 ms at least.
    assert_eq!(route_check::most_checks_at_once(), 4);
    assert!(took >= Duration::from_millis(1000), "{took:?}");
    assert!(route_check::left_out(AT_ONCE.0).is_empty());
}
