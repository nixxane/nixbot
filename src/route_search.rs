//! Finding a way over one collision window: the windows kept in memory, terrain along a straight
//! line, the choice between the tile planner (nav.rs) and a search with the clipper (clip.rs), and
//! that search.
//!
//! The clipper search is a best-first search over a lattice of points 20 apart (window-local),
//! every move between two of them a straight move the clipper completes, judged in pieces of at most
//! 40 units as `walks_through` judges a route. A node is a place: the lattice point and the height
//! the clipper left the walker at, so a deck and the ground beneath it are two nodes. From the start
//! (which need not be on the lattice: pressed against a rim, on a seam) it also tries short moves in
//! sixteen directions, so that a start whose nearest way on is refused finds the one beside it. The
//! points found are then joined into longer straight stretches where the clipper walks them.

use std::{
    collections::{BinaryHeap, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use anyhow::{bail, Result};

use crate::{
    assets::Assets,
    clip::{Pose, View},
    nav::{Avoid, Product},
    wire::Pos,
};

// ───────────────────────────── the windows ─────────────────────────────

/// A window nobody holds stays this long after its last use: a character crossing a border and
/// back, hunters moving between neighbouring regions, a corridor check that comes back. A fleet of
/// 80 used some 60 regions in 100 s with half of them occupied: kept only by count (12), it built
/// about 30 windows a minute. Kept 5 minutes it built some 4.5 a minute (810 in 3 hours, 46 s of
/// building), but half of the 60 windows in memory were held by nobody, each 1 to 2 MB of
/// collision and up to some 10 MB more with its graph and what its searches remember. Two minutes
/// still covers the border crossed and crossed back and the hunter next door; the windows let go
/// sooner are built again in some 60 ms each.
const KEEP_FOR: Duration = Duration::from_secs(2 * 60);
/// At most this many windows kept (the longest unused go first). The held ones count too (they are
/// the most recently used), so this is not lowered with KEEP_FOR: a fleet holds some 30 at once.
/// A window that somebody holds is never lost: `live` finds it while it is held.
const KEPT_WINDOWS: usize = 64;
/// Builds at the same moment (downloads, large parses): the peak memory of building does not grow
/// with the fleet.
static BUILDING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Default)]
struct Windows {
    /// Every window built that may still be held by somebody: found again while it is.
    live: HashMap<u16, Weak<Product>>,
    /// The windows used lately and when they were last used (or last seen held).
    kept: VecDeque<(Arc<Product>, Instant)>,
    /// One build per region at a time; a second caller waits for it.
    building: HashMap<u16, Arc<tokio::sync::Mutex<()>>>,
}

/// Windows built since the start and the time spent building them (for the fleet's memory report).
static BUILT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static BUILD_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn windows() -> &'static Mutex<Windows> {
    static W: OnceLock<Mutex<Windows>> = OnceLock::new();
    W.get_or_init(Default::default)
}

impl Windows {
    fn find(&mut self, region: u16, now: Instant) -> Option<Arc<Product>> {
        let p = self.live.get(&region)?.upgrade()?;
        self.keep(&p, now);
        Some(p)
    }

    fn keep(&mut self, p: &Arc<Product>, now: Instant) {
        self.kept.retain(|(k, _)| !Arc::ptr_eq(k, p));
        self.kept.push_back((p.clone(), now));
        self.expire(now);
    }

    /// A kept window somebody else holds counts as used now; the others go KEEP_FOR after their
    /// last use, and past KEPT_WINDOWS the longest unused go first.
    fn expire(&mut self, now: Instant) {
        for (k, used) in self.kept.iter_mut() {
            if Arc::strong_count(k) > 1 {
                *used = now;
            }
        }
        self.kept.retain(|(_, used)| now.saturating_duration_since(*used) < KEEP_FOR);
        if self.kept.len() > KEPT_WINDOWS {
            self.kept.make_contiguous().sort_by_key(|(_, used)| *used);
            let extra = self.kept.len() - KEPT_WINDOWS;
            self.kept.drain(..extra);
        }
        self.live.retain(|_, k| k.strong_count() > 0);
    }
}

/// The collision windows in memory now, built since the start, and the milliseconds spent
/// building them (status.json's memory). Windows past their time go here too, so they go even while
/// nobody asks for one.
pub fn window_counts() -> (usize, u64, u64) {
    let live = {
        let mut w = windows().lock().unwrap();
        w.expire(Instant::now());
        w.live.len()
    };
    (live, BUILT.load(std::sync::atomic::Ordering::Relaxed), BUILD_MS.load(std::sync::atomic::Ordering::Relaxed))
}

/// An estimate of the heap the collision windows in memory hold (status.json's memory), a grid
/// two windows share counted once.
pub fn windows_bytes() -> usize {
    let held: Vec<Arc<Product>> = windows().lock().unwrap().live.values().filter_map(Weak::upgrade).collect();
    let mut grids = HashSet::new();
    held.iter()
        .map(|p| {
            let b = p.heap_bytes();
            let own: usize = p.grids.values().filter(|g| grids.insert(Arc::as_ptr(g))).map(|g| g.heap_bytes()).sum();
            b.total() - b.grids + crate::nav::table_bytes(&p.grids) + own
        })
        .sum()
}

/// The collision window around `region`, built once and shared while it is in use
/// (`nav::build_window` builds one). Dungeons have none. A region the game publishes no navigation for is
/// `nav::Unpublished`, which is passed on.
pub async fn window(assets: &Assets, region: u16) -> Result<Arc<Product>> {
    if region & 0x8000 != 0 {
        bail!("region {region:#06x} is a dungeon: dungeons have no collision window");
    }
    let lock = {
        let mut w = windows().lock().unwrap();
        if let Some(p) = w.find(region, Instant::now()) {
            return Ok(p);
        }
        w.building.entry(region).or_default().clone()
    };
    let _held = lock.lock().await;
    if let Some(p) = windows().lock().unwrap().find(region, Instant::now()) {
        return Ok(p);
    }
    let built = {
        let _permit = BUILDING.acquire().await.expect("the build semaphore is never closed");
        let t = Instant::now();
        let b = crate::nav::build_window(assets, region).await;
        BUILD_MS.fetch_add(t.elapsed().as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
        b
    };
    let p = Arc::new(built?);
    BUILT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(c) = p.clip.as_ref() {
        let _ = c.memory.window.set(Arc::downgrade(&p));
    }
    let mut w = windows().lock().unwrap();
    w.live.insert(region, Arc::downgrade(&p));
    // The build locks of regions nobody waits on any more go.
    w.building.retain(|_, l| Arc::strong_count(l) > 1);
    w.keep(&p, Instant::now());
    Ok(p)
}

// ───────────────────────────── straight lines over the tiles ─────────────────────────────

/// How finely a line is looked at (nixxane's value).
const LINE_STEP: f32 = 8.0;

/// The terrain lets a walker go straight from `a` to `b` (window-local). `avoid`: places to stay out of.
pub(crate) fn terrain_lets(p: &Product, a: (f32, f32), b: (f32, f32), avoid: &[Avoid]) -> bool {
    if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) || !p.covered(a.0, a.1) {
        return false;
    }
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let length = dx.hypot(dz);
    if length <= 0.0 {
        return p.open(a.0, a.1, avoid);
    }
    let n = (length / LINE_STEP).ceil().max(1.0) as usize;
    (1..=n).all(|i| {
        let t = i as f32 / n as f32;
        let (x, z) = if i == n { b } else { (a.0 + dx * t, a.1 + dz * t) };
        p.open(x, z, avoid)
    })
}

/// The wall buckets (of this size) to look in for walls that could touch the line from `a` to `b`.
///
/// A wall within 2 units of the line is filed (its box grown by 2) under the bucket of the line's
/// point nearest it, so the buckets the line passes through are enough; a little slack at the
/// borders keeps rounding from losing one.
pub(crate) fn buckets_along(a: (f32, f32), b: (f32, f32), size: f32) -> Vec<(i32, i32)> {
    let mut out = vec![];
    if ![a.0, a.1, b.0, b.1, size].iter().all(|v| v.is_finite()) || size <= 0.0 {
        return out;
    }
    let (ax, az, bx, bz) = (a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64);
    let size = size as f64;
    let eps = 1e-3;
    let (min_x, max_x) = (ax.min(bx), ax.max(bx));
    let (min_z, max_z) = (az.min(bz), az.max(bz));
    let z_at = |x: f64| if (bx - ax).abs() < 1e-9 { None } else { Some(az + (x - ax) / (bx - ax) * (bz - az)) };
    let (c0, c1) = (((min_x - eps) / size).floor() as i64, ((max_x + eps) / size).floor() as i64);
    for cx in c0..=c1 {
        let xl = (cx as f64 * size - eps).max(min_x);
        let xr = ((cx + 1) as f64 * size + eps).min(max_x);
        if xl > xr {
            continue;
        }
        let (lo, hi) = match (z_at(xl), z_at(xr)) {
            (Some(p), Some(q)) => (p.min(q).max(min_z), p.max(q).min(max_z)),
            _ => (min_z, max_z),
        };
        let (r0, r1) = (((lo - eps) / size).floor() as i64, ((hi + eps) / size).floor() as i64);
        for cz in r0..=r1 {
            out.push((cx as i32, cz as i32));
        }
    }
    out
}

// ───────────────────────────── moves with the clipper ─────────────────────────────

/// A long stretch is judged in pieces of at most this (some tens of units: in one jump the clipper
/// lets too much through, in the server's own short steps it stops at seams the walker steps aside at).
const PIECE: f64 = 40.0;
/// A move counts as completed when it ends this near its target.
const DONE: f64 = 0.5;
/// The lattice of the clipper search, and its coarse one (tried first).
const LATTICE: f64 = 20.0;
const COARSE: f64 = 40.0;
/// The lattice of a window's graph: the fine one (every passage the search knows).
const GRAPH_L: f64 = LATTICE;
/// A graph's places are one only at the same height (a walker arrives exactly on a surface's
/// height; a deck 2 over the ground beneath is another place).
const SAME_HEIGHT: f64 = 0.05;
/// Two nodes are one place when their heights are this near (a stair tread is more).
const LEVEL: f64 = 3.0;
/// A route ends this near its destination (the kept follower passes a point at 7).
const AT_END: f64 = 2.0;
/// The longest stretch of a route (the kept tile planner's joined stretch).
const STRETCH: f64 = 600.0;

/// The time budgets are for a release build; a debug build (the tests) gets this many times more.
fn slow() -> u32 {
    if cfg!(debug_assertions) {
        10
    } else {
        1
    }
}

/// One call that finds nothing on the clipper's ground ends within this (nixxane's value).
/// (`NIX_ROUTE_PLAN_MS` sets another: tests.)
pub(crate) fn plan_budget() -> Duration {
    match std::env::var("NIX_ROUTE_PLAN_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        Some(ms) => Duration::from_millis(ms),
        None => Duration::from_millis(250) * slow(),
    }
}

