//! The long-range route graph. Its check against the game's collision is route_check.rs.
//!
//! The graph only selects the corridor. Every step is still walked by the local navigation
//! (nav.rs flat grid + clip.rs clipper) over the 3x3-region collision window, which stays the
//! authority for doors, objects and the final approach. Where it has no way, the walker follows
//! the plan's node path (`Plan::path`) straight, as sBot does. No route is a normal result: the
//! walker (walk.rs) then falls back to its legs.
//!
//! Data: converted third-party navigation data in the NVL1 format, one file per area, fetched on
//! demand (NAVDATA_BASE, or NIX_NAVDATA_URL), kept on disk under out/navdata-cache (best effort, like
//! assets.rs) and shared by every character of the process once decoded.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};

use crate::{assets::Assets, route_check, wire::Pos};

const SECTOR: f64 = 1920.0;
const DUNGEON: u16 = 0x8000;
/// Internal units outside an area's bounds that still snap.
pub const ROUTE_PAD: f64 = 800.0;
/// Farthest start/end snap to a graph node.
pub const ROUTE_SNAP: f64 = 900.0;
/// How far a snapped node's graph height may stand off the pose's height, beyond its distance.
const SNAP_LEVEL: f64 = 40.0;
/// Thinned waypoint spacing.
const ROUTE_SPACING: f64 = 150.0;
/// Never skip a longer gap, so the local search stays cheap.
const ROUTE_SEGMENT: f64 = 450.0;
const ROUTE_VISITED: usize = 150_000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(12);


/// Where the route graph files are downloaded from unless NIX_NAVDATA_URL names another place.
pub const NAVDATA_BASE: &str = "https://raw.githubusercontent.com/nixxane/opensro-bot-lean/main/navdata-lean/";

/// Where the area files are fetched from (a URL ending in "/").
pub fn navdata_url() -> Option<String> {
    std::env::var("NIX_NAVDATA_URL").ok().filter(|u| !u.is_empty()).or_else(|| Some(NAVDATA_BASE.into()))
}

/// An area's bounds (absolute internal units) and file.
#[derive(Debug)]
pub struct AreaMeta {
    pub name: &'static str,
    pub file: &'static str,
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub nodes: u32,
    pub dungeon: bool,
    pub rev: &'static str,
}

/// One decoded area: node positions in absolute internal units, heights, and the
/// symmetric adjacency as offsets into `neighbours`.
#[derive(Debug)]
pub struct Graph {
    pub name: String,
    pub count: usize,
    pub x: Vec<i32>,
    pub z: Vec<i32>,
    pub y: Vec<i16>,
    pub offsets: Vec<u32>,
    pub neighbours: Vec<u16>,
    pub dungeon: bool,
}

/// A planned corridor: thinned waypoints, their length, and the snap distance.
#[derive(Debug, Clone)]
pub struct Plan {
    pub area: &'static str,
    pub points: Vec<Pos>,
    pub length: f32,
    pub nodes: usize,
    pub snap: f32,
    /// sBot's own node path the waypoints were thinned from,
    /// walked straight node to node where the collision map disagrees with the game.
    pub path: Vec<Pos>,
    /// For each waypoint, its index in `path`.
    pub marks: Vec<usize>,
}

/// Edges the game's collision does not walk (or does), both directions for bans: (from, to).
pub type Edges = HashSet<(u16, u16)>;

/// Reads the NVL1 format.
pub fn decode(b: &[u8], name: &str) -> Result<Graph> {
    if b.len() < 24 {
        bail!("Route data is too short.");
    }
    if &b[0..4] != b"NVL1" || b[4] != 1 {
        bail!("Unsupported route data.");
    }
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let i32_at = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let i16_at = |o: usize| i16::from_le_bytes(b[o..o + 2].try_into().unwrap());
    let flags = b[5];
    let (origin_x, origin_z) = (i32_at(8), i32_at(12));
    let (count, arcs) = (u32_at(16) as usize, u32_at(20) as usize);
    let nodes_at = 24;
    let offsets_at = nodes_at + count * 6;
    let arcs_at = offsets_at + (count + 1) * 4;
    if count < 1 || arcs_at + arcs * 2 != b.len() {
        bail!("Route data size mismatch.");
    }
    let (mut x, mut z, mut y) = (Vec::with_capacity(count), Vec::with_capacity(count), Vec::with_capacity(count));
    for i in 0..count {
        x.push(origin_x + i16_at(nodes_at + i * 6) as i32 * 10);
        z.push(origin_z + i16_at(nodes_at + i * 6 + 2) as i32 * 10);
        y.push(i16_at(nodes_at + i * 6 + 4));
    }
    let offsets: Vec<u32> = (0..=count).map(|i| u32_at(offsets_at + i * 4)).collect();
    if offsets[0] != 0 || offsets[count] as usize != arcs {
        bail!("Route data offsets are invalid.");
    }
    if offsets.windows(2).any(|w| w[0] > w[1]) {
        bail!("Route data offsets are invalid.");
    }
    let mut neighbours = Vec::with_capacity(arcs);
    for i in 0..arcs {
        let v = u16::from_le_bytes(b[arcs_at + i * 2..arcs_at + i * 2 + 2].try_into().unwrap());
        if v as usize >= count {
            bail!("Route data neighbour out of range.");
        }
        neighbours.push(v);
    }
    Ok(Graph { name: name.into(), count, x, z, y, offsets, neighbours, dungeon: flags & 1 != 0 })
}

