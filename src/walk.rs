//! Walking on routes: legs of up to 2400 units, one move every 900 ms (follow the
//! planned points; a stall puts an avoid circle ahead and replans; four stalls at one spot give up).
//!
//! Where the collision map disagrees with the game (Jangan's palace stairs, bridges, some town
//! exits) and the walk has sBot's corridor, it walks sBot's own node path instead: straight moves
//! a few nodes ahead, which the server walks (adjacent sBot nodes walk in the real game, and the
//! server stops a move at a wall). Back at the next waypoint the collision map is asked again.

use std::time::{Duration, Instant};

use crate::{
    nav::{region_delta, Avoid, Product},
    walk_nav::{self, Goal, Omitted},
    wire::Pos,
};

pub(crate) const WALK_LEG: f32 = 2400.0;
pub(crate) const WALK_MAX_LEGS: u32 = 60;
pub(crate) const WALK_MAX: Duration = Duration::from_secs(30 * 60);
pub(crate) const MOVE_SPACING: Duration = Duration::from_millis(900);
pub(crate) const NO_PROGRESS: Duration = Duration::from_secs(20);
pub(crate) const NO_GAIN: Duration = Duration::from_secs(300);
pub(crate) const REPLAN: Duration = Duration::from_secs(6);
pub(crate) const STALL: Duration = Duration::from_millis(2500);
pub(crate) const STALL_TRIES: u32 = 4;
pub(crate) const AVOID_AHEAD: f32 = 36.0;
pub(crate) const AVOID_RADIUS: f32 = 28.0;
pub(crate) const AVOID_FOR: Duration = Duration::from_secs(45);
pub(crate) const PASSED: f32 = 7.0;
pub(crate) const WALK_PLAN: Duration = Duration::from_secs(6);
pub(crate) const WALK_NAV_MAX: Duration = Duration::from_secs(90 * 60);
// sBot's node path, where the collision map has no way: a straight move goes to the farthest node
// at most this far ahead along the path...
pub(crate) const TRAIL_AHEAD: f32 = 80.0;
/// ...whose straight line passes every node in between within this (corners are cut by no more);
pub(crate) const TRAIL_SLACK: f32 = 12.0;
/// the character's place on the path is looked for this far along it from the last place (a path
/// that folds back on itself, as stairs do, is not jumped across).
pub(crate) const TRAIL_SEEK: f32 = 120.0;
/// Within this of a node, a stopped character stands on sBot's path.
pub(crate) const TRAIL_ON: f32 = 8.0;
/// How long sBot's corridor for a short walk may take to load.
pub(crate) const TRAIL_PLAN: Duration = Duration::from_secs(15);
/// On sBot's path without gain (no node passed, the next one no nearer by TRAIL_GAIN) this long,
/// the collision map is asked again from where the character stands (then every TRAIL_STUCK)...
pub(crate) const TRAIL_STUCK: Duration = Duration::from_secs(8);
pub(crate) const TRAIL_GAIN: f32 = 5.0;
/// ...and this long, the walk re-plans or falls back (a pose that jitters while the server stops
/// every move would otherwise hold the trail for the 5-minute no-gain limit).
pub(crate) const TRAIL_GIVE_UP: Duration = Duration::from_secs(30);

/// A character within this of where it stood when a move was sent has not moved...
pub(crate) const FROZEN: f32 = 1.0;
/// ...and after STALL steps this far aside, this far off the way (radians).
pub(crate) const FROZEN_STEP: f32 = 24.0;
pub(crate) const FROZEN_ANGLE: f32 = std::f32::consts::FRAC_PI_2;

/// What a walk needs from the collision window (nav.rs Product; tests bring their own).
pub trait Ground {
    fn serial(&self) -> u64;
    fn local(&self, p: &Pos) -> Option<(f32, f32)>;
    /// As Product::plan: Some([]) when the collision has no way, None without coverage.
    fn plan(&self, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid], max_nodes: usize) -> Option<Vec<Pos>>;
    fn leg_point(&self, from: &Pos, to: &Pos, length: f32) -> Option<Pos>;
    fn detour(&self, from: &Pos, goal: &Pos, length: f32, radius: f32) -> Option<Pos>;
}

impl Ground for Product {
    fn serial(&self) -> u64 {
        self.serial
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        Product::local(self, p)
    }
    fn plan(&self, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid], max_nodes: usize) -> Option<Vec<Pos>> {
        Product::plan(self, from, to, arrival, avoid, max_nodes)
    }
    fn leg_point(&self, from: &Pos, to: &Pos, length: f32) -> Option<Pos> {
        Product::leg_point(self, from, to, length)
    }
    fn detour(&self, from: &Pos, goal: &Pos, length: f32, radius: f32) -> Option<Pos> {
        Product::detour(self, from, goal, length, radius)
    }
}

/// Where the walk's points come from.
#[derive(Clone)]
pub(crate) enum Source {
    /// The route graph is loading / being checked against the game's collision.
    Planning { job: crate::route::Job, at: Instant, limit: Duration },
    /// A navdata corridor: short steps for the local collision planner, the destination last.
    Nav(Corridor),
    /// Straight legs of up to 2400, the fallback.
    Legs,
}

#[derive(Clone)]
pub(crate) struct Corridor {
    pub(crate) points: Vec<Pos>,
    pub(crate) index: usize,
    pub(crate) omitted: Omitted,
    pub(crate) replans: u32,
    pub(crate) area: &'static str,
    pub(crate) max: Duration,
    /// sBot's node path the waypoints come from, the destination last.
    pub(crate) path: Vec<Pos>,
    /// Each waypoint's place in `path`.
    pub(crate) marks: Vec<usize>,
    /// The character's place on `path` while the walk follows it (the collision map has no way).
    pub(crate) trail: Option<usize>,
    /// The last place it had on `path` (kept across waypoints: a waypoint counts as passed
    /// within the tolerance, which on stairs that fold back is the other flight's side).
    pub(crate) placed: Option<usize>,
}