/// One step of the route graph takes at most this (`NIX_ROUTE_STEP_MS` sets another: tests).
pub(crate) fn step_budget() -> Duration {
    match std::env::var("NIX_ROUTE_STEP_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        Some(ms) => Duration::from_millis(ms),
        None => Duration::from_millis(1000) * slow(),
    }
}

/// Distance from `p` to the segment a-b (window-local).
fn to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let n = dx * dx + dz * dz;
    let t = if n > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / n).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dz)
}

/// The clipper together with the window: moves in window-local coordinates.
struct Mover<'a> {
    p: &'a Product,
    v: View<'a>,
}

impl<'a> Mover<'a> {
    fn new(p: &'a Product) -> Option<Mover<'a>> {
        Some(Mover { p, v: p.view()? })
    }

    /// Window-local (x, z) and height of a pose.
    fn local(&self, q: &Pose) -> (f64, f64, f64) {
        let (x, z) = self.p.local64(q);
        (x, z, q.y)
    }

    fn pose(&self, x: f64, z: f64, y: f64) -> Pose {
        self.p.pose64(x, z, y)
    }

    /// A window-local point as a route hands it out, window-local again.
    fn fit(&self, x: f64, z: f64) -> (f64, f64) {
        let (x, z, _) = self.handed(&self.pose(x, z, 0.0));
        (x, z)
    }

    /// A pose as a route hands it out (its region's f32 coordinates), window-local again.
    fn handed(&self, q: &Pose) -> (f64, f64, f64) {
        let p = q.pos();
        let (x, z) = self.p.local(&p).unwrap_or((q.x as f32, q.z as f32));
        (x as f64, z as f64, p.y as f64)
    }

    /// One straight move from `from` to the window-local point, judged in pieces: where it ends, or
    /// None when a piece is refused or stops short.
    fn walk(&self, from: &Pose, to: (f64, f64)) -> Option<Pose> {
        let (sx, sz, _) = self.local(from);
        let length = (to.0 - sx).hypot(to.1 - sz);
        if length < 1e-6 {
            return Some(*from);
        }
        let n = (length / PIECE).ceil().max(1.0) as usize;
        let mut at = *from;
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let (x, z) = if i == n { to } else { (sx + (to.0 - sx) * t, sz + (to.1 - sz) * t) };
            let target = self.pose(x, z, at.y);
            let got = self.v.clip(at, target, false)?;
            if !got.y.is_finite() {
                return None;
            }
            let (gx, gz, _) = self.local(&got);
            if (gx - x).hypot(gz - z) > DONE {
                return None;
            }
            at = got;
        }
        Some(at)
    }

    /// `walk`, but where a piece stops short: where it stopped (None only when a piece is refused).
    fn walk_until(&self, from: &Pose, to: (f64, f64)) -> Option<Pose> {
        let (sx, sz, _) = self.local(from);
        let length = (to.0 - sx).hypot(to.1 - sz);
        if length < 1e-6 {
            return Some(*from);
        }
        let n = (length / PIECE).ceil().max(1.0) as usize;
        let mut at = *from;
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let (x, z) = if i == n { to } else { (sx + (to.0 - sx) * t, sz + (to.1 - sz) * t) };
            let got = self.v.clip(at, self.pose(x, z, at.y), false)?;
            if !got.y.is_finite() {
                return None;
            }
            let (gx, gz, _) = self.local(&got);
            at = got;
            if (gx - x).hypot(gz - z) > DONE {
                break;
            }
        }
        Some(at)
    }
}

impl Product {
    /// The clipper lets a walker follow these points from `from`, each straight from the last (true
    /// without a clipper).
    pub fn walks_through(&self, from: &Pos, points: &[Pos]) -> bool {
        let Some(m) = Mover::new(self) else { return true };
        if points.is_empty() {
            return true;
        }
        if !from.y.is_finite() || self.local(from).is_none() {
            return false;
        }
        let mut at = Pose::of(from);
        for p in points {
            let Some((x, z)) = self.local(p) else { return false };
            match m.walk(&at, (x as f64, z as f64)) {
                Some(next) => at = next,
                None => return false,
            }
        }
        true
    }
}

// ───────────────────────────── the clipper search ─────────────────────────────

/// A search node's place: (on the lattice, x, z, height step) — lattice points by their lattice
/// place, others by the unit.
type Key = (bool, i32, i32, i32);

/// How a search ended.
enum Found {
    /// The poses of the way, the start first.
    Way(Vec<Pose>),
    /// One side looked at everything it might reach.
    Nothing(Exhausted),
    /// Time or the node allowance ran out.
    Cut,
}

/// What an exhausted side of a search tells beyond its own start: `forward`: every place the start
/// reaches (none of them has a way); else every place from which the destination is reached
/// (a start that reaches none of them has no way).
struct Exhausted {
    forward: bool,
    keys: HashSet<Key>,
}

/// What a search may do.
struct Limits {
    deadline: Instant,
    expansions: usize,
    /// Only within this distance of the segment (a graph step's neighbourhood).
    within: Option<((f64, f64), (f64, f64), f64)>,
    /// The lattice's spacing.
    lattice: f64,
}

/// Where a search is to arrive.
struct Target<'a> {
    at: (f64, f64),
    /// Arrived within this flat distance.
    near: f64,
    /// The floor to arrive on: (height, allowed difference).
    floor: Option<(f64, f64)>,
    /// The window, to tell the surfaces where a walker stops, where the floor is an object's (a
    /// deck, a platform, a roof) whose edge a walker may stop beside.
    window: Option<&'a Product>,
}

/// A walker that stops off the edge of the floor a far node stands on (the floor not there where
/// it stops) has arrived, on the surface there nearest that floor, when it is not farther below or
/// above it than this (a deck's edge over the ground beside it; a bridge over a ravine is not that).
const OFF_THE_EDGE: f64 = 400.0;

impl Target<'_> {
    fn reached(&self, x: f64, z: f64, y: f64) -> bool {
        if (x - self.at.0).hypot(z - self.at.1) > self.near {
            return false;
        }
        let Some((h, tol)) = self.floor else { return true };
        if (y - h).abs() <= tol {
            return true;
        }
        let Some(p) = self.window else { return false };
        if y > h || h - y > OFF_THE_EDGE {
            return false;
        }
        let at = p.pose((x as f32, z as f32), 0.0);
        let mut s: Vec<f64> = p.floors_y(&at).into_iter().map(|v| v as f64).collect();
        s.extend(p.terrain_y(&at).map(|v| v as f64));
        let floor_here = s.iter().any(|v| (v - h).abs() <= tol);
        let nearest = s.iter().copied().min_by(|a, b| (a - h).abs().total_cmp(&(b - h).abs()));
        !floor_here && nearest.is_some_and(|n| (y - n).abs() <= LEVEL)
    }
}

/// A search place: where the walker stands (`pose`, local `x`, `z`), and the point the move there
/// aimed at (handed out: walked to from the last place, the walker stands at `pose` again).
struct Node {
    pose: Pose,
    x: f64,
    z: f64,
    aim: (f64, f64),
    g: f64,
    parent: u32,
}

/// One side of the search: its nodes, those waiting, and the places it has.
#[derive(Default)]
struct Side {
    nodes: Vec<Node>,
    keys: Vec<Key>,
    heap: BinaryHeap<Queued>,
    best: HashMap<Key, f64>,
    /// Every place reached, with its latest node.
    seen: HashMap<Key, u32>,
    closed: HashSet<Key>,
}

impl Side {
    fn add(&mut self, n: Node, k: Key, f: f64) -> u32 {
        let i = self.nodes.len() as u32;
        self.best.insert(k, n.g);
        self.seen.insert(k, i);
        self.nodes.push(n);
        self.keys.push(k);
        self.heap.push(Queued(f, i));
        i
    }

    /// The next node to expand (each place once).
    fn pop(&mut self) -> Option<u32> {
        while let Some(Queued(_, i)) = self.heap.pop() {
            if self.closed.insert(self.keys[i as usize]) {
                return Some(i);
            }
        }
        None
    }

    fn at(&self, i: u32) -> (Pose, f64, f64, f64) {
        let n = &self.nodes[i as usize];
        (n.pose, n.x, n.z, n.g)
    }

    /// The way from the side's origin to node `i`: the origin as it is, then each move's aim at the
    /// height it arrived at.
    fn chain(&self, m: &Mover, mut i: u32) -> Vec<Pose> {
        let mut out = vec![];
        while i != u32::MAX {
            let n = &self.nodes[i as usize];
            out.push(if n.parent == u32::MAX { n.pose } else { m.pose(n.aim.0, n.aim.1, n.pose.y) });
            i = n.parent;
        }
        out.reverse();
        out
    }
}

#[derive(PartialEq)]
struct Queued(f64, u32);

impl Eq for Queued {}

impl PartialOrd for Queued {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Queued {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        o.0.total_cmp(&self.0).then(o.1.cmp(&self.1))
    }
}

/// The search prefers progress: a way somewhat longer than the shortest, found soon.
const GREED: f64 = 1.6;
/// From a node this near the target the target itself is tried.
const TRY_TARGET: f64 = 3.0 * LATTICE;
/// From the start: short moves in sixteen directions, these long (a rim, a seam).
const START_PROBES: [f64; 4] = [6.0, 12.0, 24.0, 40.0];

impl<'a> Mover<'a> {
    fn moves(&self) -> &MoveCache {
        &self.p.clip.as_ref().expect("a mover has a clipper").memory.moves
    }

    fn line_free(a: (f64, f64), b: (f64, f64), avoid: &[Avoid]) -> bool {
        avoid.iter().all(|c| to_segment((c.x as f64, c.z as f64), a, b) >= c.r as f64)
    }

    fn inside(lim: &Limits, t: (f64, f64)) -> bool {
        lim.within.is_none_or(|(a, b, r)| to_segment(t, a, b) <= r)
    }

    /// The places one move from (x, z): the lattice points around it, and from a start (or an end)
    /// short moves in sixteen directions (to points as a route hands them out, so a move searched
    /// is the move walked).
    fn around(&self, x: f64, z: f64, probes: bool, l: f64) -> Vec<(f64, f64)> {
        let mut out = vec![];
        if probes {
            for k in 0..16 {
                let a = k as f64 * std::f64::consts::PI / 8.0;
                for r in START_PROBES {
                    out.push(self.fit(x + a.cos() * r, z + a.sin() * r));
                }
            }
        }
        let (ix0, ix1) = (((x - 1.5 * l) / l).ceil() as i64, ((x + 1.5 * l) / l).floor() as i64);
        let (iz0, iz1) = (((z - 1.5 * l) / l).ceil() as i64, ((z + 1.5 * l) / l).floor() as i64);
        for ix in ix0..=ix1 {
            for iz in iz0..=iz1 {
                let (tx, tz) = (ix as f64 * l, iz as f64 * l);
                let d = (tx - x).hypot(tz - z);
                if d > 1.0 && d <= 1.5 * l {
                    out.push((tx, tz));
                }
            }
        }
        out
    }

