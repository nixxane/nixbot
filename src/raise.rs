//! Raising fallen party members: the skill for it, whom to raise, walking into range and back.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use crate::{
    cmd::{self, Frame},
    nav::Product,
    party::{self, CorpseLine, PartySettings, RES_WINDOW},
    refs::{RefView, SkillRef},
    walk::{Follower, Ground, Next},
    wire::Pos,
    world::{cooldown_key, Kind, World},
};

/// The reach when the skill data gives no range (own).
pub const DEFAULT_RANGE: f32 = 150.0;
/// Taken off the range for drift (own).
pub const DRIFT: f32 = 5.0;
/// The action time when the data gives none (own), and the least.
pub const DEFAULT_ACTION: Duration = Duration::from_secs(6);
pub const MIN_ACTION: Duration = Duration::from_secs(1);
/// Held after the action time (own).
pub const AFTER_CAST: Duration = Duration::from_millis(500);
/// No other try this soon after a cast (own).
pub const CAST_GAP: Duration = Duration::from_millis(700);
/// Moves at least this far apart (own).
pub const MOVE_GAP: Duration = Duration::from_millis(900);
/// A leg of the trip may take this long (own)...
pub const LEG_MAX: Duration = Duration::from_secs(30);
/// ...and the character may stay within MOVED of where it last moved this long (own).
pub const STILL_MAX: Duration = Duration::from_secs(12);
pub const MOVED: f32 = 3.0;
/// Back within this of home, the hunt is free (own).
pub const HOME_NEAR: f32 = 12.0;
/// A member walked to in vain is not tried again for this long (own: the answer window and 30 s).
pub const REST: Duration = Duration::from_secs(RES_WINDOW.as_secs() + 30);

/// What raising members wants of the bot now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rescue {
    /// The hunt waits.
    pub hold: bool,
    pub order: Option<Order>,
    /// The way back failed, and why.
    pub gave_up: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Order {
    Walk(Pos),
    /// Select the corpse, then cast.
    Raise { gid: u32, select: Frame, skill: Frame },
}

/// What a step looks at.
pub struct View<'a> {
    pub w: &'a World,
    pub refs: &'a RefView,
    pub set: &'a PartySettings,
    /// The hunting spot: members are raised within the settings' radius of it.
    pub home: &'a Pos,
    pub nav: Option<&'a Product>,
    /// The character is casting.
    pub casting: bool,
    /// A skill may be sent now.
    pub may_cast: bool,
    pub now: Instant,
}

/// A walk to a corpse and back.
struct Trip {
    member: u32,
    name: String,
    /// The corpse's object.
    gid: u32,
    /// The hunting spot when the trip began.
    home: Pos,
    back: bool,
    started: Instant,
    /// Where the character last moved (by more than MOVED), and when.
    anchor: Pos,
    moved_at: Instant,
    follower: Follower,
    last_move: Option<Instant>,
}

impl Trip {
    fn fresh_clocks(&mut self, pose: &Pos, now: Instant) {
        self.started = now;
        self.anchor = *pose;
        self.moved_at = now;
        self.follower.reset();
    }
}

/// A rescue under way, and the members offered one.
#[derive(Default)]
pub struct Rescuer {
    trip: Option<Trip>,
    /// Members offered a raise, and when.
    offered: HashMap<u32, Instant>,
    /// Members walked to in vain, not tried until then.
    resting: HashMap<u32, Instant>,
    /// The hunt waits for the cast until then.
    cast_hold: Option<Instant>,
    last_cast: Option<Instant>,
    /// Reasons already in the log, by member and kind ("pressure", "line"): told once, and again only
    /// after the reason had ended.
    told: HashSet<(u32, &'static str)>,
}

/// Why a cast must wait. Only pressure goes to the log; the others are short and in the state line.
struct Blocked {
    pressure: bool,
    why: String,
}

/// The best raising skill learned: the highest mastery level, then rank, then id.
pub fn best_raise(w: &World, refs: &RefView) -> Option<(u32, SkillRef)> {
    w.combat
        .learned
        .iter()
        .filter_map(|id| refs.skill(*id).map(|s| (*id, s)))
        .filter(|(_, s)| s.target_required && s.targets & 128 != 0)
        .max_by_key(|(id, s)| (s.mastery_level, s.level, *id))
        .map(|(id, s)| (id, s.clone()))
}

/// How near the corpse the character must be to cast.
pub fn reach(s: &SkillRef) -> f32 {
    let range = if s.range > 0 { s.range as f32 } else { DEFAULT_RANGE };
    (range - DRIFT).max(1.0)
}

fn hold() -> Rescue {
    Rescue { hold: true, ..Default::default() }
}

impl Rescuer {
    /// Another order took the character (a walk, a return scroll, the town round).
    pub fn drop_it(&mut self) {
        self.trip = None;
        self.cast_hold = None;
    }