impl Corridor {
    fn new(plan: crate::route::Plan, destination: Pos, replans: u32, max: Duration) -> Corridor {
        let mut points = plan.points;
        points.push(destination);
        let (mut path, mut marks) = (plan.path, plan.marks);
        // Without a node path (or one that does not match) the walk is the plain corridor.
        if path.is_empty() || marks.len() + 1 != points.len() || marks.iter().any(|&m| m >= path.len()) {
            path.clear();
            marks.clear();
        } else {
            path.push(destination);
            marks.push(path.len() - 1);
        }
        Corridor { points, index: 0, omitted: Omitted::default(), replans, area: plan.area, max, path, marks, trail: None, placed: None }
    }

    fn has_path(&self) -> bool {
        !self.path.is_empty()
    }

    /// Start following the node path towards the current waypoint: Some(place) on it.
    fn trail_start(&self, pose: &Pos) -> Option<usize> {
        if !self.has_path() {
            return None;
        }
        let mark = self.marks[self.index];
        let passed = if self.index > 0 { trail_back(&self.path, self.marks[self.index - 1], TRAIL_SEEK) } else { 0 };
        Some(match self.placed {
            // Still where the trail left it: on from there.
            Some(p) if p >= passed && p <= mark => trail_place(&self.path, p, mark, pose, TRAIL_SEEK),
            // From a little before the waypoint just passed (it counts as passed within the tolerance).
            _ => trail_place(&self.path, passed, mark, pose, f32::INFINITY),
        })
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Source::Planning { .. } => write!(f, "planning"),
            Source::Nav(c) => write!(f, "navdata {} {}/{}{}", c.area, c.index, c.points.len(), if c.trail.is_some() { " on sBot's path" } else { "" }),
            Source::Legs => write!(f, "legs"),
        }
    }
}

fn between(a: &Pos, b: &Pos) -> f32 {
    a.dist(b).unwrap_or(f32::INFINITY)
}

/// The node of path[from..=to] nearest `pose`, looked for at most `seek` along the path.
fn trail_place(path: &[Pos], from: usize, to: usize, pose: &Pos, seek: f32) -> usize {
    let (mut best, mut near) = (from, between(pose, &path[from]));
    let mut along = 0.0;
    for j in from + 1..=to {
        along += between(&path[j - 1], &path[j]);
        // The next node is always a candidate: sBot's nodes can stand 200 apart (Jangan's palace),
        // farther than the seek, and the place would never move on along the path.
        if along > seek && j > from + 1 {
            break;
        }
        let d = between(pose, &path[j]);
        if d < near {
            best = j;
            near = d;
        }
    }
    best
}

/// The node `seek` along the path behind `place` (or the first).
fn trail_back(path: &[Pos], place: usize, seek: f32) -> usize {
    let (mut j, mut along) = (place, 0.0);
    while j > 0 {
        along += between(&path[j - 1], &path[j]);
        if along > seek && j < place {
            break;
        }
        j -= 1;
    }
    j
}

/// How far `p` is from the segment a-b (a's region frame).
fn off_segment(a: &Pos, b: &Pos, p: &Pos) -> f32 {
    let (Some(d), Some(q)) = (region_delta(a, b), region_delta(a, p)) else { return f32::INFINITY };
    let len = d.0 * d.0 + d.1 * d.1;
    let t = if len > 0.0 { ((q.0 * d.0 + q.1 * d.1) / len).clamp(0.0, 1.0) } else { 0.0 };
    ((q.0 - d.0 * t).powi(2) + (q.1 - d.1 * t).powi(2)).sqrt()
}

/// The node to move to from `pose` at `place` on the path: the farthest at most TRAIL_AHEAD along
/// it (never past `mark`) whose straight line keeps every node in between within TRAIL_SLACK.
fn trail_target(path: &[Pos], place: usize, mark: usize, pose: &Pos) -> usize {
    // Nodes farther apart than the look-ahead: the nearest one is walked to before the turn to
    // the next (the place moves on half way along such a gap, and the corner is not cut).
    if place > 0 && place < mark {
        let (a, b) = (&path[place - 1], &path[place]);
        if let (Some(d), Some(q)) = (region_delta(a, b), region_delta(b, pose)) {
            let behind = q.0 * d.0 + q.1 * d.1 < 0.0;
            if behind && d.0.hypot(d.1) > TRAIL_AHEAD && between(pose, b) > TRAIL_ON {
                return place;
            }
        }
    }
    let mut target = (place + 1).min(mark);
    let mut along = 0.0;
    for j in place + 1..=mark {
        along += between(&path[j - 1], &path[j]);
        if along > TRAIL_AHEAD && j > place + 1 {
            break;
        }
        if (place + 1..j).any(|k| off_segment(pose, &path[j], &path[k]) > TRAIL_SLACK) {
            break;
        }
        target = j;
    }
    target
}

#[derive(Debug, Clone)]
pub(crate) struct Travel {
    pub(crate) destination: Pos,
    pub(crate) route: Vec<Pos>,
    pub(crate) index: usize,
    pub(crate) serial: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Stall {
    pub(crate) pose: Pos,
    pub(crate) at: Instant,
    pub(crate) seen: Instant,
    pub(crate) tries: u32,
    pub(crate) origin: Option<Pos>,
}

/// The route being followed, avoided spots, the stall watch.
#[derive(Debug, Default, Clone)]
pub struct Follower {
    pub(crate) travel: Option<Travel>,
    pub(crate) avoid: Vec<(Pos, f32, Instant)>,
    pub(crate) stall: Option<Stall>,
}

pub enum Next {
    Point(Pos),
    Waiting(Option<String>),
    Error(String),
}

impl Follower {
    pub fn reset(&mut self) {
        self.travel = None;
    }