    /// Where the search may arrive: the destination, and (with an arrival) the lattice points
    /// within it, on each of their surfaces (the floor's only, where the target names one).
    fn roots(&self, target: &Target, l: f64) -> Vec<Pose> {
        let mut points = vec![target.at];
        if target.near > AT_END {
            let r = target.near.min(200.0);
            let (ix0, ix1) = (((target.at.0 - r) / l).ceil() as i64, ((target.at.0 + r) / l).floor() as i64);
            let (iz0, iz1) = (((target.at.1 - r) / l).ceil() as i64, ((target.at.1 + r) / l).floor() as i64);
            for ix in ix0..=ix1 {
                for iz in iz0..=iz1 {
                    let (x, z) = (ix as f64 * l, iz as f64 * l);
                    if (x - target.at.0).hypot(z - target.at.1) <= target.near {
                        points.push((x, z));
                    }
                }
            }
        }
        let mut out = vec![];
        for (x, z) in points {
            if !self.p.covered(x as f32, z as f32) {
                continue;
            }
            let at = self.pose(x, z, 0.0).pos();
            let mut surfaces: Vec<f32> = self.p.floors_y(&at);
            surfaces.extend(self.p.terrain_y(&at));
            for y in surfaces {
                if y.is_finite() && target.reached(x, z, y as f64) {
                    out.push(self.pose(x, z, y as f64));
                }
            }
        }
        out
    }

    /// A search from both ends at once: forwards from the start by moves the clipper completes, and
    /// backwards from where it may arrive (the places from which a completed move leads there). The
    /// side with fewer places waiting goes on, so an end in a closed pocket is told at once. They
    /// meet at a place both have: the way is the one side's moves and then the other's.
    fn search(&self, start: Pose, target: &Target, avoid: &[Avoid], lim: &Limits) -> Found {
        let (sx, sz, _) = self.local(&start);
        if target.reached(sx, sz, start.y) {
            return Found::Way(vec![start]);
        }
        let to_end = |x: f64, z: f64| (x - target.at.0).hypot(z - target.at.1);
        let to_start = |x: f64, z: f64| (x - sx).hypot(z - sz);
        let mut fwd = Side::default();
        fwd.add(Node { pose: start, x: sx, z: sz, aim: (sx, sz), g: 0.0, parent: u32::MAX }, Self::key_on(sx, sz, start.y, lim.lattice), GREED * to_end(sx, sz));
        let mut bwd = Side::default();
        for r in self.roots(target, lim.lattice) {
            let (x, z, y) = self.local(&r);
            bwd.add(Node { pose: r, x, z, aim: (x, z), g: 0.0, parent: u32::MAX }, Self::key_on(x, z, y, lim.lattice), GREED * to_start(x, z));
        }
        // Without a surface to arrive on (no heights) the forward side alone.
        // The destination's side, while it has places left: once it runs dry the start's side goes
        // on alone (it can still arrive by its own moves near the destination; the destination's
        // side running dry proves nothing). Meetings with what it found count still.
        let meet = !bwd.heap.is_empty();
        let mut two_sided = meet;
        let mut expanded = 0usize;
        loop {
            if expanded % 8 == 0 && Instant::now() >= lim.deadline || expanded >= lim.expansions {
                if std::env::var_os("NIX_SEARCH_TRACE").is_some() {
                    eprintln!("TRACE lattice {} cut: fwd {} closed {} open, bwd {} closed {} open, {:?} -> {:?} roots {}", lim.lattice, fwd.closed.len(), fwd.heap.len(), bwd.closed.len(), bwd.heap.len(), (sx, sz, start.y), target.at, bwd.nodes.iter().filter(|n| n.parent == u32::MAX).count());
                }
                return Found::Cut;
            }
            // The side that has done less goes on (a side in a pocket runs dry soon).
            let forward = !two_sided || fwd.nodes.len() <= bwd.nodes.len();
            let side = if forward { &mut fwd } else { &mut bwd };
            let Some(i) = side.pop() else {
                if !forward {
                    two_sided = false;
                    continue;
                }
                if std::env::var_os("NIX_SEARCH_TRACE").is_some() {
                    eprintln!("TRACE lattice {} exhausted: {}", lim.lattice, side.closed.len());
                }
                return Found::Nothing(Exhausted { forward: true, keys: side.closed.iter().copied().filter(|k| k.0).collect() });
            };
            expanded += 1;
            if forward {
                if let Some(way) = self.forward(i, &mut fwd, &bwd, meet, target, avoid, lim, &to_end) {
                    return Found::Way(way);
                }
            } else if let Some(way) = self.backward(i, &fwd, &mut bwd, target, avoid, lim, &to_start) {
                return Found::Way(way);
            }
        }
    }

    /// A search on the coarse lattice first (a quarter of the places: long ways round), with half
    /// the time; when it has no way, on the fine one with what is left (narrow passages). Only the
    /// fine search's end tells anything beyond itself.
    fn find(&self, start: Pose, target: &Target, avoid: &[Avoid], deadline: Instant, expansions: usize, within: Option<((f64, f64), (f64, f64), f64)>) -> Found {
        let now = Instant::now();
        let half = now + deadline.saturating_duration_since(now) / 2;
        let coarse = Limits { deadline: half, expansions, within, lattice: COARSE };
        if let Found::Way(w) = self.search(start, target, avoid, &coarse) {
            return Found::Way(w);
        }
        self.search(start, target, avoid, &Limits { deadline, expansions, within, lattice: LATTICE })
    }

    /// One forward expansion; Some(way) when it arrives.
    #[allow(clippy::too_many_arguments)]
    fn forward(&self, i: u32, fwd: &mut Side, bwd: &Side, two_sided: bool, target: &Target, avoid: &[Avoid], lim: &Limits, to_end: &dyn Fn(f64, f64) -> f64) -> Option<Vec<Pose>> {
        let (pose, x, z, g) = fwd.at(i);
        // The target itself, from near it: where the walk there stops (a rock's edge) may be near
        // enough.
        if to_end(x, z) <= TRY_TARGET.max(target.near + LATTICE) && Self::line_free((x, z), target.at, avoid) {
            if let Some(end) = self.walk_until(&pose, target.at) {
                // (Handed out as where it stopped: a move there that completes.)
                let (ex, ez, _) = self.local(&end);
                let aim = self.fit(ex, ez);
                if let Some(end) = self.walk(&pose, aim) {
                    let (ex, ez, ey) = self.local(&end);
                    if target.reached(ex, ez, ey) {
                        let mut way = fwd.chain(self, i);
                        way.push(self.pose(aim.0, aim.1, ey));
                        return Some(way);
                    }
                }
            }
        }
        let here = fwd.keys[i as usize];
        let l = lim.lattice;
        for (tx, tz) in self.around(x, z, i == 0, l) {
            if !self.p.covered(tx as f32, tz as f32) || !Self::inside(lim, (tx, tz)) || !Self::line_free((x, z), (tx, tz), avoid) {
                continue;
            }
            // Between lattice places the window may know the answer already.
            let dir = here.0.then(|| dir_of((tx / l).round() as i32 - here.1, (tz / l).round() as i32 - here.2)).flatten();
            // A move ends where the clipper puts it, known or walked now alike: the window keeps
            // only moves from a lattice place that end exactly on the next (or are refused); one
            // that stops a hair short (pushed off a wall) is walked each time, its end as it is.
            let end = match dir.map(|d| MoveCache::pack(here, d, false, l)) {
                Some(key) => match self.moves().get(key) {
                    Some(y) if y.is_nan() => None,
                    Some(y) => Some(self.pose(tx, tz, y)),
                    None => {
                        let end = self.walk(&pose, (tx, tz));
                        match end {
                            None => self.moves().put(key, f64::NAN),
                            Some(e) if self.local(&e).0 == tx && self.local(&e).1 == tz => self.moves().put(key, e.y),
                            Some(_) => {}
                        }
                        end
                    }
                },
                None => self.walk(&pose, (tx, tz)),
            };
            let Some(end) = end else { continue };
            let (ex, ez, ey) = self.local(&end);
            let k = Self::key_on(ex, ez, ey, l);
            if fwd.closed.contains(&k) {
                continue;
            }
            let ng = g + (tx - x).hypot(tz - z);
            if fwd.best.get(&k).is_some_and(|b| *b <= ng) {
                continue;
            }
            if target.reached(ex, ez, ey) {
                let mut way = fwd.chain(self, i);
                way.push(self.pose(tx, tz, ey));
                return Some(way);
            }
            let j = fwd.add(Node { pose: end, x: ex, z: ez, aim: (tx, tz), g: ng, parent: i }, k, ng + GREED * to_end(ex, ez));
            if two_sided {
                if let Some(&b) = bwd.seen.get(&k) {
                    if let Some(way) = self.join(fwd.chain(self, j), end, bwd, b, target) {
                        return Some(way);
                    }
                }
            }
        }
        None
    }

    /// One backward expansion: the places from which a completed move leads to node `i`.
    #[allow(clippy::too_many_arguments)]
    fn backward(&self, i: u32, fwd: &Side, bwd: &mut Side, target: &Target, avoid: &[Avoid], lim: &Limits, to_start: &dyn Fn(f64, f64) -> f64) -> Option<Vec<Pose>> {
        let (pose, x, z, g) = bwd.at(i);
        let root = bwd.nodes[i as usize].parent == u32::MAX;
        let here = bwd.keys[i as usize];
        let l = lim.lattice;
        for (qx, qz) in self.around(x, z, root, l) {
            if !self.p.covered(qx as f32, qz as f32) || !Self::inside(lim, (qx, qz)) || !Self::line_free((qx, qz), (x, z), avoid) {
                continue;
            }
            // The surface there nearest this node's height, and a move from it that ends here on
            // this node's floor (known already between lattice places, or found out).
            let find = || -> Option<f64> {
                let qy = self.v.surface_height(&self.pose(qx, qz, pose.y), None, true).filter(|y| y.is_finite())?;
                let end = self.walk(&self.pose(qx, qz, qy), (x, z))?;
                ((end.y - pose.y).abs() <= LEVEL).then_some(qy)
            };
            let dir = here.0.then(|| dir_of((qx / l).round() as i32 - here.1, (qz / l).round() as i32 - here.2)).flatten();
            let qy = match dir.map(|d| MoveCache::pack(here, d, true, l)) {
                Some(key) => match self.moves().get(key) {
                    Some(y) if y.is_nan() => None,
                    Some(y) => Some(y),
                    None => {
                        let qy = find();
                        self.moves().put(key, qy.unwrap_or(f64::NAN));
                        qy
                    }
                },
                None => find(),
            };
            let Some(qy) = qy else { continue };
            let from = self.pose(qx, qz, qy);
            let k = Self::key_on(qx, qz, qy, l);
            if bwd.closed.contains(&k) {
                continue;
            }
            let ng = g + (qx - x).hypot(qz - z);
            if bwd.best.get(&k).is_some_and(|b| *b <= ng) {
                continue;
            }
            let j = bwd.add(Node { pose: from, x: qx, z: qz, aim: (qx, qz), g: ng, parent: i }, k, ng + GREED * to_start(qx, qz));
            if let Some(&f) = fwd.seen.get(&k) {
                if let Some(way) = self.join(fwd.chain(self, f), fwd.nodes[f as usize].pose, bwd, j, target) {
                    return Some(way);
                }
            }
        }
        None
    }