    /// A reason of this kind holds `member` back: a notice, the first time since it last ended.
    fn tell(&mut self, notices: &mut Vec<String>, member: u32, kind: &'static str, text: String) {
        if self.told.insert((member, kind)) {
            notices.push(text);
        }
    }

    /// The reason of this kind no longer holds `member` back.
    fn ended(&mut self, member: u32, kind: &'static str) {
        self.told.remove(&(member, kind));
    }

    /// Pressure is told in the log (once); the reason goes to the state line either way.
    fn held_back(&mut self, notices: &mut Vec<String>, member: u32, name: &str, b: Option<&Blocked>) {
        match b {
            Some(b) if b.pressure => self.tell(notices, member, "pressure", format!("not raising {name} while under pressure")),
            _ => self.ended(member, "pressure"),
        }
    }

    /// The next step; at most one order in it. `line` tells whose turn a corpse is; `message`: the one-line
    /// state; `notices`: lines for the log (the bot puts `resurrect: ` before them). No cast while
    /// `party::under_pressure`.
    pub fn step(&mut self, v: &View, line: &CorpseLine, message: &mut String, notices: &mut Vec<String>) -> Rescue {
        self.step_on(v, v.nav, line, message, notices)
    }

    /// `step` with any collision window for the walks (`v.nav` is not looked at).
    pub fn step_on<G: Ground + ?Sized>(&mut self, v: &View, ground: Option<&G>, line: &CorpseLine, message: &mut String, notices: &mut Vec<String>) -> Rescue {
        let (w, now) = (v.w, v.now);
        let down = |id: u32| w.social.members.iter().any(|m| m.id == id && m.status & 15 == 0);
        // Offers and rests are forgotten once the member is up again or has left.
        self.offered.retain(|id, _| down(*id));
        self.resting.retain(|id, t| down(*id) && now < *t);
        self.told.retain(|(id, _)| down(*id));

        if w.me.dead || w.combat.teleporting {
            self.drop_it();
            message.clear();
            return Rescue::default();
        }
        let skill = best_raise(w, v.refs);
        let Some((skill_id, skill)) = skill.filter(|_| v.set.auto_res) else {
            self.cast_hold = None;
            *message = if v.set.auto_res { "no raising skill learned".into() } else { String::new() };
            if let Some(t) = self.trip.take() {
                if !t.back {
                    self.offered.insert(t.member, now);
                }
                notices.push(format!("stopped the walk to {}: {}", t.name, if v.set.auto_res { "no raising skill learned" } else { "autoRes is off" }));
                return Rescue { order: Some(Order::Walk(w.me.pos)), ..Default::default() };
            }
            return Rescue::default();
        };
        let reach = reach(&skill);

        // After a cast: the action time, and as long as the character casts.
        if let Some(until) = self.cast_hold {
            if now < until || v.casting {
                // The trip's clocks start when the hold ends.
                if let Some(t) = &mut self.trip {
                    t.fresh_clocks(&w.me.pos, now);
                }
                *message = "casting the raise".into();
                return hold();
            }
            self.cast_hold = None;
            if let Some(t) = &mut self.trip {
                t.fresh_clocks(&w.me.pos, now);
            }
        }

        if self.trip.is_some() {
            if let Some(r) = self.trip_step(v, ground, skill_id, &skill, reach, message, notices) {
                return r;
            }
            // Home again: the same step looks for the next member.
        }

        // Whom to raise.
        let mut waits: Vec<String> = vec![];
        let mut pick = None;
        for m in &w.social.members {
            if m.id == 0 || m.name.is_empty() || m.name.eq_ignore_ascii_case(&w.me.name) || m.status & 15 != 0 {
                continue;
            }
            let corpse = w.ents.iter().find(|(_, e)| e.kind == Kind::Player && e.dead && e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&m.name)));
            let Some((gid, e)) = corpse else { continue };
            if v.home.dist(&e.pos).is_none_or(|d| d > v.set.res_radius) {
                continue;
            }
            if self.offered.get(&m.id).is_some_and(|t| now.saturating_duration_since(*t) < RES_WINDOW) || self.resting.contains_key(&m.id) {
                continue;
            }
            if let Some(n) = line.ahead(w, m.id, now) {
                waits.push(format!("waiting in line for {}: {n} ahead", m.name));
                self.tell(notices, m.id, "line", format!("waiting in line to raise {}", m.name));
                continue;
            }
            self.ended(m.id, "line");
            pick = Some((m.id, m.name.clone(), *gid, e.pos));
            break;
        }
        let Some((member, name, gid, corpse)) = pick else {
            match waits.into_iter().next() {
                Some(text) => *message = text,
                None => message.clear(),
            }
            return Rescue::default();
        };
        let blocked = self.blocked(v, skill_id, &skill);
        self.held_back(notices, member, &name, blocked.as_ref());
        if let Some(b) = blocked {
            *message = format!("{name} is down; not raising: {}", b.why);
            return Rescue::default();
        }
        let d = w.me.pos.dist(&corpse);
        if d.is_some_and(|d| d <= reach) {
            return self.cast(v, member, &name, gid, skill_id, &skill, message, notices);
        }
        let Some(d) = d else { return Rescue::default() };
        notices.push(format!("walking to {name}, {d:.0} away"));
        let mut t = Trip { member, name, gid, home: *v.home, back: false, started: now, anchor: w.me.pos, moved_at: now, follower: Follower::default(), last_move: None };
        t.fresh_clocks(&w.me.pos, now);
        self.trip = Some(t);
        // A trip just begun is under way: its step always answers.
        self.trip_step(v, ground, skill_id, &skill, reach, message, notices).unwrap_or_default()
    }

    /// Why a cast (or the start of a walk) must wait. Pressure first: it is the one worth knowing.
    fn blocked(&self, v: &View, skill_id: u32, skill: &SkillRef) -> Option<Blocked> {
        let (w, now) = (v.w, v.now);
        if let Some(why) = party::under_pressure(w, now) {
            return Some(Blocked { pressure: true, why });
        }
        let short = |why: String| Some(Blocked { pressure: false, why });
        if v.casting {
            return short("casting".into());
        }
        if !v.may_cast {
            return short("the cast gap".into());
        }
        if self.last_cast.is_some_and(|t| now.saturating_duration_since(t) < CAST_GAP) {
            return short("just cast".into());
        }
        if w.combat.ready_at.get(&cooldown_key(v.refs, skill_id)).is_some_and(|t| now < *t) {
            return short("the skill is cooling down".into());
        }
        let cost = skill.mp as u64 + skill.mp_percent as u64 * w.me.max_mp as u64 / 100;
        if (w.me.mp as u64) < cost {
            return short(format!("MP {} short of {cost}", w.me.mp));
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn cast(&mut self, v: &View, member: u32, name: &str, gid: u32, skill_id: u32, skill: &SkillRef, message: &mut String, notices: &mut Vec<String>) -> Rescue {
        let now = v.now;
        let action = if skill.action_ms > 0 { Duration::from_millis(skill.action_ms as u64) } else { DEFAULT_ACTION };
        self.cast_hold = Some(now + action.max(MIN_ACTION) + AFTER_CAST);
        self.last_cast = Some(now);
        self.offered.insert(member, now);
        notices.push(format!("raise offered to {name}"));
        *message = format!("raising {name}");
        Rescue { hold: true, order: Some(Order::Raise { gid, select: cmd::select(gid), skill: cmd::skill(skill_id, Some(gid)) }), gave_up: None }
    }

    #[allow(clippy::too_many_arguments)]
    /// None: home again, the trip is over and the step goes on.
    fn trip_step<G: Ground + ?Sized>(&mut self, v: &View, ground: Option<&G>, skill_id: u32, skill: &SkillRef, reach: f32, message: &mut String, notices: &mut Vec<String>) -> Option<Rescue> {
        let (w, now) = (v.w, v.now);
        let pose = w.me.pos;
        let mut t = self.trip.take().expect("a trip");
        if pose.dist(&t.anchor).is_some_and(|d| d > MOVED) {
            t.anchor = pose;
            t.moved_at = now;
        }
        let mut late = now.saturating_duration_since(t.started) > LEG_MAX;
        let mut still = now.saturating_duration_since(t.moved_at) > STILL_MAX;
        if !t.back {
            let member_down = w.social.members.iter().any(|m| m.id == t.member && m.status & 15 == 0);
            // Still that player's body: the object id may have been given to something else.
            let corpse = w.ents.get(&t.gid).filter(|e| e.kind == Kind::Player && e.dead && e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&t.name))).map(|e| e.pos);
            let in_radius = corpse.is_some_and(|c| t.home.dist(&c).is_some_and(|d| d <= v.set.res_radius));
            let why = if !member_down {
                Some(format!("{} is up or gone", t.name))
            } else if corpse.is_none() {
                Some(format!("{}'s corpse is out of view", t.name))
            } else if !in_radius {
                Some(format!("{}'s corpse lies outside the radius", t.name))
            } else if late || still {
                self.resting.insert(t.member, now + REST);
                Some(if late { format!("the walk to {} took over {} s", t.name, LEG_MAX.as_secs()) } else { format!("no headway toward {} for {} s", t.name, STILL_MAX.as_secs()) })
            } else {
                None
            };
            if let Some(why) = why {
                notices.push(format!("turned round: {why}"));
                t.back = true;
                // The way back has fresh clocks.
                t.fresh_clocks(&pose, now);
                late = false;
                still = false;
            } else {
                let corpse = corpse.unwrap();
                let d = pose.dist(&corpse);
                if d.is_some_and(|d| d <= reach) {
                    let blocked = self.blocked(v, skill_id, skill);
                    self.held_back(notices, t.member, &t.name, blocked.as_ref());
                    if let Some(b) = blocked {
                        *message = format!("at {}'s corpse; not raising: {}", t.name, b.why);
                        self.trip = Some(t);
                        return Some(hold());
                    }
                    let (member, name, gid) = (t.member, t.name.clone(), t.gid);
                    t.back = true;
                    self.trip = Some(t);
                    return Some(self.cast(v, member, &name, gid, skill_id, skill, message, notices));
                }
                *message = format!("walking to {}'s corpse", t.name);
                let arrival = (reach - 10.0).max(1.0);
                return Some(self.walk(t, ground, &corpse, arrival, v, message));
            }
        }
        // The way back.
        let home = t.home;
        match pose.dist(&home) {
            Some(d) if d <= HOME_NEAR => {
                notices.push("home again".into());
                message.clear();
                return None;
            }
            None => {
                message.clear();
                return Some(Rescue { gave_up: Some("the hunting spot is in another place".into()), ..Default::default() });
            }
            _ => {}
        }
        if late || still {
            message.clear();
            let why = if late { format!("the walk back took over {} s", LEG_MAX.as_secs()) } else { format!("no headway back for {} s", STILL_MAX.as_secs()) };
            return Some(Rescue { gave_up: Some(why), ..Default::default() });
        }
        *message = "walking back to the hunting spot".into();
        Some(self.walk(t, ground, &home, HOME_NEAR / 2.0, v, message))
    }

    /// One move toward `to`, or a wait.
    fn walk<G: Ground + ?Sized>(&mut self, mut t: Trip, ground: Option<&G>, to: &Pos, arrival: f32, v: &View, message: &mut String) -> Rescue {
        let now = v.now;
        let r = match ground {
            None => {
                *message = format!("{}; no collision data here", message);
                hold()
            }
            Some(_) if v.casting => hold(),
            Some(_) if t.last_move.is_some_and(|m| now.saturating_duration_since(m) < MOVE_GAP) => hold(),
            Some(g) => match t.follower.next_on(g, &v.w.me.pos, to, arrival, false, now) {
                Next::Point(p) => {
                    t.last_move = Some(now);
                    Rescue { hold: true, order: Some(Order::Walk(p)), gave_up: None }
                }
                Next::Waiting(why) => {
                    if let Some(why) = why {
                        *message = format!("{}; {why}", message);
                    }
                    hold()
                }
                Next::Error(why) => {
                    *message = format!("{}; {why}", message);
                    hold()
                }
            },
        };
        self.trip = Some(t);
        r
    }
}