    /// The next point of the route to `destination`.
    pub fn next(&mut self, nav: &Product, pose: &Pos, destination: &Pos, arrival: f32, near: bool, now: Instant) -> Next {
        self.next_on(nav, pose, destination, arrival, near, now)
    }

    /// `next` on any collision window.
    pub fn next_on<G: Ground + ?Sized>(&mut self, nav: &G, pose: &Pos, destination: &Pos, arrival: f32, near: bool, now: Instant) -> Next {
        let stale = match &self.travel {
            None => true,
            Some(t) => t.serial != nav.serial() || t.destination.dist(destination).is_none_or(|d| d > 1.0) || t.index >= t.route.len(),
        };
        if stale {
            self.avoid.retain(|a| a.2 > now);
            let avoid: Vec<Avoid> = self
                .avoid
                .iter()
                .filter_map(|(p, r, _)| nav.local(p).map(|(x, z)| Avoid { x, z, r: *r }))
                .collect();
            let attempt = |avoid: &[Avoid]| {
                if near {
                    return walk_nav::plan_near(nav, pose, destination, arrival, avoid);
                }
                let r = nav.plan(pose, destination, 0.0, avoid, 60000);
                match r {
                    Some(v) if v.is_empty() && arrival > 0.0 => nav.plan(pose, destination, arrival, avoid, 60000),
                    other => other,
                }
            };
            let mut route = attempt(&avoid);
            // Avoided spots are only a hint: with no route, walk the plain one.
            if !avoid.is_empty() && route.as_ref().is_none_or(|r| r.is_empty()) {
                route = attempt(&[]);
            }
            let Some(route) = route else { return Next::Waiting(Some("waiting for collision coverage here".into())) };
            if route.is_empty() {
                return Next::Error("no walkable route through the loaded collision map".into());
            }
            self.travel = Some(Travel { destination: *destination, route, index: 0, serial: nav.serial() });
        }
        let t = self.travel.as_mut().unwrap();
        while t.index < t.route.len() && pose.dist(&t.route[t.index]).is_some_and(|d| d <= PASSED) {
            t.index += 1;
        }
        match t.route.get(t.index) {
            Some(p) => Next::Point(*p),
            None => Next::Waiting(None),
        }
    }

    pub fn current_point(&self) -> Option<Pos> {
        self.travel.as_ref().and_then(|t| t.route.get(t.index).copied())
    }

    /// "" (fine), "recover" (an avoid spot was added) or "giveup".
    pub fn watch(&mut self, pose: &Pos, sent_at: Option<Instant>, toward: Option<&Pos>, now: Instant) -> &'static str {
        let fresh = self.stall.as_ref().is_none_or(|w| now.duration_since(w.seen) > Duration::from_millis(1500));
        if fresh {
            self.stall = Some(Stall { pose: *pose, at: now, seen: now, tries: 0, origin: None });
        }
        let w = self.stall.as_mut().unwrap();
        w.seen = now;
        let moved = w.pose.dist(pose);
        if moved.is_none_or(|m| m > 3.0) {
            if let Some(o) = w.origin {
                if o.dist(pose).is_none_or(|d| d >= 100.0) {
                    w.tries = 0;
                    w.origin = None;
                    self.avoid.clear();
                }
            }
            let w = self.stall.as_mut().unwrap();
            w.pose = *pose;
            w.at = now;
            return "";
        }
        if now.duration_since(w.at) < STALL || sent_at.is_none_or(|s| s < w.at) {
            return "";
        }
        w.at = now;
        if w.tries >= STALL_TRIES {
            w.tries = 0;
            w.origin = None;
            self.avoid.clear();
            return "giveup";
        }
        w.tries += 1;
        w.origin.get_or_insert(*pose);
        if let Some(d) = toward.and_then(|t| region_delta(pose, t)) {
            let len = (d.0 * d.0 + d.1 * d.1).sqrt();
            if len > 0.0 {
                let spot = Pos { region: pose.region, x: pose.x + d.0 / len * AVOID_AHEAD, y: pose.y, z: pose.z + d.1 / len * AVOID_AHEAD };
                self.avoid.retain(|a| a.2 > now);
                self.avoid.push((spot, AVOID_RADIUS, now + AVOID_FOR));
            }
        }
        self.travel = None;
        "recover"
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Leg {
    pub(crate) target: Pos,
    pub(crate) from: Pos,
    pub(crate) serial: u64,
}

/// One trip.
#[derive(Debug, Clone)]
pub struct Walk {
    pub destination: Pos,
    pub label: String,
    pub(crate) stop: f32,
    pub(crate) total_legs: u32,
    pub(crate) legs: u32,
    pub(crate) leg: Option<Leg>,
    pub(crate) leg_tries: u32,
    pub(crate) follower: Follower,
    pub(crate) at: Instant,
    pub(crate) progress_at: Instant,
    pub(crate) last_pose: Pos,
    pub(crate) sent_at: Option<Instant>,
    pub(crate) replans: u32,
    pub(crate) retry_at: Option<Instant>,
    pub(crate) best: f32,
    pub(crate) best_at: Instant,
    pub message: String,
    pub(crate) source: Source,
    /// Lines for the bot's log (route planning, corridor, fallback).
    pub notes: Vec<String>,
    /// The "following sBot's path" note was logged this walk.
    pub(crate) trail_noted: bool,
    /// The route graph was asked this walk: failed legs do not ask it again.
    pub(crate) routed: bool,
    /// Why the legs stopped, while sBot's corridor loads to walk instead (the stop if it fails).
    pub(crate) rescue: Option<String>,
    /// Gain on sBot's path towards the current waypoint: (waypoint index, farthest place, nearest
    /// approach to the node after it, when either last improved).
    pub(crate) trail_gain: Option<(usize, usize, f32, Instant)>,
    /// When a stuck trail last asked the collision map again.
    pub(crate) trail_asked: Option<Instant>,
    /// Where the character stood when the same move was first sent, since when, and the move
    /// (`unstick`).
    pub(crate) frozen: Option<(Pos, Instant, Pos)>,
    /// The side the last step aside went to.
    pub(crate) frozen_side: bool,
    /// The "stepping aside" note was logged this walk.
    pub(crate) frozen_noted: bool,
}

pub enum Step {
    Move(Pos),
    Idle,
    Done,
    Stop(String),
}

impl Walk {
    pub fn start(dest: Pos, pose: &Pos, label: &str, now: Instant) -> Result<Walk, String> {
        Self::start_routed(dest, pose, label, now, WALK_LEG)
    }

