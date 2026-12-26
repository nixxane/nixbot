//! Lure: a tank pulls monsters to the party instead of hunting (profile `lure.*`, from the player's own config).
//!
//! It walks to each saved pull point in turn, taunts the monster nearest the point, walks back to the
//! hunting spot and holds a few seconds so the damage dealers take over, then goes to the next point.
//! On the way back with monsters it stops every few metres so they keep up. It never attacks. The
//! area taunt is cast whenever it is ready and a monster is near, except while holding at the spot.
//!
//! It takes the place of the fight and the walk home only (bot.rs `decide`): potions, buffs, heals,
//! town trips, deaths and the party run before it as for every character. Anything that held the
//! lure up for a while (a death, a town trip, the walk back to the spot) starts it afresh at the spot.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{
    bot::{Bot, Mode},
    cmd::{self, Frame},
    combat,
    nav::Product,
    refs::RefView,
    walk::{Follower, Ground, Next},
    wire::Pos,
    world::{Kind, World},
};

/// Within this of a pull point or the hunting spot is there (3 m).
pub const ARRIVAL: f32 = 30.0;
/// A pull point's taunt gives up after this long and walks back.
pub const TAUNT_FOR: Duration = Duration::from_secs(10);
/// One move order at most this often while walking (the game walks on between them).
pub const MOVE_EVERY: Duration = Duration::from_millis(900);
/// Strangers are counted within this of the character (30 m).
pub const PLAYERS_NEAR: f32 = 300.0;
/// Held up for longer than this (dead, in town, on the walk back to the spot), the lure starts
/// again from the spot: what it pulled before is gone or fought by then.
pub const RESTART_AFTER: Duration = Duration::from_secs(10);
/// A straight step when the collision map has no route yet (as the walk home takes).
const STEP: f32 = 400.0;

/// The lure settings (profile `lure`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LureSettings {
    pub enabled: bool,
    /// The pull points, A to Z.
    pub points: Vec<Pos>,
    /// The single-target and the area taunt: (id, group); any learned level of the group is used.
    pub taunt: Option<(u32, u32)>,
    pub area: Option<(u32, u32)>,
    /// Seconds held at the spot after bringing monsters back.
    pub hold_s: u64,
    /// On the way back with monsters: a pause of `pause_s` after every `pause_every_m` metres (0 = none).
    pub pause_every_m: u32,
    pub pause_s: u64,
    /// The search radius at a pull point (m).
    pub radius_m: u32,
    /// No new pull while this many monsters are in the training area (0 = off).
    pub stop_at: u32,
    /// Stop when this many other players are within 30 m (0 = off).
    pub stop_on_players: u32,
    /// Stop after this many completed pulls (0 = off).
    pub stop_after: u32,
    /// Below this HP % on the way out or at a point: straight back to the party (0 = off).
    pub return_hp_pct: u32,
}

impl LureSettings {
    pub fn from_profile(pr: &Value) -> Self {
        let l = &pr["lure"];
        let num = |k: &str| l[k].as_f64().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);
        let skill = |e: &Value| {
            let id = e["id"].as_u64().filter(|id| *id > 0)? as u32;
            Some((id, e["group"].as_u64().unwrap_or(0) as u32))
        };
        let points = l["points"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let (r, x, z) = (p["regionId"].as_u64()?, p["x"].as_f64()?, p["z"].as_f64()?);
                Some(Pos { region: r as u16, x: x as f32, y: p["y"].as_f64().unwrap_or(0.0) as f32, z: z as f32 })
            })
            .collect();
        // The browser bot's own fallbacks: a missing number is 0 (off), the radius 15 m.
        let radius = num("radius");
        LureSettings {
            enabled: l["enabled"].as_bool().unwrap_or(false),
            points,
            taunt: skill(&l["taunt"]),
            area: skill(&l["area"]),
            hold_s: num("holdS") as u64,
            pause_every_m: num("pauseEveryM") as u32,
            pause_s: num("pauseS") as u64,
            radius_m: if radius > 0.0 { radius as u32 } else { 15 },
            stop_at: num("stopAt") as u32,
            stop_on_players: num("stopOnPlayers") as u32,
            stop_after: num("stopAfter") as u32,
            return_hp_pct: num("returnHpPct") as u32,
        }
    }

    /// Luring instead of hunting: switched on with at least one pull point.
    pub fn on(&self) -> bool {
        self.enabled && !self.points.is_empty()
    }
}

/// Where the lure is in its round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Walking to the pull point.
    Out,
    /// At the point: taunting the monster nearest it.
    Taunt,
    /// Walking back to the hunting spot (with monsters when `pulled`).
    Back,
    /// At the spot, waiting while the party takes over.
    Hold,
}