    /// The forward way to a meeting place and on along the backward side's moves from there (node
    /// `b` of `bwd`), each move walked from where the last ended (`at`: where the forward way
    /// leaves the walker); None when one of them does not walk from there after all.
    fn join(&self, mut way: Vec<Pose>, mut at: Pose, bwd: &Side, b: u32, target: &Target) -> Option<Vec<Pose>> {
        let mut k = bwd.nodes[b as usize].parent;
        while k != u32::MAX {
            let n = &bwd.nodes[k as usize];
            let end = self.walk(&at, (n.x, n.z))?;
            if (end.y - n.pose.y).abs() > LEVEL {
                return None;
            }
            way.push(self.pose(n.x, n.z, end.y));
            at = end;
            k = n.parent;
        }
        let (x, z, y) = self.local(&at);
        target.reached(x, z, y).then_some(way)
    }

    /// The key a node was filed under (lattice points by their lattice place).
    fn key(x: f64, z: f64, y: f64) -> (bool, i32, i32, i32) {
        Self::key_on(x, z, y, LATTICE)
    }

    /// A place is told apart exactly: on a lattice point only exactly on it (the window's known
    /// moves are moves from there), others to the hundredth, the height to the twentieth (a hair at
    /// a deck's edge or off a wall, or a deck 2 over the ground, makes another place with other
    /// moves).
    fn key_on(x: f64, z: f64, y: f64, l: f64) -> (bool, i32, i32, i32) {
        let (ix, iz) = ((x / l).round(), (z / l).round());
        let h = (y / SAME_HEIGHT).round() as i32;
        if ix * l == x && iz * l == z {
            (true, ix as i32, iz as i32, h)
        } else {
            (false, (x * 100.0).round() as i32, (z * 100.0).round() as i32, h)
        }
    }

    /// A way (its start, then the points its moves aimed at) joined into straight stretches the
    /// clipper walks, each from where the last ended (the start left out). The way's own moves,
    /// walked one by one from its start, are the fallback: a stretch that ends exactly where they
    /// would have keeps that; one that ends elsewhere (a hair off a wall) is taken where the way
    /// goes on from there, and given up again for shorter ones if it later cannot. So only a move
    /// of the way that does not walk from where its last one ended stops it: the stretches as far
    /// as they go, and where the walker stands then, with the index of the way's point it stands
    /// for.
    fn smooth(&self, path: &[Pose], avoid: &[Avoid]) -> (Vec<Pose>, Option<(Pose, usize)>) {
        struct At {
            anchor: Pose,
            i: usize,
            /// Where the way's own moves leave the walker.
            exact: bool,
            /// Only stretches that end there.
            strict: bool,
        }
        let mut out: Vec<Pose> = vec![];
        let Some(first) = path.first() else { return (out, None) };
        let n = path.len() - 1;
        // The way's moves one by one, as far as they walk.
        let mut raw = vec![*first];
        for k in 1..=n {
            let (x, z, y) = self.handed(&path[k]);
            match self.walk(&raw[k - 1], (x, z)).filter(|e| (e.y - y).abs() <= 2.0 * LEVEL) {
                Some(e) => raw.push(e),
                None => break,
            }
        }
        let same = |a: &Pose, b: &Pose| {
            let ((ax, az, ay), (bx, bz, by)) = (self.local(a), self.local(b));
            ax == bx && az == bz && (ay - by).abs() <= 1e-4
        };
        let mut stack = vec![At { anchor: *first, i: 0, exact: true, strict: false }];
        loop {
            let s = stack.last().expect("the start stays");
            let (anchor, i, exact, strict) = (s.anchor, s.i, s.exact, s.strict);
            if i == n {
                return (out, None);
            }
            let (ax, az, _) = self.local(&anchor);
            let mut far = i + 1;
            while far < n {
                let (x, z, _) = self.local(&path[far + 1]);
                if (x - ax).hypot(z - az) > STRETCH {
                    break;
                }
                far += 1;
            }
            let step = ((far - i) / 24).max(1);
            let mut chosen = None;
            let mut j = far;
            while j > i {
                // The point as it is handed out (f32), and walked to as `walks_through` will.
                let (x, z, y) = self.handed(&path[j]);
                if exact && j == i + 1 {
                    // The way's own move.
                    if let Some(e) = raw.get(j) {
                        chosen = Some((j, *e, true));
                    }
                    break;
                }
                if Self::line_free((ax, az), (x, z), avoid) || j == i + 1 {
                    if let Some(end) = self.walk(&anchor, (x, z)) {
                        if raw.get(j).is_some_and(|r| same(&end, r)) {
                            chosen = Some((j, end, true));
                            break;
                        }
                        // Elsewhere: where the way can go on from there.
                        let onward = j == n || {
                            let (nx, nz, ny) = self.handed(&path[j + 1]);
                            self.walk(&end, (nx, nz)).is_some_and(|e| (e.y - ny).abs() <= 2.0 * LEVEL)
                        };
                        if !strict && (end.y - y).abs() <= 2.0 * LEVEL && onward {
                            chosen = Some((j, end, false));
                            break;
                        }
                    }
                }
                if j == i + 1 {
                    break;
                }
                j = j.saturating_sub(step).max(i + 1);
            }
            match chosen {
                Some((j, end, exact)) => {
                    let (x, z, _) = self.handed(&path[j]);
                    out.push(self.pose(x, z, end.y));
                    stack.push(At { anchor: end, i: j, exact, strict: false });
                }
                // The way's own move does not walk from where the last ended.
                None if exact => return (out, Some((anchor, i))),
                // Not from this hair: back to the last stretch's start, and the way's own ends from
                // there.
                None => {
                    stack.pop();
                    out.pop();
                    stack.last_mut().expect("the start is exact").strict = true;
                }
            }
        }
    }

    /// A way found, handed out: its stretches as far as they go; where one cannot go on from where
    /// the walker really stands (a hair at an edge or off a wall), a short search from there back
    /// onto the way a little further on (the rest kept), or failing that on to the destination; a
    /// few times at most. None when it still cannot be handed out.
    fn hand_out(&self, here: Pose, path: &[Pose], goal: &Target, avoid: &[Avoid], deadline: Instant) -> Option<Vec<Pos>> {
        let trace = std::env::var_os("NIX_SEARCH_TRACE").is_some();
        let mut out: Vec<Pos> = vec![];
        let mut path = path.to_vec();
        for _ in 0..REPAIRS {
            let (joined, stuck) = self.smooth(&path, avoid);
            out.extend(joined.iter().map(Pose::pos));
            let Some((anchor, i)) = stuck else {
                if out.is_empty() {
                    out.push(here.pos());
                }
                return self.p.walks_through(&here.pos(), &out).then_some(out);
            };
            // Back onto the way: its first point REJOIN on from where the walker stands.
            let n = path.len() - 1;
            let at = |q: &Pose| -> (f64, f64) {
                let (x, z, _) = self.local(q);
                (x, z)
            };
            let a = at(&anchor);
            let r = (i + 2..n).find(|&r| {
                let b = at(&path[r]);
                (b.0 - a.0).hypot(b.1 - a.1) >= REJOIN
            });
            let now = Instant::now();
            let short = now + deadline.saturating_duration_since(now).max(Duration::from_millis(20) * slow()) / 4;
            let rejoined = r.and_then(|r| {
                let (bx, bz, by) = self.local(&path[r]);
                let length = (bx - a.0).hypot(bz - a.1);
                let back = Target { at: (bx, bz), near: 1.0, floor: Some((by, LEVEL)), window: None };
                let lim = Limits { deadline: short, expansions: usize::MAX, within: Some((a, (bx, bz), (length * NEIGHBOURHOOD).max(60.0))), lattice: LATTICE };
                match self.search(anchor, &back, avoid, &lim) {
                    Found::Way(mut w) => {
                        w.extend_from_slice(&path[r + 1..]);
                        Some(w)
                    }
                    _ => None,
                }
            });
            if trace {
                eprintln!("TRACE stuck at {:?}, point {i} of {}: back onto the way at {r:?}: {}", a, path.len(), rejoined.is_some());
            }
            path = match rejoined {
                Some(p) => p,
                None => match self.search(anchor, goal, avoid, &Limits { deadline: short, expansions: usize::MAX, within: None, lattice: LATTICE }) {
                    Found::Way(p) => p,
                    _ => return None,
                },
            };
        }
        None
    }
}

/// A way is mended where it cannot be handed out at most this many times.
const REPAIRS: usize = 8;
/// ...by a search back onto it this far on from where the walker stands (a few lattice steps: past
/// the hair that stopped it, not a search of its own).
const REJOIN: f64 = 60.0;

// ───────────────────────────── what a window remembers ─────────────────────────────

/// A failed search is answered again from memory this long (characters move, obstacles go).
const REMEMBER: Duration = Duration::from_secs(20);
/// At most this many failures per window.
const REMEMBERED: usize = 64;
/// A remembered start answers for another this near, on the same floor and joined to it both
/// ways by a straight move (not the other side of a wall).
const SAME_START: f64 = 24.0;

/// The places remembered by all the failures of a window together, at most.
const REMEMBERED_PLACES: usize = 200_000;

/// What a failure tells.
enum Told {
    /// Its start (a search cut off): only starts joined to it.
    Start(Pose),
    /// An exhausted search: every place its start reached (`forward`), or every place from which
    /// the destination is reached.
    Places(Arc<Exhausted>),
}

struct Failure {
    told: Told,
    dest: (f64, f64),
    arrival: f32,
    avoid: Vec<Avoid>,
    at: Instant,
}

impl Failure {
    fn places(&self) -> usize {
        match &self.told {
            Told::Start(_) => 1,
            Told::Places(e) => e.keys.len(),
        }
    }
}

/// How long a failure is remembered (`NIX_ROUTE_REMEMBER_MS` sets another: tests).
fn remember_for() -> Duration {
    std::env::var("NIX_ROUTE_REMEMBER_MS").ok().and_then(|v| v.parse::<u64>().ok()).map_or(REMEMBER, Duration::from_millis)
}