    /// As `start`, with the route graph worth asking from `route_from` (a walk into a walled town
    /// takes it for shorter distances too: the gates are the way in).
    pub fn start_routed(dest: Pos, pose: &Pos, label: &str, now: Instant, route_from: f32) -> Result<Walk, String> {
        let d = pose.dist(&dest).ok_or("the spot is in another world or dungeon")?;
        if d > WALK_LEG * WALK_MAX_LEGS as f32 {
            return Err(format!("the spot is {} m away; too far to walk safely", (d / 10.0).round()));
        }
        let mut walk = Self::new(dest, pose, label, now, d);
        // The route graph is worth a wait only where the legs would have
        // to chain, outdoors, with both ends in one route area.
        let area = crate::route::common_area(pose, &dest);
        if d > route_from && crate::route::enabled() && area.is_some() && (pose.region | dest.region) & 0x8000 == 0 {
            if let Some(job) = crate::route::request(*pose, dest) {
                let check = crate::route::check_available() || crate::route::maps_on_the_way();
                walk.notes.push(walk_nav::waiting_note(area.map(|a| a.name).unwrap_or(""), check));
                walk.source = Source::Planning { job, at: now, limit: walk_nav::wait(check, WALK_PLAN) };
                walk.routed = true;
            }
        }
        Ok(walk)
    }

    /// A short walk straight onto sBot's node path, for a walk whose own way made no progress
    /// (town.rs, between NPCs): sBot's corridor loads (unchecked) and its nodes are followed where
    /// the collision map has no way. None without route data for both ends (or a runtime).
    pub fn trail_to(dest: Pos, pose: &Pos, label: &str, now: Instant, why: &str) -> Option<Walk> {
        let d = pose.dist(&dest)?;
        let mut walk = Self::new(dest, pose, label, now, d);
        matches!(walk.rescue(pose, now, why), Step::Idle).then_some(walk)
    }

    /// A walk along a corridor planned already (route::plan_graph: tests and tools).
    pub fn on_plan(dest: Pos, pose: &Pos, label: &str, now: Instant, plan: crate::route::Plan) -> Result<Walk, String> {
        let d = pose.dist(&dest).ok_or("the spot is in another world or dungeon")?;
        let mut walk = Self::new(dest, pose, label, now, d);
        walk.use_nav(plan, pose, now);
        Ok(walk)
    }

    fn new(dest: Pos, pose: &Pos, label: &str, now: Instant, d: f32) -> Walk {
        Walk {
            destination: dest,
            label: label.into(),
            stop: 12.0,
            total_legs: ((d / WALK_LEG).ceil() as u32).max(1),
            legs: 0,
            leg: None,
            leg_tries: 0,
            follower: Follower::default(),
            at: now,
            progress_at: now,
            last_pose: *pose,
            sent_at: None,
            replans: 0,
            retry_at: None,
            best: d,
            best_at: now,
            message: String::new(),
            source: Source::Legs,
            notes: vec![],
            trail_noted: false,
            routed: false,
            rescue: None,
            trail_gain: None,
            trail_asked: None,
            frozen: None,
            frozen_side: false,
            frozen_noted: false,
        }
    }

    pub fn with_stop(mut self, stop: f32) -> Walk {
        self.stop = stop;
        self
    }

    fn detour<G: Ground + ?Sized>(&mut self, nav: &G, pose: &Pos, now: Instant) -> bool {
        if self.leg.is_none() {
            return false;
        }
        if self.retry_at.is_some_and(|t| now < t) {
            return true;
        }
        self.leg_tries += 1;
        match nav.detour(pose, &self.destination, WALK_LEG, (120.0 * self.leg_tries as f32).min(480.0)) {
            Some(target) => {
                self.leg = Some(Leg { target, from: *pose, serial: nav.serial() });
                self.follower.reset();
                self.sent_at = None;
            }
            None => self.retry_at = Some(now + Duration::from_secs(3)),
        }
        true
    }

    /// The next step; `nav` is the collision window around the character (None while it loads).
    pub fn tick(&mut self, nav: Option<&Product>, pose: &Pos, now: Instant) -> Step {
        self.tick_on(nav, pose, now)
    }