/// A pose in absolute internal units.
pub fn absolute(p: &Pos) -> (f64, f64) {
    ((p.region & 255) as f64 * SECTOR + p.x as f64, (p.region >> 8) as f64 * SECTOR + p.z as f64)
}

/// An absolute point as a region pose (None off the map).
pub fn pose(x: f64, z: f64, y: f32) -> Option<Pos> {
    let (rx, rz) = ((x / SECTOR).floor(), (z / SECTOR).floor());
    if !(0.0..=255.0).contains(&rx) || !(0.0..=127.0).contains(&rz) {
        return None;
    }
    Some(Pos { region: ((rz as u16) << 8) | rx as u16, x: (x - rx * SECTOR) as f32, y, z: (z - rz * SECTOR) as f32 })
}

fn covers(a: &AreaMeta, p: (f64, f64)) -> bool {
    p.0 >= a.min_x as f64 - ROUTE_PAD && p.0 <= a.max_x as f64 + ROUTE_PAD && p.1 >= a.min_z as f64 - ROUTE_PAD && p.1 <= a.max_z as f64 + ROUTE_PAD
}

/// The area a point stands in (inside its bounds first, then the larger one).
pub fn area_for(p: &Pos) -> Option<&'static AreaMeta> {
    let at = absolute(p);
    let (mut best, mut inside): (Option<&'static AreaMeta>, bool) = (None, false);
    for a in AREAS {
        if a.dungeon || a.nodes == 0 || !covers(a, at) {
            continue;
        }
        let within = at.0 >= a.min_x as f64 && at.0 <= a.max_x as f64 && at.1 >= a.min_z as f64 && at.1 <= a.max_z as f64;
        if best.is_none() || within && !inside || within == inside && a.nodes > best.unwrap().nodes {
            best = Some(a);
            inside = within;
        }
    }
    best
}

/// Every area whose bounds cover both ends, the larger first.
pub fn common_areas(from: &Pos, to: &Pos) -> Vec<&'static AreaMeta> {
    let (a, b) = (absolute(from), absolute(to));
    let mut areas: Vec<&'static AreaMeta> = AREAS.iter().filter(|m| !m.dungeon && m.nodes != 0 && covers(m, a) && covers(m, b)).collect();
    areas.sort_by(|x, y| y.nodes.cmp(&x.nodes));
    areas
}

/// The graph ties both ends to a node (the corridor's own snap).
pub fn reaches(graph: &Graph, from: &Pos, to: &Pos) -> bool {
    let (a, b) = (absolute(from), absolute(to));
    graph.snap(a.0, a.1, from.y, ROUTE_SNAP).is_some() && graph.snap(b.0, b.1, to.y, ROUTE_SNAP).is_some()
}

/// Some area covers both ends and, as far as the graphs in memory tell, ties both to its nodes:
/// false only where every area that covers both is in memory and none reaches both ends (an area
/// not loaded yet counts as reaching, as before it is read). South-west of Jangan the bounds of
/// nav01 cover the level 19-24 spots across the river, but its nodes stop at the river: the game's
/// own navigation has no walk across there (its ferries cross), so such a pair is no walk.
pub fn joins(from: &Pos, to: &Pos) -> bool {
    common_areas(from, to).iter().any(|m| loaded(m.name).is_none_or(|g| reaches(&g, from, to)))
}

/// One area that covers both ends: of those in memory, the first whose graph reaches both ends;
/// else the larger. Bounds overlap without the nodes doing so: west of Jangan nav02's bounds
/// (the larger) cover the level 11-19 spots of nav01, but nav02's nodes there start some 2000
/// units south of nav01's last ones, so a corridor in nav02 found no node near either end and
/// every walk there fell back to legs.
pub fn common_area(from: &Pos, to: &Pos) -> Option<&'static AreaMeta> {
    let areas = common_areas(from, to);
    areas.iter().copied().find(|m| loaded(m.name).is_some_and(|g| reaches(&g, from, to))).or_else(|| areas.first().copied())
}