/// The lure's state (Bot::lure).
#[derive(Debug, Clone)]
pub struct Lure {
    pub phase: Phase,
    /// The pull point in use; None before the first.
    pub index: Option<usize>,
    pub hold_until: Option<Instant>,
    pub phase_at: Option<Instant>,
    /// The monster chosen at the point.
    pub target: Option<u32>,
    /// Something was taunted this round (a hold at the spot follows).
    pub pulled: bool,
    /// Completed pulls this session.
    pub pulls: u32,
    /// The last move order, and the walk's route.
    sent_at: Option<Instant>,
    follower: Follower,
    /// Pauses on the way back: where this stretch began, until when it waits, halted already.
    leg_from: Option<Pos>,
    pause_until: Option<Instant>,
    halted: bool,
    /// Back on low HP: no pauses.
    pub hurry: bool,
    /// The last line logged (each said once).
    pub message: String,
    /// The last tick, and the pull points it ran with (a change starts again).
    last_tick: Option<Instant>,
    points: Vec<Pos>,
}

impl Default for Lure {
    fn default() -> Self {
        Lure {
            phase: Phase::Back,
            index: None,
            hold_until: None,
            phase_at: None,
            target: None,
            pulled: false,
            pulls: 0,
            sent_at: None,
            follower: Follower::default(),
            leg_from: None,
            pause_until: None,
            halted: false,
            hurry: false,
            message: String::new(),
            last_tick: None,
            points: vec![],
        }
    }
}

impl Lure {
    /// Every start begins at the hunting spot with no hold (nothing pulled yet); the next point is A.
    pub fn reset(&mut self) {
        self.enter(Phase::Back, None);
        self.index = None;
        self.pulled = false;
        self.pulls = 0;
    }

    fn enter(&mut self, phase: Phase, now: Option<Instant>) {
        self.phase = phase;
        self.phase_at = now;
        self.target = None;
        self.sent_at = None;
        self.follower.reset();
        self.leg_from = None;
        self.pause_until = None;
        self.hurry = false;
        self.halted = false;
    }
}

/// A pull point's letter (A to Z, then its number).
pub fn letter(i: usize) -> String {
    if i < 26 {
        ((b'A' + i as u8) as char).to_string()
    } else {
        format!("{}", i + 1)
    }
}

/// Log a line once (the same message again says nothing).
fn say(bot: &mut Bot, msg: String) {
    if bot.lure.message != msg {
        bot.event(format!("lure: {msg}"));
        bot.lure.message = msg;
    }
}

fn attackable(e: &crate::world::Entity) -> bool {
    e.kind == Kind::Monster && !e.dead && e.attack_flags & 0x10 != 0
}

/// The living monster nearest `from` within `radius`.
pub fn nearest(w: &World, from: &Pos, radius: f32) -> Option<u32> {
    w.ents
        .iter()
        .filter(|(_, e)| attackable(e))
        .filter_map(|(g, e)| Some((from.dist(&e.pos).filter(|d| *d <= radius)?, *g)))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, g)| g)
}

/// Living monsters inside the training area (the spot's radius): those pulled earlier, still fought.
pub fn at_spot(w: &World, center: &Pos, radius: f32) -> usize {
    w.ents.values().filter(|e| attackable(e) && center.dist(&e.pos).is_some_and(|d| d <= radius)).count()
}

/// Strangers within 30 m: party members and the character itself never count.
pub fn players_near(w: &World) -> usize {
    w.ents
        .iter()
        .filter(|(g, e)| e.kind == Kind::Player && **g != w.me.gid && !w.party_member(**g))
        .filter(|(_, e)| w.me.pos.dist(&e.pos).is_some_and(|d| d <= PLAYERS_NEAR))
        .count()
}

/// A taunt that can be cast now: learned (its best level), off cooldown, MP enough, not held back.
fn ready(bot: &Bot, w: &World, refs: &RefView, entry: Option<(u32, u32)>, target: Option<u32>, now: Instant) -> Option<u32> {
    let (id, group) = entry?;
    let (lid, _) = combat::pressable(bot, w, refs, id, group, true, now)?;
    (!combat::held_back(bot, lid, target, now)).then_some(lid)
}

fn skill_name(refs: &RefView, id: u32) -> String {
    refs.skill(id).map(|s| s.name.to_string()).unwrap_or_else(|| format!("skill {id}"))
}

/// What a step of a walk came to.
enum Walked {
    Arrived,
    /// On the way (a move order, or none this tick).
    Going(Option<Frame>),
    /// No walkable way: the lure stops.
    NoWay(String),
}