    /// `tick` on any collision window.
    pub fn tick_on<G: Ground + ?Sized>(&mut self, nav: Option<&G>, pose: &Pos, now: Instant) -> Step {
        if let Source::Planning { job, at, limit } = &self.source {
            let (result, message, notes) = {
                let mut j = job.lock().unwrap();
                (j.result.take(), j.message.clone(), std::mem::take(&mut j.notes))
            };
            self.notes.extend(notes);
            let (at, limit) = (*at, *limit);
            let late = now.duration_since(at) > limit;
            match result {
                Some(Ok(plan)) => self.use_nav(plan, pose, now),
                // The legs had found no way already: sBot's corridor was the last try.
                Some(Err(_)) if self.rescue.is_some() => return Step::Stop(self.rescue.take().unwrap_or_default()),
                None if late && self.rescue.is_some() => return Step::Stop(self.rescue.take().unwrap_or_default()),
                Some(Err(e)) => {
                    if let Some(stop) = self.use_legs(pose, now, &e) {
                        return stop;
                    }
                }
                None if late => {
                    if let Some(stop) = self.use_legs(pose, now, "the route data took too long") {
                        return stop;
                    }
                }
                None => {
                    self.message = if message.is_empty() { "loading route data".into() } else { message };
                    self.progress_at = now;
                    return Step::Idle;
                }
            }
        }
        let step = if matches!(self.source, Source::Nav(_)) { self.tick_nav(nav, pose, now) } else { self.tick_legs(nav, pose, now) };
        self.unstick(step, pose, now)
    }

    /// A character the same move leaves exactly where it stands for STALL steps aside: a short
    /// move FROZEN_ANGLE off the way, each side in turn (a new way is always tried as it is). The server walks a move in short steps, and a
    /// short step can stop at a seam a longer one crosses: the Dead Ravine bridge's east end
    /// (0x5f93 (1440, 684)) holds every step west along sBot's line there, so the same move,
    /// sBot's node or a re-plan, never moved the character; a step aside crosses beside it.
    fn unstick(&mut self, step: Step, pose: &Pos, now: Instant) -> Step {
        let Step::Move(m) = step else { return step };
        let same = |a: &Pos, b: &Pos| region_delta(a, b).is_some_and(|d| d.0.hypot(d.1) < FROZEN);
        let since = match self.frozen {
            Some((p, since, to)) if p.dist(pose).is_some_and(|d| d < FROZEN) && same(&to, &m) => since,
            _ => {
                self.frozen = Some((*pose, now, m));
                return Step::Move(m);
            }
        };
        let Some((dx, dz)) = region_delta(pose, &m) else { return Step::Move(m) };
        let len = dx.hypot(dz);
        if now.duration_since(since) < STALL || len < FROZEN_STEP {
            return Step::Move(m);
        }
        self.frozen = Some((*pose, now, m));
        self.frozen_side = !self.frozen_side;
        let a = if self.frozen_side { FROZEN_ANGLE } else { -FROZEN_ANGLE };
        let (ux, uz) = (dx / len, dz / len);
        let (sx, sz) = (ux * a.cos() - uz * a.sin(), ux * a.sin() + uz * a.cos());
        if !self.frozen_noted {
            self.frozen_noted = true;
            self.notes.push("route: the moves leave the character where it stands; stepping aside".into());
        }
        Step::Move(Pos { x: pose.x + sx * FROZEN_STEP, z: pose.z + sz * FROZEN_STEP, ..*pose })
    }

    /// A corridor sent for legs that found no way starts on sBot's path.
    fn use_nav(&mut self, plan: crate::route::Plan, pose: &Pos, now: Instant) {
        let length = plan.length + plan.points.last().and_then(|p| p.dist(&self.destination)).unwrap_or(0.0);
        let max = WALK_MAX.max(WALK_NAV_MAX.min(Duration::from_secs_f32(length / 20.0 * 2.0)));
        let area = plan.area;
        let mut corridor = Corridor::new(plan, self.destination, 0, max);
        self.notes.push(format!("route: using navdata ({area}) with {} waypoints", corridor.points.len() - 1));
        if self.rescue.take().is_some() {
            corridor.trail = corridor.trail_start(pose);
        }
        self.source = Source::Nav(corridor);
        self.routed = true;
        self.trail_gain = None;
        self.follower.reset();
        self.leg = None;
        self.leg_tries = 0;
        self.progress_at = now;
        self.last_pose = *pose;
        self.best = pose.dist(&self.destination).unwrap_or(f32::INFINITY);
        self.best_at = now;
        self.message.clear();
    }

    /// Some(stop) when the distance is beyond the legs' cap.
    fn use_legs(&mut self, pose: &Pos, now: Instant, why: &str) -> Option<Step> {
        if matches!(self.source, Source::Legs) {
            return None;
        }
        let d = pose.dist(&self.destination).unwrap_or(f32::INFINITY);
        if d > WALK_LEG * WALK_MAX_LEGS as f32 {
            return Some(Step::Stop(format!("the spot is {} m away; too far to walk safely", (d / 10.0).round())));
        }
        self.notes.push(format!("route: no navdata route{}; walking in legs", if why.is_empty() { String::new() } else { format!(" ({why})") }));
        self.source = Source::Legs;
        self.follower.reset();
        self.leg = None;
        self.leg_tries = 0;
        self.legs = 0;
        self.total_legs = ((d / WALK_LEG).ceil() as u32).max(1);
        self.at = now;
        self.progress_at = now;
        self.last_pose = *pose;
        self.best = d;
        self.best_at = now;
        None
    }

    /// The legs found no way (`why`): a walk that never asked the route graph, with both ends in
    /// one route area, loads sBot's corridor (unchecked) and walks its node path; else it stops.
    fn rescue(&mut self, pose: &Pos, now: Instant, why: &str) -> Step {
        let stop = Step::Stop(why.into());
        if self.routed || !crate::route::enabled() || (pose.region | self.destination.region) & 0x8000 != 0 {
            return stop;
        }
        let Some(area) = crate::route::common_area(pose, &self.destination) else { return stop };
        let Some(job) = crate::route::request_unchecked(*pose, self.destination) else { return stop };
        self.routed = true;
        self.rescue = Some(why.into());
        self.notes.push(format!("route: the legs found no way ({why}); loading sBot's path in {}", area.name));
        self.source = Source::Planning { job, at: now, limit: TRAIL_PLAN };
        self.follower.reset();
        self.leg = None;
        self.progress_at = now;
        Step::Idle
    }