/// `common_area`, its graphs loaded (memory, disk cache, the network) one by one until one
/// reaches both ends; none does: the larger. Err when there is none, or the first will not load.
pub async fn load_common(from: &Pos, to: &Pos) -> std::result::Result<(&'static AreaMeta, Arc<Graph>), String> {
    let areas = common_areas(from, to);
    let Some(&first) = areas.first() else { return Err("No route data covers both the character and the hunting spot.".into()) };
    let mut larger = None;
    for &m in &areas {
        match load(m).await {
            Ok(g) if reaches(&g, from, to) => return Ok((m, g)),
            Ok(g) if larger.is_none() => larger = Some(Ok((m, g))),
            Err(e) if larger.is_none() => larger = Some(Err(format!("{e:#}"))),
            _ => {}
        }
    }
    larger.unwrap_or_else(|| Err(format!("Route data for {} is unavailable.", first.name)))
}

impl Graph {
    fn hyp(&self, a: usize, b: usize) -> f64 {
        ((self.x[a] - self.x[b]) as f64).hypot((self.z[a] - self.z[b]) as f64)
    }

    /// The closest node within `radius`, and its distance.
    pub fn nearest(&self, x: f64, z: f64, radius: f64) -> Option<(usize, f64)> {
        let (mut best, mut score) = (None, radius * radius);
        for i in 0..self.count {
            let (dx, dz) = (self.x[i] as f64 - x, self.z[i] as f64 - z);
            let d = dx * dx + dz * dz;
            if d < score {
                score = d;
                best = Some(i);
            }
        }
        best.map(|n| (n, score.sqrt()))
    }

    /// The closest node within `radius` on the level of height `y`: one whose graph height is
    /// within SNAP_LEVEL plus its distance of `y` (a slope can climb that much), else `nearest`.
    /// sBot's graph is flat: under a bridge (the Dead Ravine, 0x5f93) the nearest node can stand
    /// on the deck 1000 over a character on the ravine floor, and a corridor from it never starts
    /// where the character is.
    pub fn snap(&self, x: f64, z: f64, y: f32, radius: f64) -> Option<(usize, f64)> {
        let (mut best, mut score) = (None, radius);
        for i in 0..self.count {
            let d = (self.x[i] as f64 - x).hypot(self.z[i] as f64 - z);
            // A height of exactly 0: none known (a spot picked on the deck's map), any level.
            if d < score && (y == 0.0 || ((self.y[i] as f64) - y as f64).abs() <= SNAP_LEVEL + d) {
                score = d;
                best = Some(i);
            }
        }
        best.map(|n| (n, score)).or_else(|| self.nearest(x, z, radius))
    }

    /// The cost is the distance plus 0.25 x min(|height step|, 200); the heuristic is the
    /// straight distance; at most 150000 nodes are closed. Banned edges are left out.
    pub fn astar(&self, start: usize, goal: usize, banned: Option<&Edges>) -> Option<Vec<usize>> {
        let n = self.count;
        let mut score = vec![f64::INFINITY; n];
        let mut came = vec![-1i32; n];
        let mut closed = vec![false; n];
        let mut heap: Vec<(usize, f64)> = vec![];
        let h = |i: usize| self.hyp(i, goal);
        let push = |heap: &mut Vec<(usize, f64)>, node: usize, f: f64| {
            heap.push((node, f));
            let mut i = heap.len() - 1;
            while i > 0 {
                let parent = (i - 1) >> 1;
                if heap[parent].1 <= heap[i].1 {
                    break;
                }
                heap.swap(parent, i);
                i = parent;
            }
        };
        let pop = |heap: &mut Vec<(usize, f64)>| -> usize {
            let top = heap[0].0;
            let last = heap.pop().unwrap();
            if !heap.is_empty() {
                heap[0] = last;
                let mut i = 0;
                loop {
                    let (left, right) = (i * 2 + 1, i * 2 + 2);
                    let mut next = i;
                    if left < heap.len() && heap[left].1 < heap[next].1 {
                        next = left;
                    }
                    if right < heap.len() && heap[right].1 < heap[next].1 {
                        next = right;
                    }
                    if next == i {
                        break;
                    }
                    heap.swap(i, next);
                    i = next;
                }
            }
            top
        };
        score[start] = 0.0;
        push(&mut heap, start, h(start));
        let mut visited = 0;
        while !heap.is_empty() && visited < ROUTE_VISITED {
            let node = pop(&mut heap);
            if closed[node] {
                continue;
            }
            closed[node] = true;
            visited += 1;
            if node == goal {
                let mut path = vec![];
                let mut at = goal as i32;
                while at >= 0 {
                    path.push(at as usize);
                    at = came[at as usize];
                }
                path.reverse();
                return Some(path);
            }
            for k in self.offsets[node] as usize..self.offsets[node + 1] as usize {
                let next = self.neighbours[k] as usize;
                if closed[next] || banned.is_some_and(|b| b.contains(&(node as u16, next as u16))) {
                    continue;
                }
                let step = self.hyp(next, node) + ((self.y[next] as f64 - self.y[node] as f64).abs().min(200.0)) * 0.25;
                let value = score[node] + step;
                if value < score[next] {
                    score[next] = value;
                    came[next] = node as i32;
                    push(&mut heap, next, value + h(next));
                }
            }
        }
        None
    }