/// What the searches of one window remember: their recent failures (shared by every character in
/// the window, bounded in number and in places, held only to look up or add).
#[derive(Default)]
pub(crate) struct Memory {
    failures: Mutex<VecDeque<Failure>>,
    /// The clipper's answers to moves between neighbouring lattice places.
    moves: MoveCache,
    /// The window itself (set by `window`), so that its graph can be built beside the searches.
    window: OnceLock<Weak<Product>>,
    /// The window's coarse graph, once built.
    graph: OnceLock<Coarse>,
    building: std::sync::atomic::AtomicBool,
    /// Its build failed (panicked): not under way, not tried again.
    graph_failed: std::sync::atomic::AtomicBool,
    /// Graph moves that did not walk from where a walker really arrives (node, direction).
    bad_moves: Mutex<HashSet<(u32, u8)>>,
}

/// Graph moves remembered as not walking, at most.
const BAD_MOVES: usize = 10_000;

// ───────────────────────────── the window's coarse graph ─────────────────────────────

/// Graphs built at the same moment in the process (each is a second or two of work).
static GRAPH_BUILDERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const GRAPH_BUILDERS_MAX: usize = 1;
/// While its graph is being built, a destination that failed lately is looked for again with this
/// share of the time.
const LATELY_SHARE: u32 = 10;
/// A graph way goes on from where a move of it really led (another floor) this many times at most.
const REENTRIES: u32 = 8;
/// Where the graph has no way, the fine lattice is looked at for this share of the time (a passage
/// too narrow for the graph near either end).
const NARROW_SHARE: u32 = 100;
/// A search that takes this long asks for the window's graph.
const WANTS_GRAPH: Duration = Duration::from_millis(15);
const NO_NODE: u32 = u32::MAX;
const DIRS: [(i32, i32); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];

/// Every place of the coarse lattice a character can stand on (a lattice point and one of its
/// surfaces) and the moves to its neighbours the clipper completes: built once per window, then
/// searched instead of the clipper (a long way round is a graph search of microseconds).
struct Coarse {
    /// Lattice index of the window's first column and row, and the size.
    ox: i32,
    oz: i32,
    w: i32,
    h: i32,
    /// Per lattice point, its nodes.
    cells: Vec<Vec<u32>>,
    /// The same once built, flat: cell `c`'s nodes are `cell_nodes[cell_start[c]..cell_start[c + 1]]`.
    cell_start: Vec<u32>,
    cell_nodes: Vec<u32>,
    y: Vec<f32>,
    at: Vec<(i32, i32)>,
    /// A node made where a move ended stands where it ended (off its lattice point by a little).
    off: Vec<(f32, f32)>,
    next: Vec<[u32; 8]>,
    /// The area of each node: nodes joined by moves in either direction (no way leads from one
    /// area to another).
    area: Vec<u32>,
}

impl Coarse {
    fn cell(&self, ix: i32, iz: i32) -> Option<usize> {
        let (x, z) = (ix - self.ox, iz - self.oz);
        (x >= 0 && z >= 0 && x < self.w && z < self.h).then(|| (z * self.w + x) as usize)
    }

    /// The node of lattice point (ix, iz) a walker standing at (x, z, y) is (to the hundredth).
    fn node(&self, ix: i32, iz: i32, at: (f64, f64, f64)) -> Option<u32> {
        let c = self.cell(ix, iz)?;
        self.nodes_at(c).iter().copied().find(|&n| {
            let (nx, nz) = self.pos(n);
            (self.y[n as usize] as f64 - at.2).abs() <= SAME_HEIGHT && (nx - at.0).abs() <= 0.01 && (nz - at.1).abs() <= 0.01
        })
    }

    fn add(&mut self, c: usize, ix: i32, iz: i32, y: f32, off: (f32, f32)) -> u32 {
        let n = self.y.len() as u32;
        self.y.push(y);
        self.at.push((ix, iz));
        self.off.push(off);
        self.next.push([NO_NODE; 8]);
        self.cells[c].push(n);
        n
    }

    /// Where node `n` is (window-local): its lattice point, or where the move that made it ended.
    fn pos(&self, n: u32) -> (f64, f64) {
        let (ix, iz) = self.at[n as usize];
        let (dx, dz) = self.off[n as usize];
        (ix as f64 * GRAPH_L + dx as f64, iz as f64 * GRAPH_L + dz as f64)
    }

    fn build(m: &Mover) -> Coarse {
        let keys: Vec<&(i32, i32)> = m.p.grids.keys().collect();
        let (rx0, rx1) = (keys.iter().map(|k| k.0).min().unwrap_or(0), keys.iter().map(|k| k.0).max().unwrap_or(0));
        let (rz0, rz1) = (keys.iter().map(|k| k.1).min().unwrap_or(0), keys.iter().map(|k| k.1).max().unwrap_or(0));
        let per = (crate::nav::SECTOR as f64 / GRAPH_L) as i32;
        let (ox, oz) = (rx0 * per, rz0 * per);
        let (w, h) = ((rx1 - rx0 + 1) * per, (rz1 - rz0 + 1) * per);
        let mut g = Coarse { ox, oz, w, h, cells: vec![vec![]; (w * h) as usize], cell_start: vec![], cell_nodes: vec![], y: vec![], at: vec![], off: vec![], next: vec![], area: vec![] };
        for iz in oz..oz + h {
            for ix in ox..ox + w {
                let c = g.cell(ix, iz).unwrap();
                let (x, z) = (ix as f64 * GRAPH_L, iz as f64 * GRAPH_L);
                if !m.p.covered(x as f32, z as f32) {
                    continue;
                }
                let at = m.pose(x, z, 0.0).pos();
                let mut s: Vec<f32> = m.p.floors_y(&at);
                s.extend(m.p.terrain_y(&at));
                s.retain(|v| v.is_finite());
                s.sort_by(|a, b| a.total_cmp(b));
                s.dedup_by(|a, b| (*a - *b).abs() <= SAME_HEIGHT as f32);
                for y in s {
                    g.add(c, ix, iz, y, (0.0, 0.0));
                }
            }
        }
        // Every node's moves; a move that ends on no known place there makes a new one (a ramp, a
        // gate's floor), whose moves are made in turn.
        let mut n = 0;
        while n < g.y.len() {
            let (ix, iz) = g.at[n];
            let (x, z) = g.pos(n as u32);
            let from = m.pose(x, z, g.y[n] as f64);
            for (d, (dx, dz)) in DIRS.iter().enumerate() {
                let (qx, qz) = (ix + dx, iz + dz);
                let Some(c) = g.cell(qx, qz) else { continue };
                if !m.p.covered((qx as f64 * GRAPH_L) as f32, (qz as f64 * GRAPH_L) as f32) {
                    continue;
                }
                if let Some(end) = m.walk(&from, (qx as f64 * GRAPH_L, qz as f64 * GRAPH_L)) {
                    // The place it really arrived at: one of the known places there only where
                    // it ended exactly on it (a hair off an edge can change the next move).
                    let (ex, ez, _) = m.local(&end);
                    let known = g.cells[c].iter().copied().find(|&k| {
                        let (kx, kz) = g.pos(k);
                        (g.y[k as usize] as f64 - end.y).abs() <= SAME_HEIGHT && (kx - ex).abs() <= 0.01 && (kz - ez).abs() <= 0.01
                    });
                    let q = match known {
                        Some(q) => q,
                        None => g.add(c, qx, qz, end.y as f32, ((ex - qx as f64 * GRAPH_L) as f32, (ez - qz as f64 * GRAPH_L) as f32)),
                    };
                    g.next[n][d] = q;
                }
            }
            n += 1;
        }
        // Areas: union-find over the moves.
        let mut parent: Vec<u32> = (0..g.y.len() as u32).collect();
        fn root(p: &mut [u32], mut i: u32) -> u32 {
            while p[i as usize] != i {
                p[i as usize] = p[p[i as usize] as usize];
                i = p[i as usize];
            }
            i
        }
        for n in 0..g.y.len() {
            for &q in &g.next[n] {
                if q != NO_NODE {
                    let (a, b) = (root(&mut parent, n as u32), root(&mut parent, q));
                    if a != b {
                        parent[a as usize] = b;
                    }
                }
            }
        }
        g.area = (0..g.y.len() as u32).map(|n| root(&mut parent, n)).collect();
        // Flat cells.
        let cells = std::mem::take(&mut g.cells);
        g.cell_start = Vec::with_capacity(cells.len() + 1);
        g.cell_nodes = Vec::with_capacity(g.y.len());
        for c in cells {
            g.cell_start.push(g.cell_nodes.len() as u32);
            g.cell_nodes.extend(c);
        }
        g.cell_start.push(g.cell_nodes.len() as u32);
        // The node columns grew by pushing (up to twice what they hold); the graph is kept as long
        // as its window.
        g.y.shrink_to_fit();
        g.at.shrink_to_fit();
        g.off.shrink_to_fit();
        g.next.shrink_to_fit();
        g
    }

    fn heap_bytes(&self) -> usize {
        self.cells.capacity() * std::mem::size_of::<Vec<u32>>()
            + self.cells.iter().map(|c| c.capacity() * 4).sum::<usize>()
            + (self.cell_start.capacity() + self.cell_nodes.capacity() + self.y.capacity() + self.area.capacity()) * 4
            + (self.at.capacity() + self.off.capacity()) * 8
            + self.next.capacity() * 32
    }

    fn nodes_at(&self, c: usize) -> &[u32] {
        if self.cell_start.is_empty() {
            &self.cells[c]
        } else {
            &self.cell_nodes[self.cell_start[c] as usize..self.cell_start[c + 1] as usize]
        }
    }