    /// Up to twice, from where the character stands.
    fn replan(&mut self, pose: &Pos, now: Instant) -> bool {
        let Source::Nav(c) = &self.source else { return false };
        if c.replans >= 2 {
            return false;
        }
        let (replans, max) = (c.replans + 1, c.max);
        let Ok(plan) = crate::route::plan(pose, &self.destination) else { return false };
        if plan.points.is_empty() {
            return false;
        }
        let corridor = Corridor::new(plan, self.destination, replans, max);
        self.notes.push(format!("route: re-planned from here with {} waypoints", corridor.points.len() - 1));
        self.source = Source::Nav(corridor);
        self.trail_gain = None;
        self.follower.reset();
        self.progress_at = now;
        self.last_pose = *pose;
        self.best = pose.dist(&self.destination).unwrap_or(f32::INFINITY);
        self.best_at = now;
        true
    }

    /// Off the corridor: re-plan, else the legs, else stop with `why`.
    fn nav_fallback(&mut self, pose: &Pos, now: Instant, why: &str) -> Step {
        if self.replan(pose, now) {
            return Step::Idle;
        }
        if let Some(stop) = self.use_legs(pose, now, why) {
            return stop;
        }
        Step::Idle
    }

    /// The collision map has no way to the current waypoint: follow sBot's node path to it.
    /// False without a node path.
    fn enter_trail(&mut self, pose: &Pos) -> bool {
        let Source::Nav(c) = &mut self.source else { return false };
        let Some(place) = c.trail_start(pose) else { return false };
        c.trail = Some(place);
        self.follower.reset();
        if !self.trail_noted {
            self.trail_noted = true;
            self.notes.push("route: following sBot's path (the collision map disagrees here)".into());
        }
        true
    }

    /// One step along sBot's node path: a straight move a few nodes ahead, every 900 ms.
    fn trail_step(&mut self, pose: &Pos, now: Instant) -> Step {
        let Source::Nav(c) = &mut self.source else { return Step::Idle };
        let Some(place) = c.trail else { return Step::Idle };
        let mark = c.marks[c.index];
        let place = trail_place(&c.path, place, mark, pose, TRAIL_SEEK);
        c.trail = Some(place);
        c.placed = Some(place);
        // Stopped (the server ended a move at a wall): back onto the path at the nearest node,
        // then node by node, until the character moves again.
        let target = if now.duration_since(self.progress_at) <= STALL {
            trail_target(&c.path, place, mark, pose)
        } else {
            // The nearest node, behind the place too (a cut corner left the character beside it).
            let back = trail_back(&c.path, place, TRAIL_SEEK);
            let near = trail_place(&c.path, back, mark, pose, 2.0 * TRAIL_SEEK);
            c.trail = Some(near);
            c.placed = Some(near);
            if between(pose, &c.path[near]) > TRAIL_ON { near } else { (near + 1).min(mark) }
        };
        let target = c.path[target];
        self.message = "on sBot's path".into();
        if self.sent_at.is_some_and(|t| now.duration_since(t) < MOVE_SPACING) {
            return Step::Idle;
        }
        self.sent_at = Some(now);
        Step::Move(target)
    }

    /// On sBot's path: watch the gain along it. Without gain for TRAIL_STUCK the collision map is
    /// asked again from here (a stop beside a rim or seam can have a way the first pose had not):
    /// a route leaves the path. Without gain for TRAIL_GIVE_UP, the corridor fallback.
    fn trail_tick<G: Ground + ?Sized>(&mut self, nav: &G, pose: &Pos, dest: &Pos, reach: f32, now: Instant) -> Step {
        let Source::Nav(c) = &self.source else { return Step::Idle };
        let Some(place) = c.trail else { return Step::Idle };
        let (index, mark) = (c.index, c.marks[c.index]);
        let place = trail_place(&c.path, place, mark, pose, TRAIL_SEEK);
        let ahead = between(pose, &c.path[(place + 1).min(mark)]);
        let at = match &mut self.trail_gain {
            Some((i, best, near, at)) if *i == index => {
                if place > *best || place == *best && ahead < *near - TRAIL_GAIN {
                    (*best, *near, *at) = (place, ahead, now);
                }
                *at
            }
            gain => {
                *gain = Some((index, place, ahead, now));
                now
            }
        };
        let stuck = now.duration_since(at);
        if stuck > TRAIL_GIVE_UP {
            self.trail_gain = None;
            return self.nav_fallback(pose, now, "no progress on sBot's path");
        }
        if stuck > TRAIL_STUCK && self.trail_asked.is_none_or(|t| now.duration_since(t) > TRAIL_STUCK) {
            self.trail_asked = Some(now);
            self.follower.reset();
            if let Next::Point(p) = self.follower.next_on(nav, pose, dest, reach, reach > 0.0, now) {
                if let Source::Nav(c) = &mut self.source {
                    c.trail = None;
                }
                self.notes.push("route: the collision map has a way from here; leaving sBot's path".into());
                self.message.clear();
                self.sent_at = Some(now);
                return Step::Move(p);
            }
            self.follower.reset();
        }
        self.trail_step(pose, now)
    }