    /// Keep a node where the gap since the last kept one is at least 150 and either
    /// 450 or more, or the path turns by more than 0.35 rad there; always the first and last.
    pub fn thin(&self, path: &[usize], y: f32) -> (Vec<Pos>, f32) {
        let points: Vec<Pos> = self.thin_marks(path).into_iter().filter_map(|k| self.node_pose(path[k], y)).collect();
        let length = points.windows(2).map(|w| w[0].dist(&w[1]).unwrap_or(0.0)).sum();
        (points, length)
    }

    /// The positions in `path` that `thin` keeps.
    pub fn thin_marks(&self, path: &[usize]) -> Vec<usize> {
        let mut marks = vec![];
        if !path.is_empty() {
            marks.push(0);
        }
        let mut last = 0;
        for i in 1..path.len().saturating_sub(1) {
            let (a, b, c) = (path[last], path[i], path[i + 1]);
            let straight = self.hyp(c, a);
            let turn = (((self.z[c] - self.z[b]) as f64).atan2((self.x[c] - self.x[b]) as f64) - ((self.z[b] - self.z[a]) as f64).atan2((self.x[b] - self.x[a]) as f64)).abs();
            if straight >= ROUTE_SPACING && (straight >= ROUTE_SEGMENT || turn > 0.35) {
                marks.push(i);
                last = i;
            }
        }
        if path.len() > 1 {
            marks.push(path.len() - 1);
        }
        marks
    }

    /// Node `i` as a region pose at height `y` (None off the map).
    pub fn node_pose(&self, i: usize, y: f32) -> Option<Pos> {
        pose(self.x[i] as f64, self.z[i] as f64, y)
    }
}

// ───────────────────────────── process-wide state ─────────────────────────────

struct Router {
    cache: Mutex<HashMap<&'static str, Arc<Graph>>>,
    loading: Mutex<HashMap<&'static str, Arc<tokio::sync::Mutex<()>>>>,
    assets: Mutex<Option<Arc<Assets>>>,
    /// Sessions opening the assets right now (`opening_maps`).
    opening: AtomicUsize,
    http: OnceLock<reqwest::Client>,
}

fn router() -> &'static Router {
    static R: OnceLock<Router> = OnceLock::new();
    R.get_or_init(|| Router {
        cache: Mutex::new(HashMap::new()),
        loading: Mutex::new(HashMap::new()),
        assets: Mutex::new(None),
        opening: AtomicUsize::new(0),
        http: OnceLock::new(),
    })
}

/// The game's asset reader, for checking corridors against its collision. The session sets it when it opens its assets.
pub fn set_assets(assets: Arc<Assets>) {
    *router().assets.lock().unwrap() = Some(assets);
}

pub fn check_available() -> bool {
    router().assets.lock().unwrap().is_some()
}

/// Held while a session opens the game's assets: a corridor planned meanwhile waits for them
/// (route_check) instead of going unchecked, as right after a fresh start.
pub struct OpeningMaps(());

pub fn opening_maps() -> OpeningMaps {
    router().opening.fetch_add(1, Ordering::SeqCst);
    OpeningMaps(())
}