    /// A way from `start` to `target` over the graph: Ok(Some(poses)), Ok(None) when the graph has
    /// no way, Err(()) when it cannot tell (neither end joins it).
    #[allow(clippy::too_many_arguments)]
    fn route(&self, m: &Mover, start: Pose, target: &Target, avoid: &[Avoid], deadline: Instant, bad: &Mutex<HashSet<(u32, u8)>>, depth: u32) -> Result<Option<Vec<Pose>>, ()> {
        let (sx, sz, _) = m.local(&start);
        let near = |x: f64, z: f64, r: f64| -> Vec<(i32, i32)> {
            let (i0, i1) = (((x - r) / GRAPH_L).ceil() as i32, ((x + r) / GRAPH_L).floor() as i32);
            let (j0, j1) = (((z - r) / GRAPH_L).ceil() as i32, ((z + r) / GRAPH_L).floor() as i32);
            let mut v = vec![];
            for i in i0..=i1 {
                for j in j0..=j1 {
                    if (i as f64 * GRAPH_L - x).hypot(j as f64 * GRAPH_L - z) <= r {
                        v.push((i, j));
                    }
                }
            }
            v
        };
        // The start joins the nodes it reaches by one move.
        let mut entry: Vec<(u32, Pose, f64)> = vec![];
        for (i, j) in near(sx, sz, 2.0 * GRAPH_L) {
            let (x, z) = (i as f64 * GRAPH_L, j as f64 * GRAPH_L);
            if !Mover::line_free((sx, sz), (x, z), avoid) {
                continue;
            }
            if let Some(end) = m.walk(&start, (x, z)) {
                let (ex, ez, ey) = m.local(&end);
                let close = self.cell(i, j).and_then(|c| {
                    self.nodes_at(c).iter().copied().filter(|&k| (self.y[k as usize] as f64 - ey).abs() <= 1.0).min_by(|a, b| {
                        let d = |k: u32| {
                            let (kx, kz) = self.pos(k);
                            (kx - ex).hypot(kz - ez) + (self.y[k as usize] as f64 - ey).abs()
                        };
                        d(*a).total_cmp(&d(*b))
                    })
                });
                if let Some(n) = self.node(i, j, (ex, ez, ey)).or(close) {
                    entry.push((n, end, (x - sx).hypot(z - sz)));
                }
            }
        }
        // The nodes from which one move arrives.
        let mut exit: HashMap<u32, Pose> = HashMap::new();
        for (i, j) in near(target.at.0, target.at.1, target.near.min(200.0) + 2.0 * GRAPH_L) {
            let Some(c) = self.cell(i, j) else { continue };
            for &n in self.nodes_at(c) {
                let (x, z) = self.pos(n);
                let y = self.y[n as usize] as f64;
                if target.reached(x, z, y) {
                    exit.insert(n, m.pose(x, z, y));
                    continue;
                }
                if !Mover::line_free((x, z), target.at, avoid) {
                    continue;
                }
                if let Some(end) = m.walk(&m.pose(x, z, y), target.at) {
                    let (ex, ez, ey) = m.local(&end);
                    if target.reached(ex, ez, ey) {
                        exit.insert(n, end);
                    }
                }
            }
        }
        // A start off the graph: the graph cannot tell. A destination no place of the graph arrives
        // at by a move (in rock, under water): no way over it (as for another area).
        if entry.is_empty() {
            return Err(());
        }
        if exit.is_empty() {
            return Ok(None);
        }
        // Not one area: no way, without a search.
        if !entry.iter().any(|(n, _, _)| exit.keys().any(|e| self.area[*e as usize] == self.area[*n as usize])) {
            return Ok(None);
        }
        // A* over the graph; its way walked move by move from where each ended. A move that does
        // not walk from there (the clipper's answer can turn on a hair at an edge) is left out and
        // the graph searched again, a few times.
        for attempt in 0..64 {
            if std::env::var_os("NIX_SEARCH_TRACE").is_some() && attempt > 0 {
                eprintln!("TRACE graph attempt {attempt}");
            }
            let Some((nodes, last)) = self.astar(&entry, &exit, avoid, deadline, bad)? else { return Ok(None) };
            let first = entry.iter().filter(|e| e.0 == nodes[0]).min_by(|a, b| a.2.total_cmp(&b.2)).map(|e| e.1).ok_or(())?;
            // (Its aim: the lattice point the walk there ended within a hair of.)
            let (fx, fz, fy) = m.local(&first);
            let mut way = vec![start, m.pose((fx / GRAPH_L).round() * GRAPH_L, (fz / GRAPH_L).round() * GRAPH_L, fy)];
            let mut at = first;
            let mut broke = None;
            for w in nodes.windows(2) {
                // The move as the graph made it: to the lattice point.
                let (ix, iz) = self.at[w[1] as usize];
                let (x, z) = (ix as f64 * GRAPH_L, iz as f64 * GRAPH_L);
                match m.walk(&at, (x, z)).filter(|e| (e.y - self.y[w[1] as usize] as f64).abs() <= LEVEL) {
                    Some(end) => {
                        way.push(m.pose(x, z, end.y));
                        at = end;
                    }
                    None => {
                        let moved = m.walk(&at, (x, z));
                        if std::env::var_os("NIX_SEARCH_TRACE").is_some() {
                            let (px, pz) = self.pos(w[0]);
                            eprintln!("TRACE broke at {} of {}: from {:?} (node {:?} y {}) to {:?} y {}; moved {:?}", way.len(), nodes.len(), m.local(&at), (px, pz), self.y[w[0] as usize], (x, z), self.y[w[1] as usize], moved.map(|e| m.local(&e)));
                        }
                        // The move walks, onto another floor than the graph's (its start a hair
                        // higher or lower): the way goes on over the graph from there.
                        if let Some(end) = moved.filter(|_| depth < REENTRIES) {
                            if let Ok(Some(rest)) = self.route(m, end, target, avoid, deadline, bad, depth + 1) {
                                way.push(m.pose(x, z, end.y));
                                way.extend_from_slice(&rest[1..]);
                                return Ok(Some(way));
                            }
                        }
                        broke = Some((w[0], w[1]));
                        break;
                    }
                }
            }
            if let Some((p, q)) = broke {
                if let Some(d) = self.next[p as usize].iter().position(|&n| n == q) {
                    bad.lock().unwrap().insert((p, d as u8));
                }
                continue;
            }
            // The last move, to the destination itself.
            let (ax, az, ay) = m.local(&at);
            if target.reached(ax, az, ay) {
                return Ok(Some(way));
            }
            match m.walk(&at, target.at).filter(|e| {
                let (x, z, y) = m.local(e);
                target.reached(x, z, y)
            }) {
                Some(end) => {
                    way.push(m.pose(target.at.0, target.at.1, end.y));
                    return Ok(Some(way));
                }
                None => {
                    exit.remove(&last);
                    if exit.is_empty() {
                        return Ok(None);
                    }
                }
            }
        }
        Err(())
    }

    /// The graph's A* from the entries to an exit, without the moves in `bad`: Ok(None) when there
    /// is none, Err when the time ran out.
    #[allow(clippy::type_complexity)]
    fn astar(&self, entry: &[(u32, Pose, f64)], exit: &HashMap<u32, Pose>, avoid: &[Avoid], deadline: Instant, bad: &Mutex<HashSet<(u32, u8)>>) -> Result<Option<(Vec<u32>, u32)>, ()> {
        let bad = bad.lock().unwrap().clone();
        let goal = exit.keys().next().map(|&n| self.pos(n)).unwrap_or((0.0, 0.0));
        let h = |n: u32| {
            let (x, z) = self.pos(n);
            ((x - goal.0).hypot(z - goal.1) - 2.0 * GRAPH_L).max(0.0)
        };
        let mut g = vec![f64::INFINITY; self.y.len()];
        let mut came = vec![NO_NODE; self.y.len()];
        let mut heap = BinaryHeap::new();
        for (n, _, d) in entry {
            if *d < g[*n as usize] {
                g[*n as usize] = *d;
                heap.push(Queued(d + h(*n), *n));
            }
        }
        let mut done = None;
        let mut popped = 0usize;
        while let Some(Queued(_, n)) = heap.pop() {
            popped += 1;
            if popped % 1024 == 0 && Instant::now() >= deadline {
                return Err(());
            }
            if exit.contains_key(&n) {
                done = Some(n);
                break;
            }
            let (x, z) = self.pos(n);
            for (d, &q) in self.next[n as usize].iter().enumerate() {
                if q == NO_NODE || bad.contains(&(n, d as u8)) {
                    continue;
                }
                let (qx, qz) = self.pos(q);
                if !avoid.is_empty() && !Mover::line_free((x, z), (qx, qz), avoid) {
                    continue;
                }
                let step = if d % 2 == 0 { GRAPH_L } else { GRAPH_L * std::f64::consts::SQRT_2 };
                let ng = g[n as usize] + step;
                if ng < g[q as usize] {
                    g[q as usize] = ng;
                    came[q as usize] = n;
                    heap.push(Queued(ng + h(q), q));
                }
            }
        }
        let Some(last) = done else { return Ok(None) };
        let mut nodes = vec![];
        let mut n = last;
        while n != NO_NODE {
            nodes.push(n);
            n = came[n as usize];
        }
        nodes.reverse();
        Ok(Some((nodes, last)))
    }
}

impl Memory {
    /// The window's graph, or None; asking for it starts its build beside the searches (once, a few
    /// windows at a time).
    fn graph(&self, want: bool) -> Option<&Coarse> {
        if let Some(g) = self.graph.get() {
            return Some(g);
        }
        if want && std::env::var_os("NIX_ROUTE_NO_GRAPH").is_none() {
            use std::sync::atomic::Ordering::SeqCst;
            let p = self.window.get().and_then(Weak::upgrade)?;
            if !self.building.swap(true, SeqCst) {
                if GRAPH_BUILDERS.fetch_add(1, SeqCst) < GRAPH_BUILDERS_MAX {
                    std::thread::spawn(move || {
                        // The slot is given back however the build ends; a build that panics is
                        // not under way any more (and not tried again for this window).
                        struct Slot(Arc<Product>);
                        impl Drop for Slot {
                            fn drop(&mut self) {
                                use std::sync::atomic::Ordering::SeqCst;
                                if std::thread::panicking() {
                                    if let Some(c) = self.0.clip.as_ref() {
                                        c.memory.graph_failed.store(true, SeqCst);
                                    }
                                }
                                GRAPH_BUILDERS.fetch_sub(1, SeqCst);
                            }
                        }
                        let _slot = Slot(p.clone());
                        if std::env::var("NIX_ROUTE_GRAPH_PANIC").ok().is_some_and(|r| u16::from_str_radix(r.trim_start_matches("0x"), 16).ok() == Some(p.region)) {
                            panic!("a graph build that fails (test)");
                        }
                        // (Tests: a build that takes this much longer, `NIX_ROUTE_GRAPH_DELAY_MS`.)
                        if let Some(ms) = std::env::var("NIX_ROUTE_GRAPH_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
                            std::thread::sleep(Duration::from_millis(ms));
                        }
                        if let Some(m) = Mover::new(&p) {
                            let t = Instant::now();
                            let g = Coarse::build(&m);
                            if std::env::var_os("NIX_SEARCH_TRACE").is_some() {
                                eprintln!("TRACE graph of {:#06x}: {} nodes in {:?}", p.region, g.y.len(), t.elapsed());
                            }
                            let _ = p.clip.as_ref().expect("a mover has a clipper").memory.graph.set(g);
                        }
                    });
                } else {
                    GRAPH_BUILDERS.fetch_sub(1, SeqCst);
                    self.building.store(false, SeqCst);
                }
            }
        }
        None
    }

    /// The window's graph is being built now.
    fn building_now(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.building.load(SeqCst) && self.graph.get().is_none() && !self.graph_failed.load(SeqCst)
    }

    /// A search for this destination (this arrival, these places to avoid) failed lately.
    fn failed_lately(&self, dest: (f64, f64), arrival: f32, avoid: &[Avoid]) -> bool {
        let now = Instant::now();
        let ttl = remember_for();
        self.failures
            .lock()
            .unwrap()
            .iter()
            .any(|e| now.duration_since(e.at) < ttl && (e.dest.0 - dest.0).hypot(e.dest.1 - dest.1) <= 0.5 && e.arrival == arrival && e.avoid == avoid)
    }