    fn tick_nav<G: Ground + ?Sized>(&mut self, nav: Option<&G>, pose: &Pos, now: Instant) -> Step {
        let Source::Nav(c) = &self.source else { return Step::Idle };
        let (dest, last, max, trail) = (c.points[c.index], c.index + 1 >= c.points.len(), c.max, c.trail.is_some());
        let Some(distance) = pose.dist(&dest) else { return Step::Stop("cannot walk to the saved spot".into()) };
        let goal = if last { Goal::Destination { stop: self.stop } } else { Goal::Waypoint };
        if walk_nav::passed(goal, distance) {
            if let Source::Nav(c) = &mut self.source {
                c.index += 1;
                c.omitted.passed();
                // The collision map is asked again for the next waypoint.
                c.trail = None;
                if c.index >= c.points.len() {
                    return Step::Done;
                }
            }
            self.follower.reset();
            self.progress_at = now;
            self.last_pose = *pose;
            // A passed waypoint is gain: a checked corridor can lead away from the spot for
            // minutes (from the Dead Ravine's floor, round by the road up to the bridge deck).
            // The gain is measured from here, as after a re-plan.
            self.best = pose.dist(&self.destination).unwrap_or(f32::INFINITY);
            self.best_at = now;
            return Step::Idle;
        }
        if self.last_pose.dist(pose).is_none_or(|d| d > 3.0) {
            self.last_pose = *pose;
            self.progress_at = now;
            self.replans = 0;
        }
        let Some(nav) = nav else {
            self.message = "waiting for the game's collision data".into();
            self.progress_at = now;
            return Step::Idle;
        };
        if now.duration_since(self.progress_at) > NO_PROGRESS {
            return self.nav_fallback(pose, now, "no progress on the route");
        }
        if now.duration_since(self.at) > max {
            return Step::Stop(format!("the trip took longer than {} minutes", max.as_secs() / 60));
        }
        let left = pose.dist(&self.destination).unwrap_or(f32::INFINITY);
        if left < self.best - 20.0 {
            self.best = left;
            self.best_at = now;
        }
        if now.duration_since(self.best_at) > NO_GAIN {
            return Step::Stop("no progress towards the spot".into());
        }
        let reach = walk_nav::aim(goal);
        if trail {
            return self.trail_tick(nav, pose, &dest, reach, now);
        }
        if self.retry_at.is_some_and(|t| now < t) {
            return Step::Idle;
        }
        if now.duration_since(self.progress_at) > REPLAN && self.follower.travel.is_some() && self.replans < 2 {
            self.follower.reset();
            self.replans += 1;
            self.sent_at = None;
        }
        let toward = self.follower.current_point().unwrap_or(dest);
        if self.follower.watch(pose, self.sent_at, Some(&toward), now) == "giveup" {
            if self.enter_trail(pose) {
                return self.trail_step(pose, now);
            }
            return self.nav_fallback(pose, now, "an obstacle blocks the corridor");
        }
        match self.follower.next_on(nav, pose, &dest, reach, reach > 0.0, now) {
            // The collision map finds no way where sBot's graph walks (stairs, a bridge): sBot's
            // own node path, never a skipped waypoint. No progress still ends in the fallback above.
            Next::Error(_) if self.enter_trail(pose) => self.trail_step(pose, now),
            Next::Error(_) if walk_nav::leave_out(self, last, now) => Step::Idle,
            Next::Error(e) => self.nav_fallback(pose, now, &e),
            Next::Waiting(None) if distance > 12.0 => {
                if self.enter_trail(pose) {
                    return self.trail_step(pose, now);
                }
                self.nav_fallback(pose, now, "the route ended short of the waypoint")
            }
            Next::Waiting(e) => {
                self.message = e.unwrap_or_default();
                self.retry_at = Some(now + Duration::from_millis(1500));
                Step::Idle
            }
            Next::Point(p) => {
                self.message.clear();
                if self.sent_at.is_some_and(|t| now.duration_since(t) < MOVE_SPACING) {
                    return Step::Idle;
                }
                self.sent_at = Some(now);
                Step::Move(p)
            }
        }
    }