impl Drop for OpeningMaps {
    fn drop(&mut self) {
        router().opening.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The assets are not there yet, and a session is opening them.
pub fn maps_on_the_way() -> bool {
    !check_available() && router().opening.load(Ordering::SeqCst) > 0
}

pub(crate) fn assets() -> Option<Arc<Assets>> {
    router().assets.lock().unwrap().clone()
}

/// NIX_NAVDATA=0 turns the route graph off (the walker then always walks in legs).
pub fn enabled() -> bool {
    std::env::var("NIX_NAVDATA").map_or(true, |v| v != "0")
}

pub fn meta(name: &str) -> Option<&'static AreaMeta> {
    AREAS.iter().find(|a| a.name == name)
}

/// A decoded area already in memory.
pub fn loaded(name: &str) -> Option<Arc<Graph>> {
    router().cache.lock().unwrap().get(name).cloned()
}

fn cache_dir() -> PathBuf {
    crate::paths::out_dir().join("navdata-cache")
}

fn cache_file(m: &AreaMeta) -> PathBuf {
    cache_dir().join(format!("{}-{}.bin", m.name, m.rev))
}

/// Memory, else the disk cache, else NIX_NAVDATA_URL (kept on disk, best effort). A file that
/// does not decode is dropped from the disk cache.
pub async fn load(m: &'static AreaMeta) -> Result<Arc<Graph>> {
    if let Some(g) = loaded(m.name) {
        return Ok(g);
    }
    let lock = router().loading.lock().unwrap().entry(m.name).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone();
    let _held = lock.lock().await;
    if let Some(g) = loaded(m.name) {
        return Ok(g);
    }
    let file = cache_file(m);
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        Err(_) => {
            let b = fetch(m).await.context("Route data unavailable.")?;
            let _ = std::fs::create_dir_all(cache_dir());
            let _ = std::fs::write(&file, &b);
            b
        }
    };
    let graph = match decode(&bytes, m.name) {
        Ok(g) => Arc::new(g),
        Err(e) => {
            let _ = std::fs::remove_file(&file);
            return Err(e);
        }
    };
    router().cache.lock().unwrap().insert(m.name, graph.clone());
    Ok(graph)
}

async fn fetch(m: &AreaMeta) -> Result<Vec<u8>> {
    let http = router().http.get_or_init(|| reqwest::Client::builder().timeout(FETCH_TIMEOUT).build().unwrap_or_default());
    let base = navdata_url().ok_or_else(|| anyhow!("NIX_NAVDATA_URL is not set"))?;
    let url = format!("{base}{}?v={}", m.file, m.rev);
    let r = http.get(&url).send().await?.error_for_status()?;
    Ok(r.bytes().await?.to_vec())
}

/// A corridor from the areas in memory: Err(message) means "walk in legs" (the message may be
/// empty).
pub fn plan(from: &Pos, to: &Pos) -> std::result::Result<Plan, String> {
    plan_with(from, to, true)
}

/// `plan`, with the corridor check's bans or without them (sBot's graph as it is).
pub(crate) fn plan_with(from: &Pos, to: &Pos, use_bans: bool) -> std::result::Result<Plan, String> {
    if (from.region | to.region) & DUNGEON != 0 {
        return Err(String::new());
    }
    let a = common_area(from, to).ok_or("No route data covers both the character and the hunting spot.")?;
    let graph = loaded(a.name).ok_or_else(String::new)?;
    let banned = route_check::left_out(a.name);
    plan_graph(&graph, a.name, from, to, use_bans.then_some(&banned))
}

/// A corridor on one graph (any graph: tests build their own): snap both ends, search, thin, and
/// keep the node path with each waypoint's place on it.
pub fn plan_graph(graph: &Graph, area: &'static str, from: &Pos, to: &Pos, banned: Option<&Edges>) -> std::result::Result<Plan, String> {
    let (here, there) = (absolute(from), absolute(to));
    let (Some(start), Some(end)) = (graph.snap(here.0, here.1, from.y, ROUTE_SNAP), graph.snap(there.0, there.1, to.y, ROUTE_SNAP)) else {
        return Err("No route node near the character or the hunting spot.".into());
    };
    if start.0 == end.0 {
        return Err(String::new());
    }
    let nodes = graph.astar(start.0, end.0, banned).ok_or("No walkable path in the route data.")?;
    // Poses of the nodes (those off the map are left out) and where each node landed.
    let mut path = Vec::with_capacity(nodes.len());
    let mut at = Vec::with_capacity(nodes.len());
    for &n in &nodes {
        at.push(path.len());
        if let Some(p) = graph.node_pose(n, from.y) {
            path.push(p);
        }
    }
    let mut points = vec![];
    let mut marks = vec![];
    for k in graph.thin_marks(&nodes) {
        if let Some(p) = graph.node_pose(nodes[k], from.y) {
            points.push(p);
            marks.push(at[k]);
        }
    }
    if points.is_empty() {
        return Err(String::new());
    }
    let length = points.windows(2).map(|w| w[0].dist(&w[1]).unwrap_or(0.0)).sum();
    Ok(Plan { area, points, length, nodes: nodes.len(), snap: start.1.max(end.1) as f32, path, marks })
}

