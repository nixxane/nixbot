//! Checking a corridor of the route graph against the game's own collision, and the steps of the
//! graph left out because of it (for the process, shared by its characters).
//!
//! The graph's plan is walked step by step (node to node, `Product::edge_walks`); a step that does
//! not walk is left out for good, in both directions, and the graph is asked again without it. What
//! is decided is kept for the process: a step that walks, or that no collision data can judge, is
//! never looked at again; one that could not be decided (time ran out, a window could not be had)
//! counts as walkable for the corridor being checked and is looked at again by the next check.
//! Checks of many characters share what they find; one step is looked at by one check at a time,
//! and the others wait for its answer.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use crate::{
    assets::Assets,
    nav::{Product, Unpublished},
    route::{self, Edges, Graph, Job, Plan},
    route_search::StepCheck,
    wire::Pos,
};

/// How long a check may take from the call, waits for other characters' checks included: the
/// first check of a long road loads many windows (a minute or two); beyond three minutes it is no
/// use to the player. Writer's choice: two minutes. `NIX_ROUTE_CHECK_MS` sets another (tests).
const LONGEST: Duration = Duration::from_secs(120);
/// How long a check waits for the game's assets while a session opens them (a fresh start).
const MAPS_WAIT: Duration = Duration::from_secs(60);
/// Step checks running at the same moment in the process (each is a second of work at most).
static CHECKING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
/// Step checks running now, and the most there have been at once.
static IN_CHECK: AtomicUsize = AtomicUsize::new(0);
static MOST_IN_CHECK: AtomicUsize = AtomicUsize::new(0);

/// A step check running (counted while it lives).
struct InCheck;

impl InCheck {
    fn new() -> InCheck {
        let now = IN_CHECK.fetch_add(1, Ordering::SeqCst) + 1;
        MOST_IN_CHECK.fetch_max(now, Ordering::SeqCst);
        InCheck
    }
}