    fn tick_legs<G: Ground + ?Sized>(&mut self, nav: Option<&G>, pose: &Pos, now: Instant) -> Step {
        let Some(distance) = pose.dist(&self.destination) else { return Step::Stop("cannot walk to the saved spot".into()) };
        if distance <= self.stop {
            return Step::Done;
        }
        if self.last_pose.dist(pose).is_none_or(|d| d > 3.0) {
            self.last_pose = *pose;
            self.progress_at = now;
            self.replans = 0;
        }
        let Some(nav) = nav else {
            self.message = "waiting for the game's collision data".into();
            self.progress_at = now;
            return Step::Idle;
        };
        if now.duration_since(self.progress_at) > NO_PROGRESS {
            let why = if self.leg_tries > 0 { "no walkable route to the spot" } else { "path blocked or travel timed out" };
            return self.rescue(pose, now, why);
        }
        if now.duration_since(self.at) > WALK_MAX {
            return Step::Stop("the trip took longer than 30 minutes".into());
        }
        if distance < self.best - 20.0 {
            self.best = distance;
            self.best_at = now;
        }
        if now.duration_since(self.best_at) > NO_GAIN {
            return Step::Stop("no progress towards the spot".into());
        }
        if self.retry_at.is_some_and(|t| now < t) {
            return Step::Idle;
        }
        if now.duration_since(self.progress_at) > REPLAN && self.follower.travel.is_some() && self.replans < 2 {
            self.follower.reset();
            self.replans += 1;
            self.sent_at = None;
        }
        // A new collision window: the next leg starts from here with the new coverage.
        if self.leg.as_ref().is_some_and(|l| l.serial != nav.serial()) {
            self.leg = None;
            self.leg_tries = 0;
            self.follower.reset();
        }
        if self.leg.as_ref().is_some_and(|l| pose.dist(&l.target).is_some_and(|d| d <= 12.0)) {
            self.leg = None;
            self.leg_tries = 0;
            self.follower.reset();
        }
        if self.leg.is_none() && distance > WALK_LEG {
            if self.legs >= WALK_MAX_LEGS {
                return Step::Stop("the spot needs too many separate legs".into());
            }
            if let Some(target) = nav.leg_point(pose, &self.destination, WALK_LEG) {
                self.leg = Some(Leg { target, from: *pose, serial: nav.serial() });
                self.legs += 1;
                self.leg_tries = 0;
            }
        }
        let toward = self.follower.current_point().or(self.leg.as_ref().map(|l| l.target)).unwrap_or(self.destination);
        if self.follower.watch(pose, self.sent_at, Some(&toward), now) == "giveup" {
            return self.rescue(pose, now, "an obstacle blocks the way");
        }
        let next = match &self.leg {
            Some(l) => walk_nav::towards_leg_end(&mut self.follower, nav, pose, &l.target.clone(), now),
            None => self.follower.next_on(nav, pose, &self.destination.clone(), 0.0, false, now),
        };
        match next {
            Next::Error(e) => {
                if self.detour(nav, pose, now) {
                    return Step::Idle;
                }
                self.rescue(pose, now, &e)
            }
            Next::Waiting(e) => {
                // A leg can end at the edge of the loaded window: keep the progress made.
                if e.is_none() && self.leg.as_ref().is_some_and(|l| l.from.dist(pose).is_some_and(|d| d >= 100.0)) {
                    self.leg = None;
                    self.leg_tries = 0;
                    self.follower.reset();
                    self.progress_at = now;
                    self.retry_at = Some(now + Duration::from_secs(1));
                    return Step::Idle;
                }
                self.message = e.unwrap_or_default();
                self.retry_at = Some(now + Duration::from_millis(1500));
                Step::Idle
            }
            Next::Point(p) => {
                self.message.clear();
                if self.sent_at.is_some_and(|t| now.duration_since(t) < MOVE_SPACING) {
                    return Step::Idle;
                }
                self.sent_at = Some(now);
                Step::Move(p)
            }
        }
    }

    /// The route graph is still loading or checking (callers that simulate time should wait).
    pub fn planning(&self) -> bool {
        matches!(self.source, Source::Planning { .. })
    }

    /// Following sBot's node path (the collision map has no way here).
    pub fn on_trail(&self) -> bool {
        matches!(&self.source, Source::Nav(c) if c.trail.is_some())
    }

    pub fn status(&self, pose: &Pos) -> String {
        if let Source::Nav(c) = &self.source {
            let left = pose.dist(&self.destination).map(|d| d.round()).unwrap_or(-1.0);
            return format!(
                "walking to {} · waypoint {}/{} · {left} left{}",
                self.label,
                (c.index + 1).min(c.points.len()),
                c.points.len(),
                if c.trail.is_some() { " · on sBot's path" } else { "" }
            );
        }
        if matches!(self.source, Source::Planning { .. }) {
            return format!("walking to {} · {}", self.label, if self.message.is_empty() { "loading route data" } else { &self.message });
        }
        let left = pose.dist(&self.destination).map(|d| d.round()).unwrap_or(-1.0);
        format!("walking to {} · {left} left · leg {}/{}{}", self.label, self.legs.max(1), self.total_legs, if self.message.is_empty() { String::new() } else { format!(" · {}", self.message) })
    }
}

/// Places the character stood on, about STEP_EVERY apart, the newest last: the way back when no
/// planned way leads out (a corner of a town the collision map walls in, entered along sBot's path).
#[derive(Debug, Default, Clone)]
pub struct Steps {
    pub kept: std::collections::VecDeque<Pos>,
}

/// A step is kept once the character is this far from the last one.
pub const STEP_EVERY: f32 = 30.0;
/// A move farther than this between two looks is no walk (a teleport, a scroll, a revival): the
/// steps start again from there.
pub const STEP_JUMP: f32 = 300.0;
/// Steps kept: about 6000 units of walking.
pub const STEPS_KEPT: usize = 200;

impl Steps {
    /// Where the character stands now.
    pub fn note(&mut self, p: &Pos) {
        match self.kept.back().map(|b| b.dist(p)) {
            Some(Some(d)) if d < STEP_EVERY => return,
            Some(Some(d)) if d <= STEP_JUMP => {}
            Some(_) => self.kept.clear(),
            None => {}
        }
        self.kept.push_back(*p);
        if self.kept.len() > STEPS_KEPT {
            self.kept.pop_front();
        }
    }

    /// A walk back the way the character came, to the step nearest `toward`, step by step where
    /// the collision map has no way (as on sBot's path). None without steps that lead away from
    /// where it stands.
    pub fn back_toward(&self, toward: &Pos, pose: &Pos, label: &str, now: Instant) -> Option<Walk> {
        let k = self.kept.iter().enumerate().filter_map(|(i, s)| s.dist(toward).map(|d| (i, d))).min_by(|a, b| a.1.total_cmp(&b.1))?.0;
        let dest = self.kept[k];
        if pose.dist(&dest)? < 2.0 * STEP_EVERY {
            return None;
        }
        let points: Vec<Pos> = self.kept.iter().skip(k + 1).rev().copied().collect();
        if points.is_empty() {
            return None;
        }
        let length = points.windows(2).map(|w| w[0].dist(&w[1]).unwrap_or(0.0)).sum();
        let plan = crate::route::Plan { area: "its own steps", nodes: points.len(), marks: (0..points.len()).collect(), path: points.clone(), points, length, snap: 0.0 };
        Walk::on_plan(dest, pose, label, now, plan).ok()
    }
}