/// Progress of a background corridor job, read by the walker each tick.
#[derive(Default)]
pub struct JobState {
    pub result: Option<std::result::Result<Plan, String>>,
    /// What the check is doing.
    pub message: String,
    /// Log lines for the bot's events.
    pub notes: Vec<String>,
}

pub type Job = Arc<Mutex<JobState>>;


/// Start the check (route_check.rs) on the current tokio runtime; None without one (the walker then uses legs).
pub fn request(from: Pos, to: Pos) -> Option<Job> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let job: Job = Arc::new(Mutex::new(JobState::default()));
    let j = job.clone();
    handle.spawn(async move {
        let r = route_check::corridor(from, to, Some(j.clone())).await;
        j.lock().unwrap().result = Some(r);
    });
    Some(job)
}

/// sBot's corridor as it is, without the collision check (the area is loaded first): for a short
/// walk whose legs found no way through the collision map. None without a tokio runtime.
pub fn request_unchecked(from: Pos, to: Pos) -> Option<Job> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let job: Job = Arc::new(Mutex::new(JobState::default()));
    let j = job.clone();
    handle.spawn(async move {
        let r = match load_common(&from, &to).await {
            Err(e) => Err(e),
            Ok((m, g)) => plan_graph(&g, m.name, &from, &to, None),
        };
        j.lock().unwrap().result = Some(r);
    });
    Some(job)
}

pub(crate) fn note(job: Option<&Job>, text: String) {
    match job {
        Some(j) => j.lock().unwrap().notes.push(text),
        None => eprintln!("{text}"),
    }
}

/// Run the check to completion here (examples and tests).
pub async fn checked_now(from: Pos, to: Pos) -> (std::result::Result<Plan, String>, Vec<String>) {
    let job: Job = Arc::new(Mutex::new(JobState::default()));
    let r = route_check::corridor(from, to, Some(job.clone())).await;
    let notes = std::mem::take(&mut job.lock().unwrap().notes);
    (r, notes)
}

/// Load an area by name (examples and tests).
pub async fn load_named(name: &str) -> Result<Arc<Graph>> {
    load(meta(name).ok_or_else(|| anyhow!("Unknown route area."))?).await
}