    /// The graph built for this window (tests): wait for it up to `wait`.
    pub(crate) fn graph_ready(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        loop {
            if self.graph(true).is_some() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The moves between neighbouring lattice places the searches have made, and where they ended:
/// the same move is asked again and again by the searches of a window (bounded: a shard that
/// fills up starts afresh).
#[derive(Default)]
struct MoveCache {
    shards: [Mutex<HashMap<u64, f64>>; 16],
}

/// Moves kept per shard: some 65 000 a window (about 2 MB), as windows are kept unheld for a while
/// (KEEP_FOR, up to KEPT_WINDOWS) and a window in use for hours filled all it was allowed.
const MOVES_PER_SHARD: usize = 4_096;

impl MoveCache {
    /// Key of the move from (`backward`: to) lattice place `k` in direction `dir` (0..8).
    fn pack(k: Key, dir: usize, backward: bool, l: f64) -> u64 {
        // x, z: 16 bits each (lattice places), height: 22 bits, direction 3, backward 1, coarse 1.
        (k.1 as i16 as u16 as u64) | (k.2 as i16 as u16 as u64) << 16 | ((k.3 as u64) & 0x3f_ffff) << 32 | (dir as u64) << 54 | (backward as u64) << 57 | ((l != LATTICE) as u64) << 58
    }

    fn shard(&self, key: u64) -> &Mutex<HashMap<u64, f64>> {
        &self.shards[((key ^ (key >> 17) ^ (key >> 33)) % 16) as usize]
    }

    /// A known answer: Some(height it ends at), Some(NaN) refused, None not known.
    fn get(&self, key: u64) -> Option<f64> {
        self.shard(key).lock().unwrap().get(&key).copied()
    }

    fn put(&self, key: u64, y: f64) {
        let mut s = self.shard(key).lock().unwrap();
        if s.len() >= MOVES_PER_SHARD {
            s.clear();
        }
        s.insert(key, y);
    }

    fn len(&self) -> usize {
        self.shards.iter().map(|s| s.lock().unwrap().len()).sum()
    }
}

/// The direction (0..8) from lattice place (x, z) to its neighbour (x + dx, z + dz).
fn dir_of(dx: i32, dz: i32) -> Option<usize> {
    [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)].iter().position(|d| *d == (dx, dz))
}

impl Memory {
    fn failed(&self, m: &Mover, start: &Pose, dest: (f64, f64), arrival: f32, avoid: &[Avoid]) -> bool {
        let now = Instant::now();
        let ttl = remember_for();
        let candidates: Vec<(Option<Pose>, Option<Arc<Exhausted>>, bool)> = {
            let mut f = self.failures.lock().unwrap();
            f.retain(|e| now.duration_since(e.at) < ttl);
            f.iter()
                .filter_map(|e| {
                    let same = (e.dest.0 - dest.0).hypot(e.dest.1 - dest.1) <= 0.5 && e.arrival == arrival && e.avoid == avoid;
                    match &e.told {
                        Told::Start(p) if same => Some((Some(*p), None, true)),
                        // Everything a start reaches tells for any destination (without places
                        // to avoid, which come and go).
                        Told::Places(x) if same || x.forward && e.avoid.is_empty() && avoid.is_empty() => Some((None, Some(x.clone()), same)),
                        _ => None,
                    }
                })
                .collect()
        };
        let (sx, sz, sy) = m.local(start);
        candidates.iter().any(|c| match c {
            (_, Some(x), same) if x.forward => {
                // Another destination: none of the places reached is near it.
                if !same {
                    let r = TRY_TARGET.max(arrival as f64) + LATTICE;
                    if x.keys.iter().any(|k| (k.1 as f64 * LATTICE - dest.0).hypot(k.2 as f64 * LATTICE - dest.1) <= r) {
                        return false;
                    }
                }
                // A place the exhausted start reached, joined to this start both ways on its floor.
                // (The lattice place a move aimed at and ended within a hair of.)
                m.around(sx, sz, false, LATTICE).into_iter().any(|(tx, tz)| {
                    let Some(end) = m.walk(start, (tx, tz)) else { return false };
                    x.keys.contains(&Mover::key(tx, tz, end.y)) && m.walk(&end, (sx, sz)).is_some_and(|b| (b.y - sy).abs() <= LEVEL)
                })
            }
            (Some(old), _, _) => {
                let (ox, oz, oy) = m.local(old);
                if (ox - sx).hypot(oz - sz) > SAME_START || (oy - sy).abs() > LEVEL {
                    return false;
                }
                if (ox - sx).hypot(oz - sz) <= 0.01 {
                    return true;
                }
                m.walk(old, (sx, sz)).is_some_and(|e| (e.y - sy).abs() <= LEVEL) && m.walk(start, (ox, oz)).is_some_and(|e| (e.y - oy).abs() <= LEVEL)
            }
            _ => false,
        })
    }

    fn remember(&self, told: Told, dest: (f64, f64), arrival: f32, avoid: &[Avoid]) {
        let mut f = self.failures.lock().unwrap();
        // Failures past their time go first: they answer nothing and may hold many places.
        let (now, ttl) = (Instant::now(), remember_for());
        f.retain(|e| now.saturating_duration_since(e.at) < ttl);
        f.push_back(Failure { told, dest, arrival, avoid: avoid.to_vec(), at: now });
        while f.len() > REMEMBERED || f.len() > 1 && f.iter().map(Failure::places).sum::<usize>() > REMEMBERED_PLACES {
            f.pop_front();
        }
    }

    /// How many failures, places they tell of, and moves it holds (diagnostics, tests).
    pub(crate) fn size(&self) -> (usize, usize, usize) {
        let f = self.failures.lock().unwrap();
        (f.len(), f.iter().map(Failure::places).sum(), self.moves.len())
    }

    /// An estimate of the heap of (moves, failures, the graph and its bad moves).
    pub(crate) fn heap_bytes(&self) -> (usize, usize, usize) {
        use crate::nav::table_bytes;
        let moves = self.moves.shards.iter().map(|s| table_bytes(&s.lock().unwrap())).sum();
        let failures = {
            let f = self.failures.lock().unwrap();
            f.capacity() * std::mem::size_of::<Failure>()
                + f.iter()
                    .map(|e| {
                        e.avoid.capacity() * std::mem::size_of::<Avoid>()
                            + match &e.told {
                                Told::Start(_) => 0,
                                Told::Places(x) => x.keys.capacity() * (std::mem::size_of::<Key>() + 1),
                            }
                    })
                    .sum::<usize>()
        };
        let graph = self.graph.get().map_or(0, Coarse::heap_bytes) + self.bad_moves.lock().unwrap().capacity() * 9;
        (moves, failures, graph)
    }
}

// ───────────────────────────── planning ─────────────────────────────

/// With the clipper at hand the tile planner looks at this many tiles at most before the clipper's
/// own search (it knows no decks; the clipper decides anyway).
const TILES_BEFORE_CLIPPER: usize = 6000;
/// The direct line (the kept tile planner's).
const DIRECT: f64 = 1800.0;

/// The places to avoid, without one that holds the start.
fn avoid_from(start: (f32, f32), avoid: &[Avoid]) -> Vec<Avoid> {
    avoid.iter().filter(|a| (start.0 - a.x).hypot(start.1 - a.z) >= a.r).copied().collect()
}

fn finite(p: (f32, f32)) -> bool {
    p.0.is_finite() && p.1.is_finite()
}

/// The points to walk from `from` to `to`, ending within `arrival` of it: the end itself when the
/// straight line will do, none at all when there is no way, None where this window cannot tell (no
/// coverage, a dungeon). The tile planner may look at `max_nodes` tiles. `clipper`: the clipper has
/// the last word where it is installed; it knows ways the tiles do not, and refuses some they allow.
/// A place to avoid that holds the start is no hindrance.
pub(crate) fn plan(p: &Product, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid], max_nodes: usize, clipper: bool) -> Option<Vec<Pos>> {
    if (from.region | to.region) & 0x8000 != 0 {
        return None;
    }
    let (start, goal) = (p.local(from)?, p.local(to)?);
    if !finite(start) || !finite(goal) || !p.covered(start.0, start.1) {
        return None;
    }
    let arrival = if arrival.is_finite() && arrival > 0.0 { arrival } else { 0.0 };
    let distance = (goal.0 - start.0).hypot(goal.1 - start.1);
    // Already there: where the character stands will do.
    if arrival > 0.0 && distance <= arrival {
        return Some(vec![Pos { y: if from.y.is_finite() { from.y } else { 0.0 }, ..*from }]);
    }
    let avoid = avoid_from(start, avoid);
    let mover = if clipper && from.y.is_finite() && p.covered(goal.0, goal.1) { Mover::new(p) } else { None };
    let Some(m) = mover else {
        // The tile planner alone (its points carry the start's height: a non-finite one, none).
        let from = Pos { y: if from.y.is_finite() { from.y } else { p.terrain_y(&Pos { y: 0.0, ..*from }).unwrap_or(0.0) }, ..*from };
        return p.plan_local(&from, to, start, goal, arrival, &avoid, max_nodes);
    };
    let here = Pose::of(from);
    let target = (goal.0 as f64, goal.1 as f64);
    // The straight line.
    if distance as f64 <= DIRECT && Mover::line_free((start.0 as f64, start.1 as f64), target, &avoid) {
        if let Some(end) = m.walk(&here, target) {
            return Some(vec![Pos { y: end.y as f32, ..*to }]);
        }
    }
    let memory = &p.clip.as_ref().expect("a mover has a clipper").memory;
    if memory.failed(&m, &here, target, arrival, &avoid) {
        return Some(vec![]);
    }
    // The tile planner's way, where every stretch of it walks.
    if let Some(route) = p.plan_local(from, to, start, goal, arrival, &avoid, max_nodes.min(TILES_BEFORE_CLIPPER)) {
        if let Some(walked) = walked_heights(&m, &here, &route) {
            let end_ok = route.last().and_then(|l| l.dist(to)).is_some_and(|d| d <= AT_END as f32 || arrival > 0.0 && d <= arrival);
            if end_ok {
                return Some(walked);
            }
        }
    }
    Some(search_way(&m, memory, here, target, arrival, &avoid, max_nodes, Instant::now() + plan_budget()))
}

/// The route's points with the heights the clipper walks them at; None when a stretch does not walk.
fn walked_heights(m: &Mover, from: &Pose, route: &[Pos]) -> Option<Vec<Pos>> {
    let mut at = *from;
    let mut out = Vec::with_capacity(route.len());
    for p in route {
        let (x, z) = m.p.local(p)?;
        at = m.walk(&at, (x as f64, z as f64))?;
        out.push(Pos { y: at.y as f32, ..*p });
    }
    Some(out)
}

/// The clipper's search from `here` to the window-local `target`, its points joined; with no way,
/// the failure remembered (what it tells).
fn search_way(m: &Mover, memory: &Memory, here: Pose, target: (f64, f64), arrival: f32, avoid: &[Avoid], max_nodes: usize, deadline: Instant) -> Vec<Pos> {
    let goal = Target { at: target, near: AT_END.max(arrival as f64), floor: None, window: None };
    let begun = Instant::now();
    // The way's points joined into stretches (None when a step does not walk where the last ended).
    // A way handed out walks as `walks_through` judges it, from the character's own start.
    let finish = |path: &[Pose]| m.hand_out(here, path, &goal, avoid, deadline);
    // The window's graph, where it has been built: a way over it, or (none there) a short look on
    // the fine lattice for a passage too narrow for the graph.
    let graph = memory.graph(false).map(|g| g.route(m, here, &goal, avoid, deadline, &memory.bad_moves, 0));
    {
        // The moves found not to walk after all: bounded.
        let mut b = memory.bad_moves.lock().unwrap();
        if b.len() > BAD_MOVES {
            b.clear();
        }
    }
    // The graph's way (walked move by move from the character's own start): joined into
    // stretches, or where a stretch ends a hair off and the way cannot go on, its moves as they are.
    if let Some(Ok(Some(path))) = &graph {
        if let Some(out) = finish(path) {
            return out;
        }
    }
    if std::env::var_os("NIX_SEARCH_TRACE").is_some() {
        eprintln!("TRACE graph: {:?}", graph.as_ref().map(|g| g.as_ref().map(|w| w.as_ref().map(|w| w.len()))));
    }
    // While the window's graph is being built, a destination that has failed lately gets a short
    // look only (the graph answers it soon; a character asking again and again as it walks does not
    // search the whole time each time). Not none: from a few steps on there may be a way.
    let deadline = if memory.building_now() && memory.failed_lately(target, arrival, avoid) {
        let now = Instant::now();
        now + deadline.saturating_duration_since(now) / LATELY_SHARE
    } else {
        deadline
    };
    let found = match graph {
        Some(Ok(Some(_))) => m.find(here, &goal, avoid, deadline, max_nodes.max(1), None),
        Some(Ok(None)) => {
            let now = Instant::now();
            let short = now + deadline.saturating_duration_since(now) / NARROW_SHARE;
            m.search(here, &goal, avoid, &Limits { deadline: short, expansions: max_nodes.max(1), within: None, lattice: LATTICE })
        }
        _ => {
            let f = m.find(here, &goal, avoid, deadline, max_nodes.max(1), None);
            if begun.elapsed() >= WANTS_GRAPH * slow() {
                memory.graph(true);
            }
            f
        }
    };
    // Any empty answer asks for the window's graph, however quick it was.
    let told = match found {
        // (A way that is the start alone: where the character stands.) One that still cannot be
        // handed out is no answer, and nothing is remembered of it.
        Found::Way(path) => {
            if let Some(out) = finish(&path) {
                return out;
            }
            if std::env::var_os("NIX_SEARCH_TRACE").is_some() {
                eprintln!("TRACE found {} points, not handed out", path.len());
            }
            memory.graph(true);
            return vec![];
        }
        Found::Nothing(e) => Told::Places(Arc::new(e)),
        Found::Cut => Told::Start(here),
    };
    memory.remember(told, target, arrival, avoid);
    memory.graph(true);
    vec![]
}

impl Product {
    /// The points to walk as the clipper alone finds them, each with its height; none when it finds no
    /// way in the time it has. Places to avoid are window-local.
    pub fn way_by_clipper(&self, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid]) -> Vec<Pos> {
        let Some(m) = Mover::new(self) else { return vec![] };
        let (Some(start), Some(goal)) = (self.local(from), self.local(to)) else { return vec![] };
        if (from.region | to.region) & 0x8000 != 0 || !from.y.is_finite() || !finite(start) || !finite(goal) || !self.covered(goal.0, goal.1) {
            return vec![];
        }
        let arrival = if arrival.is_finite() && arrival > 0.0 { arrival } else { 0.0 };
        let avoid = avoid_from(start, avoid);
        let here = Pose::of(from);
        let target = (goal.0 as f64, goal.1 as f64);
        let memory = &self.clip.as_ref().expect("a mover has a clipper").memory;
        if memory.failed(&m, &here, target, arrival, &avoid) {
            return vec![];
        }
        search_way(&m, memory, here, target, arrival, &avoid, usize::MAX, Instant::now() + plan_budget())
    }