/// One step towards `to`: the collision map's route, or a straight step while it has none.
fn walk<G: Ground + ?Sized>(bot: &mut Bot, w: &World, nav: Option<&G>, to: &Pos, arrival: f32, now: Instant) -> Walked {
    if w.me.pos.dist(to).is_some_and(|d| d <= arrival) {
        return Walked::Arrived;
    }
    let routed = match nav.map(|n| bot.lure.follower.next_on(n, &w.me.pos, to, arrival, false, now)) {
        Some(Next::Point(p)) => Some(p),
        Some(Next::Error(e)) => return Walked::NoWay(e),
        Some(Next::Waiting(_)) | None => None,
    };
    let point = routed.unwrap_or_else(|| cmd::toward(&w.me.pos, to, STEP));
    if bot.lure.sent_at.is_some_and(|t| now.saturating_duration_since(t) < MOVE_EVERY) {
        return Walked::Going(None);
    }
    bot.lure.sent_at = Some(now);
    bot.move_id += 1;
    Walked::Going(Some(cmd::move_to(bot.move_id, point)))
}

/// Stand still where it is (once per wait).
fn halt(bot: &mut Bot, w: &World) -> Option<Frame> {
    if bot.lure.halted {
        return None;
    }
    bot.lure.halted = true;
    bot.move_id += 1;
    Some(cmd::move_to(bot.move_id, w.me.pos))
}