/// The areas there is route data for.
pub static AREAS: &[AreaMeta] = &[
    AreaMeta { name: "nav01", file: "nav01.bin", min_x: 299220, max_x: 334820, min_z: 172440, max_z: 197690, nodes: 14148, dungeon: false, rev: "3d2e27e249" },
    AreaMeta { name: "nav02", file: "nav02.bin", min_x: 274580, max_x: 311140, min_z: 171000, max_z: 205140, nodes: 15273, dungeon: false, rev: "fb563acde7" },
    AreaMeta { name: "nav03", file: "nav03.bin", min_x: 232360, max_x: 270700, min_z: 162580, max_z: 203500, nodes: 18467, dungeon: false, rev: "9b13f42eb5" },
    AreaMeta { name: "nav04", file: "nav04.bin", min_x: 170520, max_x: 232120, min_z: 184720, max_z: 209260, nodes: 16160, dungeon: false, rev: "f20b0bc36e" },
    AreaMeta { name: "nav05", file: "nav05.bin", min_x: 131500, max_x: 157260, min_z: 182700, max_z: 211190, nodes: 18537, dungeon: false, rev: "e1455a841a" },
    AreaMeta { name: "nav06", file: "nav06.bin", min_x: 200520, max_x: 228040, min_z: 162600, max_z: 189640, nodes: 18464, dungeon: false, rev: "46fe3e37ce" },
    AreaMeta { name: "nav07", file: "nav07.bin", min_x: 91010, max_x: 108600, min_z: 163960, max_z: 182390, nodes: 6338, dungeon: false, rev: "b1957dc25c" },
    AreaMeta { name: "nav08", file: "nav08.bin", min_x: 122940, max_x: 147780, min_z: 155580, max_z: 170820, nodes: 15673, dungeon: false, rev: "2f45f3b6a0" },
    AreaMeta { name: "nav09", file: "nav09.bin", min_x: 109160, max_x: 145270, min_z: 139880, max_z: 148040, nodes: 8527, dungeon: false, rev: "a2a8c7e345" },
    AreaMeta { name: "nav10", file: "nav10.bin", min_x: 367750, max_x: 377510, min_z: 218750, max_z: 226350, nodes: 876, dungeon: false, rev: "6d8b66ff6f" },
    AreaMeta { name: "nav11", file: "nav11.bin", min_x: 367750, max_x: 377510, min_z: 232190, max_z: 239790, nodes: 876, dungeon: false, rev: "6b01c8f5c4" },
    AreaMeta { name: "nav12", file: "nav12.bin", min_x: 342790, max_x: 352550, min_z: 232190, max_z: 239790, nodes: 876, dungeon: false, rev: "1283904724" },
    AreaMeta { name: "nav13", file: "nav13.bin", min_x: 386830, max_x: 403980, min_z: 163930, max_z: 191050, nodes: 15332, dungeon: false, rev: "ad1fe5e8f6" },
    AreaMeta { name: "nav14", file: "nav14.bin", min_x: 451530, max_x: 456530, min_z: 236530, max_z: 241710, nodes: 1105, dungeon: false, rev: "dd005df03c" },
    AreaMeta { name: "nav15", file: "nav15.bin", min_x: 434190, max_x: 444830, min_z: 234890, max_z: 243150, nodes: 1682, dungeon: false, rev: "c4e12983eb" },
    AreaMeta { name: "nav16", file: "nav16.bin", min_x: 429020, max_x: 446450, min_z: 207170, max_z: 221970, nodes: 3526, dungeon: false, rev: "d5270f1a64" },
    AreaMeta { name: "nav17", file: "nav17.bin", min_x: 461780, max_x: 479050, min_z: 203940, max_z: 221090, nodes: 2275, dungeon: false, rev: "6f32fc4549" },
    AreaMeta { name: "nav20", file: "nav20.bin", min_x: 155530, max_x: 184310, min_z: 143170, max_z: 174710, nodes: 16054, dungeon: true, rev: "16b253ed59" },
    AreaMeta { name: "nav22", file: "nav22.bin", min_x: 151690, max_x: 159350, min_z: 140500, max_z: 157250, nodes: 4525, dungeon: false, rev: "dc7baa613d" },
    AreaMeta { name: "nav30", file: "nav30.bin", min_x: 130570, max_x: 143970, min_z: 126730, max_z: 138210, nodes: 7789, dungeon: false, rev: "f4453bf987" },
    AreaMeta { name: "nav31", file: "nav31.bin", min_x: 147830, max_x: 155510, min_z: 128650, max_z: 136310, nodes: 2723, dungeon: false, rev: "20df37fe40" },
    AreaMeta { name: "nav32", file: "nav32.bin", min_x: 131090, max_x: 140830, min_z: 110090, max_z: 124410, nodes: 4313, dungeon: false, rev: "086acfbeab" },
    AreaMeta { name: "nav33", file: "nav33.bin", min_x: 172880, max_x: 184240, min_z: 113360, max_z: 124720, nodes: 6211, dungeon: false, rev: "5dbb5b0364" },
    AreaMeta { name: "nav34", file: "nav34.bin", min_x: 413430, max_x: 415310, min_z: 233470, max_z: 235330, nodes: 102, dungeon: false, rev: "a1030fe877" },
    AreaMeta { name: "nav35", file: "nav35.bin", min_x: 408650, max_x: 409610, min_z: 233770, max_z: 235250, nodes: 47, dungeon: false, rev: "5f966f385f" },
    AreaMeta { name: "nav36", file: "nav36.bin", min_x: 418990, max_x: 420290, min_z: 233740, max_z: 234290, nodes: 22, dungeon: false, rev: "0f2c34627c" },
    AreaMeta { name: "nav37", file: "nav37.bin", min_x: 411250, max_x: 412100, min_z: 222770, max_z: 223850, nodes: 49, dungeon: false, rev: "a839e6fd29" },
    AreaMeta { name: "nav38", file: "nav38.bin", min_x: 408950, max_x: 409910, min_z: 220710, max_z: 221940, nodes: 67, dungeon: false, rev: "91f46b3e18" },
    AreaMeta { name: "nav39", file: "nav39.bin", min_x: 412770, max_x: 414470, min_z: 220150, max_z: 221850, nodes: 110, dungeon: false, rev: "64bca71a2b" },
    AreaMeta { name: "nav40", file: "nav40.bin", min_x: 463690, max_x: 465670, min_z: 239100, max_z: 240930, nodes: 215, dungeon: false, rev: "cd9abe36dd" },
    AreaMeta { name: "nav43", file: "nav43.bin", min_x: 359050, max_x: 364790, min_z: 180490, max_z: 184310, nodes: 835, dungeon: false, rev: "0d7d56fdd2" },
    AreaMeta { name: "nav44", file: "nav44.bin", min_x: 414550, max_x: 418730, min_z: 207370, max_z: 211190, nodes: 870, dungeon: false, rev: "e77185f116" },
    AreaMeta { name: "nav45", file: "nav45.bin", min_x: 405970, max_x: 406870, min_z: 201910, max_z: 203230, nodes: 60, dungeon: false, rev: "289473ba5c" },
    AreaMeta { name: "nav46", file: "nav46.bin", min_x: 407070, max_x: 407950, min_z: 201910, max_z: 203220, nodes: 61, dungeon: false, rev: "77ac3aac1b" },
    AreaMeta { name: "nav47", file: "nav47.bin", min_x: 349450, max_x: 351350, min_z: 184330, max_z: 186230, nodes: 190, dungeon: false, rev: "250df65a19" },
    AreaMeta { name: "nav48", file: "nav48.bin", min_x: 453210, max_x: 454970, min_z: 190170, max_z: 191890, nodes: 136, dungeon: false, rev: "fedd6e2992" },
    AreaMeta { name: "nav49", file: "nav49.bin", min_x: 461610, max_x: 463260, min_z: 189870, max_z: 191530, nodes: 134, dungeon: false, rev: "0b9d9c9694" },
    AreaMeta { name: "nav50", file: "nav50.bin", min_x: 471230, max_x: 473410, min_z: 189030, max_z: 191210, nodes: 265, dungeon: false, rev: "9701ab5388" },
    AreaMeta { name: "nav51", file: "nav51.bin", min_x: 405610, max_x: 406550, min_z: 241990, max_z: 243330, nodes: 78, dungeon: false, rev: "48a8dd8641" },
    AreaMeta { name: "nav52", file: "nav52.bin", min_x: 413590, max_x: 413950, min_z: 242370, max_z: 243390, nodes: 17, dungeon: true, rev: "9435d9683b" },
    AreaMeta { name: "nav53", file: "nav53.bin", min_x: 421610, max_x: 423390, min_z: 242270, max_z: 243510, nodes: 118, dungeon: false, rev: "cdf9e0ca96" },
    AreaMeta { name: "nav54", file: "nav54.bin", min_x: 350090, max_x: 350710, min_z: 170950, max_z: 171660, nodes: 35, dungeon: false, rev: "56c7c4d857" },
    AreaMeta { name: "nav55", file: "nav55.bin", min_x: 350460, max_x: 350750, min_z: 167550, max_z: 167850, nodes: 12, dungeon: false, rev: "ec0632e4a7" },
    AreaMeta { name: "nav56", file: "nav56.bin", min_x: 362730, max_x: 365030, min_z: 194190, max_z: 196450, nodes: 207, dungeon: false, rev: "a860e57cc5" },
    AreaMeta { name: "nav57", file: "nav57.bin", min_x: 368870, max_x: 370450, min_z: 192140, max_z: 193490, nodes: 91, dungeon: false, rev: "7e40d45b47" },
    AreaMeta { name: "nav58", file: "nav58.bin", min_x: 419330, max_x: 430030, min_z: 180510, max_z: 191950, nodes: 3779, dungeon: false, rev: "364fb7598e" },
    AreaMeta { name: "nav59", file: "nav59.bin", min_x: 436610, max_x: 447310, min_z: 180510, max_z: 191950, nodes: 3776, dungeon: false, rev: "eeb0575d26" },
    AreaMeta { name: "nav60", file: "nav60.bin", min_x: 419330, max_x: 430030, min_z: 161310, max_z: 172750, nodes: 3781, dungeon: false, rev: "b706eef6e7" },
    AreaMeta { name: "nav61", file: "nav61.bin", min_x: 436610, max_x: 447330, min_z: 161310, max_z: 172770, nodes: 3780, dungeon: false, rev: "37e8e064f1" },
    AreaMeta { name: "nav62", file: "nav62.bin", min_x: 451220, max_x: 476150, min_z: 168970, max_z: 184290, nodes: 16775, dungeon: false, rev: "d5d73c6ca3" },
    AreaMeta { name: "nav64", file: "nav64.bin", min_x: 436610, max_x: 447310, min_z: 180510, max_z: 191950, nodes: 3776, dungeon: false, rev: "eeb0575d26" },
    AreaMeta { name: "nav65", file: "nav65.bin", min_x: 419330, max_x: 430030, min_z: 161310, max_z: 172750, nodes: 3781, dungeon: false, rev: "b706eef6e7" },
    AreaMeta { name: "nav66", file: "nav66.bin", min_x: 436610, max_x: 447330, min_z: 161310, max_z: 172770, nodes: 3780, dungeon: false, rev: "37e8e064f1" },
];