    /// Has this window's graph built (beside the searches, once one of them took long), waiting up
    /// to `wait` for it; false without a clipper or a window from `route_search::window`.
    pub fn graph_ready(&self, wait: Duration) -> bool {
        self.clip.as_ref().is_some_and(|c| c.memory.graph_ready(wait))
    }

    /// What the searches of this window remember now: (failures, places they tell of, moves).
    pub fn remembered(&self) -> (usize, usize, usize) {
        self.clip.as_ref().map_or((0, 0, 0), |c| c.memory.size())
    }

    /// One step of the route graph on this window's collision, on the floor the graph's heights mean at
    /// both ends (a bridge deck and the ravine under it are not one place).
    pub fn edge_walks(&self, from: &Pos, to: &Pos) -> StepCheck {
        let Some(m) = Mover::new(self) else { return StepCheck::NoData };
        if (from.region | to.region) & 0x8000 != 0 {
            return StepCheck::NoData;
        }
        let (Some(a), Some(b)) = (self.local(from), self.local(to)) else { return StepCheck::NoData };
        if !finite(a) || !finite(b) || !self.covered(a.0, a.1) || !self.covered(b.0, b.1) {
            return StepCheck::NoData;
        }
        // On the surface nearest the start node's height (a wrong or unknown one: the ground).
        let ground = |p: &Pos| self.terrain_y(&Pos { y: 0.0, ..*p });
        let y0 = if from.y.is_finite() { self.surface_y(from) } else { ground(from) };
        let Some(y0) = y0.filter(|y| y.is_finite()) else { return StepCheck::NoData };
        let start = Pose::of(&Pos { y: y0, ..*from });
        // The floor the far node's height picks, where there are several.
        let mut surfaces: Vec<f32> = self.floors_y(to);
        surfaces.extend(ground(to));
        surfaces.retain(|y| y.is_finite());
        surfaces.sort_by(|p, q| p.total_cmp(q));
        surfaces.dedup_by(|p, q| (*p - *q).abs() <= LEVEL as f32);
        // The node's height picks the floor nearest it only where that one is clearly the nearest
        // (the next at least twice as far, and a tolerance more): a height between two floors is
        // doubtful, and doubt favours the step (a refusal lasts for the process).
        let floor = if surfaces.len() > 1 && to.y.is_finite() {
            let mut by: Vec<f64> = surfaces.iter().map(|h| (*h as f64 - to.y as f64).abs()).collect();
            by.sort_by(|p, q| p.total_cmp(q));
            let clear = by[1] >= 2.0 * by[0] + FLOOR_TOLERANCE;
            surfaces.iter().min_by(|p, q| (*p - to.y).abs().total_cmp(&(*q - to.y).abs())).filter(|_| clear).map(|h| (*h as f64, FLOOR_TOLERANCE))
        } else {
            None
        };
        let (a, b) = ((a.0 as f64, a.1 as f64), (b.0 as f64, b.1 as f64));
        let length = (b.0 - a.0).hypot(b.1 - a.1);
        // The picked floor is an object's (not the ground's) where it is not the terrain there.
        let ground_at_far = ground(to).map(|g| g as f64);
        let object = floor.is_some_and(|(h, _)| ground_at_far.is_none_or(|g| (h - g).abs() > LEVEL));
        let target = Target { at: b, near: edge_near(length), floor, window: object.then_some(self) };
        let deadline = Instant::now() + step_budget();
        if let Some(end) = m.walk_until(&start, b) {
            let (x, z, y) = m.local(&end);
            if target.reached(x, z, y) {
                return StepCheck::Walks;
            }
        }
        match m.find(start, &target, &[], deadline, usize::MAX, Some((a, b, (length * NEIGHBOURHOOD).max(60.0)))) {
            Found::Way(_) => StepCheck::Walks,
            Found::Nothing(_) => StepCheck::Blocked,
            Found::Cut => StepCheck::CutOff,
        }
    }
}

/// A graph step arrives near its far node (which may stand on an edge): as near as the walker
/// passes a waypoint (doubt favours the step: a refusal lasts for the process), and on a short step
/// at most 0.6 of its length (well under the distance between the nodes).
pub(crate) fn edge_near(length: f64) -> f64 {
    (crate::walk_nav::WAYPOINT_PASSED as f64).min(0.6 * length).max(5.0)
}
/// A graph step may be walked round within this many times its length of it ("a few times").
const NEIGHBOURHOOD: f64 = 2.0;
/// ...on the floor the node's height picks, to within this (more than a stair tread, far less
/// than a storey: writer's choice within 15 to 40).
const FLOOR_TOLERANCE: f64 = 25.0;

/// What came of looking at a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepCheck {
    Walks,
    Blocked,
    /// This window cannot tell.
    NoData,
    /// The time ran out.
    CutOff,
}

#[cfg(test)]
mod window_cache {
    use super::*;

    fn add(w: &mut Windows, p: &Arc<Product>, now: Instant) {
        w.live.insert(p.region, Arc::downgrade(p));
        w.keep(p, now);
    }

    #[test]
    fn past_the_cap_the_longest_unused_go_and_a_held_one_stays() {
        let t0 = Instant::now();
        let mut w = Windows::default();
        let held = Arc::new(Product::empty(1));
        add(&mut w, &held, t0);
        for r in 2..100u16 {
            add(&mut w, &Arc::new(Product::empty(r)), t0 + Duration::from_millis(r as u64));
        }
        let later = t0 + Duration::from_secs(1);
        assert!(Arc::ptr_eq(&w.find(1, later).expect("held"), &held), "the same window, not a copy");
        assert_eq!(w.kept.len(), KEPT_WINDOWS);
        assert!(w.find(99, later).is_some(), "a recent one nobody holds stays");
        assert!(w.find(2, later).is_none(), "the longest unused went");
    }

    #[test]
    fn an_unheld_window_stays_its_time_after_its_last_use() {
        let t0 = Instant::now();
        let mut w = Windows::default();
        let held = Arc::new(Product::empty(1));
        add(&mut w, &held, t0);
        add(&mut w, &Arc::new(Product::empty(2)), t0);
        let soon = t0 + KEEP_FOR - Duration::from_secs(1);
        w.expire(soon);
        assert!(w.live.contains_key(&2), "unheld, still within its time");
        // Long after: the held one counts as used all along; the other went.
        let later = t0 + KEEP_FOR * 3;
        w.expire(later);
        assert!(w.find(2, later).is_none());
        assert!(w.find(1, later).is_some());
        // Let go: it stays KEEP_FOR from then, not from its first use.
        drop(held);
        let within = later + KEEP_FOR - Duration::from_secs(1);
        w.expire(within);
        assert!(w.find(1, within).is_some(), "kept after the last holder let go");
        let after = within + KEEP_FOR + Duration::from_secs(1);
        w.expire(after);
        assert!(w.find(1, after).is_none(), "gone once unused for KEEP_FOR");
        assert!(w.live.is_empty() && w.kept.is_empty());
    }
}