impl Drop for InCheck {
    fn drop(&mut self) {
        IN_CHECK.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The most step checks that have run at the same moment in this process.
pub fn most_checks_at_once() -> usize {
    MOST_IN_CHECK.load(Ordering::SeqCst)
}

#[derive(Default)]
struct State {
    /// Steps found not to walk, both directions, by area.
    left_out: HashMap<&'static str, Edges>,
    /// Steps found to walk, or with no collision data to judge them, by area.
    walks: HashMap<&'static str, HashSet<(u16, u16)>>,
    /// Regions the game publishes no navigation for.
    unpublished: HashSet<u16>,
    /// One check of a step at a time.
    checking: HashMap<(&'static str, u16, u16), Arc<tokio::sync::Mutex<()>>>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The graph steps of an area found not to walk, both directions of each.
pub fn left_out(area: &str) -> Edges {
    state().lock().unwrap().left_out.get(area).cloned().unwrap_or_default()
}

/// The step is left out (without copying the steps left out).
fn is_left_out(area: &str, u: u16, v: u16) -> bool {
    state().lock().unwrap().left_out.get(area).is_some_and(|e| e.contains(&(u, v)))
}

/// How many steps of an area are left out.
fn left_out_count(area: &str) -> usize {
    state().lock().unwrap().left_out.get(area).map_or(0, |e| e.len())
}

/// How long a check may take.
pub fn longest() -> Duration {
    std::env::var("NIX_ROUTE_CHECK_MS").ok().and_then(|v| v.parse::<u64>().ok()).map(Duration::from_millis).unwrap_or(LONGEST)
}

fn set_message(job: Option<&Job>, text: String) {
    if let Some(j) = job {
        j.lock().unwrap().message = text;
    }
}

/// The graph nodes of the plan `route::plan_graph` makes with these bans (it ties the ends to
/// nodes the same way).
fn node_path(g: &Graph, from: &Pos, to: &Pos, banned: &Edges) -> Option<Vec<usize>> {
    let (here, there) = (route::absolute(from), route::absolute(to));
    let start = g.snap(here.0, here.1, from.y, route::ROUTE_SNAP)?;
    let end = g.snap(there.0, there.1, to.y, route::ROUTE_SNAP)?;
    if start.0 == end.0 {
        return None;
    }
    g.astar(start.0, end.0, Some(banned))
}

/// Node `i` at its own height.
fn node(g: &Graph, i: u16) -> Option<Pos> {
    g.node_pose(i as usize, g.y[i as usize] as f32)
}

/// What came of one step.
enum Outcome {
    /// Walks, or no collision data judges it: kept for the process.
    Walks,
    NoData,
    /// Does not walk: left out for the process.
    Blocked,
    /// Not decided (cut off, a window that could not be had, a lost task): walkable for this
    /// corridor only.
    Undecided(&'static str),
    /// The check's own time is up.
    TimeUp,
    /// Another check decided it while this one waited (true: it walks).
    Decided(bool),
}

#[derive(Default)]
struct Counts {
    looked: usize,
    left_out: usize,
    undecided: usize,
    no_data: usize,
}

fn known(area: &'static str, u: u16, v: u16, g: &Graph) -> bool {
    let s = state().lock().unwrap();
    if s.walks.get(area).is_some_and(|w| w.contains(&(u, v))) {
        return true;
    }
    node(g, u).is_some_and(|p| s.unpublished.contains(&p.region))
}

fn mark_walks(area: &'static str, u: u16, v: u16) {
    state().lock().unwrap().walks.entry(area).or_default().insert((u, v));
}

fn mark_blocked(area: &'static str, u: u16, v: u16) {
    let mut s = state().lock().unwrap();
    let e = s.left_out.entry(area).or_default();
    e.insert((u, v));
    e.insert((v, u));
}

/// Look at one step (or wait for the check that looks at it). `window`: the one held now (one at a
/// time, the next region's replaces it).
async fn check_step(assets: &crate::assets::Assets, g: &Graph, area: &'static str, u: u16, v: u16, window: &mut Option<Arc<Product>>, deadline: Instant) -> Outcome {
    let deadline = tokio::time::Instant::from_std(deadline);
    let lock = state().lock().unwrap().checking.entry((area, u, v)).or_default().clone();
    let Ok(_held) = tokio::time::timeout_at(deadline, lock.lock()).await else { return Outcome::TimeUp };
    let out = look(assets, g, area, u, v, window, deadline).await;
    // Decided or not, the next one to come takes a fresh lock (those waiting on this one see the
    // decision, or look again).
    state().lock().unwrap().checking.remove(&(area, u, v));
    out
}

async fn look(assets: &crate::assets::Assets, g: &Graph, area: &'static str, u: u16, v: u16, window: &mut Option<Arc<Product>>, deadline: tokio::time::Instant) -> Outcome {
    // Another character's check may have decided it meanwhile.
    if is_left_out(area, u, v) {
        return Outcome::Decided(false);
    }
    if known(area, u, v, g) {
        return Outcome::Decided(true);
    }
    let (Some(a), Some(b)) = (node(g, u), node(g, v)) else {
        mark_walks(area, u, v);
        return Outcome::NoData;
    };
    if window.as_ref().is_none_or(|w| w.region != a.region) {
        *window = None;
        match tokio::time::timeout_at(deadline, crate::route_search::window(assets, a.region)).await {
            Err(_) => return Outcome::TimeUp,
            Ok(Ok(w)) => *window = Some(w),
            Ok(Err(e)) if e.downcast_ref::<Unpublished>().is_some() => {
                state().lock().unwrap().unpublished.insert(a.region);
                mark_walks(area, u, v);
                return Outcome::NoData;
            }
            Ok(Err(_)) => return Outcome::Undecided("its collision window could not be had"),
        }
    }
    let p = window.clone().expect("a window was had");
    let Ok(_permit) = tokio::time::timeout_at(deadline, CHECKING.acquire()).await else { return Outcome::TimeUp };
    let _in = InCheck::new();
    // (Tests: each check holds its place this much longer, `NIX_ROUTE_STEP_PAUSE_MS`.)
    let pause = std::env::var("NIX_ROUTE_STEP_PAUSE_MS").ok().and_then(|v| v.parse::<u64>().ok()).map(Duration::from_millis);
    match tokio::task::spawn_blocking(move || {
        if let Some(d) = pause {
            std::thread::sleep(d);
        }
        p.edge_walks(&a, &b)
    })
    .await
    {
        Ok(StepCheck::Walks) => {
            mark_walks(area, u, v);
            Outcome::Walks
        }
        Ok(StepCheck::NoData) => {
            mark_walks(area, u, v);
            Outcome::NoData
        }
        Ok(StepCheck::Blocked) => {
            mark_blocked(area, u, v);
            Outcome::Blocked
        }
        Ok(StepCheck::CutOff) => Outcome::Undecided("cut off"),
        Err(_) => Outcome::Undecided("the check was lost"),
    }
}

/// The corridor from `from` to `to`, its steps checked where the game's collision is at hand
/// (`route::check_available`, `Product::edge_walks`); when no checked corridor is left, the graph's
/// own (`route::plan_with` without the steps left out). Progress and log lines go to the job.
/// Err(message): walk without a corridor.
pub async fn corridor(from: Pos, to: Pos, job: Option<Job>) -> Result<Plan, String> {
    let r = check(from, to, job.as_ref()).await;
    set_message(job.as_ref(), String::new());
    r
}

/// The game's assets. While a session is still opening them they are waited for, up to `MAPS_WAIT`.
async fn maps(deadline: Instant, job: Option<&Job>) -> Option<Arc<Assets>> {
    let begun = Instant::now();
    let until = deadline.min(begun + MAPS_WAIT);
    let mut waited = false;
    while route::maps_on_the_way() && Instant::now() < until {
        if !waited {
            waited = true;
            set_message(job, "waiting for the game's maps".into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let assets = route::assets();
    if waited && assets.is_none() {
        let s = begun.elapsed().as_secs();
        route::note(job, format!("route: the game's maps did not open in {s} s; the corridor is not checked"));
    }
    assets
}

async fn check(from: Pos, to: Pos, job: Option<&Job>) -> Result<Plan, String> {
    let begun = Instant::now();
    let deadline = begun + longest();
    if (from.region | to.region) & 0x8000 != 0 {
        return Err(String::new());
    }
    let first = route::common_area(&from, &to).ok_or("No route data covers both the character and the hunting spot.")?;
    set_message(job, format!("loading route data ({})", first.name));
    let (area, graph) = match tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), route::load_common(&from, &to)).await {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("the route data took too long".into()),
    };
    let Some(assets) = maps(deadline, job).await else {
        // Nothing to check with: the plan without the steps left out so far.
        return route::plan_graph(&graph, area.name, &from, &to, Some(&left_out(area.name)));
    };
    let name = area.name;
    let mut counts = Counts::default();
    let mut undecided: HashSet<(u16, u16)> = HashSet::new();
    let mut window: Option<Arc<Product>> = None;
    let seconds = |b: Instant| b.elapsed().as_secs_f32().round();
    loop {
        let banned = left_out(name);
        let plan = route::plan_graph(&graph, name, &from, &to, Some(&banned));
        let nodes = node_path(&graph, &from, &to, &banned);
        let (plan, nodes) = match (plan, nodes) {
            (Ok(p), Some(n)) => (p, n),
            (plan, _) => {
                let e = plan.err().unwrap_or_default();
                if banned.is_empty() {
                    return Err(e);
                }
                // Every way has a step the check refuses (it refuses some that walk: Jangan's palace
                // stairs): the graph's plan as it is; the walker's own steps still see the collision.
                return match route::plan_graph(&graph, name, &from, &to, None) {
                    Ok(own) => {
                        route::note(job, format!(
                            "route: every way through {name} has a step the game map refuses ({} left out in this area); walking the route data's own corridor ({} steps looked at in {} s)",
                            banned.len() / 2,
                            counts.looked,
                            seconds(begun)
                        ));
                        Ok(own)
                    }
                    Err(_) => Err(e),
                };
            }
        };
        let steps = nodes.len() - 1;
        let mut refused = false;
        for (k, w) in nodes.windows(2).enumerate() {
            let (u, v) = (w[0] as u16, w[1] as u16);
            if undecided.contains(&(u, v)) || known(name, u, v, &graph) {
                continue;
            }
            if Instant::now() >= deadline {
                return Ok(time_up(job, name, &counts, &nodes[k..], &graph, &undecided, begun, plan));
            }
            set_message(job, format!("checking the route against the game map ({name}): step {} of {steps}", k + 1));
            let outcome = check_step(&assets, &graph, name, u, v, &mut window, deadline).await;
            if !matches!(outcome, Outcome::Decided(_) | Outcome::TimeUp) {
                counts.looked += 1;
            }
            match outcome {
                Outcome::Walks | Outcome::Decided(true) => {}
                Outcome::NoData => counts.no_data += 1,
                Outcome::Blocked | Outcome::Decided(false) => {
                    if matches!(outcome, Outcome::Blocked) {
                        counts.left_out += 1;
                    }
                    refused = true;
                    break;
                }
                Outcome::Undecided(why) => {
                    counts.undecided += 1;
                    undecided.insert((u, v));
                    let _ = why;
                }
                Outcome::TimeUp => {
                    return Ok(time_up(job, name, &counts, &nodes[k..], &graph, &undecided, begun, plan));
                }
            }
        }
        if !refused {
            route::note(job, format!(
                "route: {name} corridor checked against the game map in {} s: {steps} steps, {} looked at, {} left out ({} in this area), {} undecided, {} without collision data",
                seconds(begun),
                counts.looked,
                counts.left_out,
                left_out_count(name) / 2,
                counts.undecided,
                counts.no_data
            ));
            return Ok(plan);
        }
    }
}

/// Time is up: the corridor as it stands, its unchecked steps untouched.
#[allow(clippy::too_many_arguments)]
fn time_up(job: Option<&Job>, name: &'static str, counts: &Counts, rest: &[usize], g: &Graph, undecided: &HashSet<(u16, u16)>, begun: Instant, plan: Plan) -> Plan {
    let unchecked = rest.windows(2).filter(|w| !undecided.contains(&(w[0] as u16, w[1] as u16)) && !known(name, w[0] as u16, w[1] as u16, g)).count();
    route::note(job, format!(
        "route: {name} corridor check stopped after {} s (time up) with {unchecked} steps unchecked: {} looked at, {} left out, {} undecided, {} without collision data",
        begun.elapsed().as_secs_f32().round(),
        counts.looked,
        counts.left_out,
        counts.undecided,
        counts.no_data
    ));
    plan
}