/// The lure's tick, in place of the fight and the walk home.
pub(crate) fn tick(bot: &mut Bot, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Vec<Frame> {
    tick_on(bot, w, refs, nav, now)
}

/// `tick` on any collision window.
pub(crate) fn tick_on<G: Ground + ?Sized>(bot: &mut Bot, w: &World, refs: &RefView, nav: Option<&G>, now: Instant) -> Vec<Frame> {
    let c = bot.profile.lure.clone();
    let home = bot.center;
    bot.target = None;
    // A fresh start: the first tick, new pull points, or held up for a while by something else.
    let stale = bot.lure.last_tick.is_none_or(|t| now.saturating_duration_since(t) > RESTART_AFTER);
    if stale || bot.lure.points != c.points {
        let first = bot.lure.last_tick.is_none() || bot.lure.points != c.points;
        bot.lure.reset();
        bot.lure.points = c.points.clone();
        bot.lure.message.clear();
        let what = if first { "luring instead of hunting" } else { "starting again from the hunting spot" };
        say(bot, format!("{what} ({} pull points)", c.points.len()));
    }
    bot.lure.last_tick = Some(now);
    // Far from the spot (back from town, revived elsewhere): the walk back to it, as the hunt has.
    let radius = bot.profile.radius;
    let far = (radius * 2.0).max(radius + crate::trips::FAR_MARGIN);
    if w.me.pos.dist(&home).is_none_or(|d| d > far) {
        bot.lure.reset();
        return crate::trips::home_step_on(bot, w, nav, now).into_iter().collect();
    }
    // Pulling monsters onto strangers is what gets a lure reported: with the switches on it stops
    // when other players come within 30 m, and after a chosen number of completed pulls.
    if c.stop_on_players > 0 {
        let n = players_near(w);
        if n >= c.stop_on_players as usize {
            bot.park(&format!("lure: {n} players within 30 m; lure stopped"));
            return vec![];
        }
    }
    if c.stop_after > 0 && bot.lure.pulls >= c.stop_after {
        bot.park(&format!("lure: {} pulls done; lure stopped", c.stop_after));
        return vec![];
    }
    let point = bot.lure.index.and_then(|i| c.points.get(i).copied());
    if point.is_none() && matches!(bot.lure.phase, Phase::Out | Phase::Taunt) {
        bot.lure.reset();
    }
    let awaited = combat::awaited(bot, w, now);
    let search = c.radius_m as f32 * 10.0;
    // The area taunt: whenever it is ready and a monster is near, except while holding at the spot.
    if bot.lure.phase != Phase::Hold && !awaited {
        if let Some(lid) = ready(bot, w, refs, c.area, None, now) {
            if let Some(near) = nearest(w, &w.me.pos, search) {
                let sk = refs.skill(lid);
                let target = sk.is_some_and(|s| s.target_required).then_some(near);
                let mut out = vec![];
                if target.is_some() && bot.selected != Some(near) {
                    out.push(cmd::select(near));
                    bot.selected = Some(near);
                }
                bot.press(lid, target.unwrap_or(0), sk.map(|s| s.action_ms).unwrap_or(0), now);
                if bot.lure.phase != Phase::Back {
                    bot.lure.pulled = true;
                }
                let n = w.ents.values().filter(|e| attackable(e) && w.me.pos.dist(&e.pos).is_some_and(|d| d <= search)).count();
                bot.event(format!("lure: area taunt {} ({n} monsters within {} m)", skill_name(refs, lid), c.radius_m));
                out.push(cmd::skill(lid, target));
                return out;
            }
        }
    }
    let pct = (w.me.hp as u64 * 100).checked_div(w.me.max_hp as u64).unwrap_or(100);
    if matches!(bot.lure.phase, Phase::Out | Phase::Taunt) && pct < c.return_hp_pct as u64 {
        bot.lure.enter(Phase::Back, Some(now));
        bot.lure.hurry = true;
        say(bot, format!("HP {pct}% below {}%: back to the party", c.return_hp_pct));
    }
    let point = bot.lure.index.and_then(|i| c.points.get(i).copied());
    let name = bot.lure.index.map(letter).unwrap_or_default();
    match (bot.lure.phase, point) {
        (Phase::Out, Some(point)) => {
            if c.stop_at > 0 {
                let n = at_spot(w, &home, radius);
                if n >= c.stop_at as usize {
                    say(bot, format!("{n} monsters at the spot (stop at {}); waiting before the next pull", c.stop_at));
                    return halt(bot, w).into_iter().collect();
                }
            }
            bot.lure.halted = false;
            let total = c.points.len();
            let i = bot.lure.index.unwrap_or(0);
            say(bot, format!("walking to point {name} ({} of {total})", i + 1));
            match walk(bot, w, nav, &point, ARRIVAL, now) {
                Walked::Arrived => {
                    bot.lure.enter(Phase::Taunt, Some(now));
                    say(bot, format!("at point {name}: looking for a monster within {} m", c.radius_m));
                    vec![]
                }
                Walked::Going(f) => f.into_iter().collect(),
                Walked::NoWay(e) => {
                    bot.park(&format!("lure: no way to point {name} ({e})"));
                    vec![]
                }
            }
        }
        (Phase::Taunt, Some(point)) => taunt(bot, w, refs, nav, &c, &point, &name, awaited, now),
        (Phase::Back, _) => {
            if let Some(f) = pause(bot, w, &c, &home, now) {
                return f;
            }
            let msg = if bot.lure.hurry {
                "low HP: back to the party".to_string()
            } else if bot.lure.pulled {
                "bringing monsters back to the party".to_string()
            } else {
                "walking back to the hunting spot".to_string()
            };
            say(bot, msg);
            match walk(bot, w, nav, &home, ARRIVAL, now) {
                Walked::Arrived if !bot.lure.pulled => next(bot, &c, now),
                Walked::Arrived => {
                    bot.lure.enter(Phase::Hold, Some(now));
                    bot.lure.hold_until = Some(now + Duration::from_secs(c.hold_s));
                    say(bot, format!("holding {} s while the party takes over", c.hold_s));
                    hold(bot, &c, now)
                }
                Walked::Going(f) => f.into_iter().collect(),
                Walked::NoWay(e) => {
                    bot.park(&format!("lure: no way back to the hunting spot ({e})"));
                    vec![]
                }
            }
        }
        (Phase::Hold, _) => hold(bot, &c, now),
        // No such point (the list changed under way): from the spot again.
        (_, None) => {
            bot.lure.reset();
            vec![]
        }
    }
}

fn hold(bot: &mut Bot, c: &LureSettings, now: Instant) -> Vec<Frame> {
    if bot.lure.hold_until.is_none_or(|t| now >= t) {
        return next(bot, c, now);
    }
    vec![]
}

/// The next pull point (a completed pull counts).
fn next(bot: &mut Bot, c: &LureSettings, now: Instant) -> Vec<Frame> {
    if bot.lure.pulled {
        bot.lure.pulls += 1;
        let n = bot.lure.pulls;
        bot.event(format!("lure: pull {n} done"));
    }
    let len = c.points.len().max(1);
    bot.lure.index = Some(bot.lure.index.map_or(0, |i| (i + 1) % len));
    bot.lure.pulled = false;
    bot.lure.enter(Phase::Out, Some(now));
    let i = bot.lure.index.unwrap_or(0);
    say(bot, format!("walking to point {} ({} of {})", letter(i), i + 1, c.points.len()));
    vec![]
}

/// Bringing monsters back: stand still for a few seconds after every stretch so they keep up. Not
/// when hurrying back on low HP. Some(frames): waiting.
fn pause(bot: &mut Bot, w: &World, c: &LureSettings, home: &Pos, now: Instant) -> Option<Vec<Frame>> {
    let every = c.pause_every_m as f32 * 10.0;
    if !bot.lure.pulled || bot.lure.hurry || every <= 0.0 || c.pause_s == 0 {
        return None;
    }
    if bot.lure.pause_until.is_some_and(|t| now < t) {
        return Some(halt(bot, w).into_iter().collect());
    }
    let here = w.me.pos;
    let from = *bot.lure.leg_from.get_or_insert(here);
    if home.dist(&here).is_none_or(|d| d <= ARRIVAL) || from.dist(&here).is_some_and(|d| d < every) {
        return None;
    }
    bot.lure.leg_from = Some(here);
    bot.lure.pause_until = Some(now + Duration::from_secs(c.pause_s));
    bot.lure.halted = false;
    bot.lure.sent_at = None;
    say(bot, format!("waiting {} s for the monsters to follow", c.pause_s));
    Some(halt(bot, w).into_iter().collect())
}

/// At a pull point: the monster nearest it, walked up to within the taunt's range, selected and
/// taunted; then back to the spot. Nothing there, no taunt skill, or no taunt within TAUNT_FOR: back
/// without a pull. The walk into range is the character's own: a run-up the server leads would be
/// cut short by the walk back right after the press.
#[allow(clippy::too_many_arguments)]
fn taunt<G: Ground + ?Sized>(bot: &mut Bot, w: &World, refs: &RefView, nav: Option<&G>, c: &LureSettings, point: &Pos, name: &str, awaited: bool, now: Instant) -> Vec<Frame> {
    let learned = c.taunt.and_then(|(id, group)| bot.learned(w, refs, id, group));
    if learned.is_none() {
        say(bot, format!("no single-target taunt learned; back from point {name}"));
        bot.lure.enter(Phase::Back, Some(now));
        return vec![];
    }
    if bot.lure.phase_at.is_some_and(|t| now.saturating_duration_since(t) > TAUNT_FOR) {
        say(bot, format!("no taunt at point {name} within {} s; back to the spot", TAUNT_FOR.as_secs()));
        bot.lure.enter(Phase::Back, Some(now));
        return vec![];
    }
    let kept = bot.lure.target.filter(|g| w.ents.get(g).is_some_and(attackable));
    let g = match kept {
        Some(g) => g,
        None => match nearest(w, point, c.radius_m as f32 * 10.0) {
            Some(g) => {
                bot.lure.target = Some(g);
                g
            }
            None => {
                say(bot, format!("no monster at point {name}; back to the spot"));
                bot.lure.enter(Phase::Back, Some(now));
                return vec![];
            }
        },
    };
    let mob = bot.name(w, refs, g);
    // In range: the skill's own (0 = weapon reach: 15 m, as the browser bot takes), less half a metre.
    let range = learned.and_then(|l| refs.skill(l)).map(|s| s.range).filter(|r| *r > 0).unwrap_or(150).saturating_sub(5).max(10) as f32;
    let Some(pos) = w.ents.get(&g).map(|e| e.pos) else { return vec![] };
    if w.me.pos.dist(&pos).is_none_or(|d| d > range) {
        say(bot, format!("at point {name}: walking up to {mob}"));
        return match walk(bot, w, nav, &pos, range, now) {
            Walked::Going(f) => f.into_iter().collect(),
            Walked::Arrived => vec![],
            // No way to this one: another, or back once TAUNT_FOR is over.
            Walked::NoWay(_) => {
                bot.lure.target = None;
                vec![]
            }
        };
    }
    if awaited {
        return vec![];
    }
    let Some(lid) = ready(bot, w, refs, c.taunt, Some(g), now) else {
        say(bot, format!("at point {name}: waiting for the taunt to be ready ({mob})"));
        return vec![];
    };
    let mut out = vec![];
    if bot.selected != Some(g) {
        out.push(cmd::select(g));
        bot.selected = Some(g);
    }
    let sk = refs.skill(lid);
    let target = sk.is_some_and(|s| s.target_required).then_some(g);
    bot.press(lid, g, sk.map(|s| s.action_ms).unwrap_or(0), now);
    out.push(cmd::skill(lid, target));
    bot.lure.pulled = true;
    bot.lure.enter(Phase::Back, Some(now));
    bot.event(format!("lure: taunted {mob} ({g:#x}) at point {name} with {}", skill_name(refs, lid)));
    out
}

/// The lure runs in place of the fight: switched on, hunting, not parked.
pub(crate) fn active(bot: &Bot) -> bool {
    bot.profile.lure.on() && bot.mode == Mode::Hunting
}
