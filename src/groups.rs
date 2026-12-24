//! Leveling parties: the leveling characters of this process form parties of similar level, and each party hunts at its leader's spot.
//!
//! - Every leveling character's bot reports itself every few seconds (`report`): name, level, home
//!   town, alive, its spot, and whether it opts in. A report not refreshed for REPORT_TTL no longer
//!   counts (a session that ended without `forget`), as leveling.rs's spot registry.
//! - Opting in: leveling on and `party.levelGroups` (default true), level MIN_LEVEL or more (the
//!   party board lists nobody under level 5), and no `party.joinMain`. A main named in
//!   `party.joinMain` wins over the plan: the characters joining it and the main itself (named by
//!   any character's report) keep their own party settings, so a party of 8 the player set up is
//!   never split into leveling groups.
//! - The plan (`regroup`) is recomputed at most every REPLAN, the first one REPLAN after the first
//!   report so that a fleet starting together is seen whole. Per home town, by level (then name):
//!   groups of at most GROUP_MAX (8; GROUP_MAX_LEVELING (4) below GROUP_SMALL_BELOW) whose levels are at most LEVEL_GAP apart. Groups are stable: a group
//!   keeps its members while they still fit (the same town, within LEVEL_GAP around its leader); a
//!   member that no longer fits joins a fitting group or starts a new one. A group of one plays alone.
//! - The leader is the highest member when the group forms and stays the leader while it is in the
//!   group; one gone (no report for REPORT_TTL) hands over to the next highest.
//! - The leader picks spots for the group's lowest level and publishes its spot; members hunt
//!   there. A member's empty-spot or death skip is a flag for the leader (`flag`, `take_flag`).
//! - Leaders wait for the partner (else the group moves just as it arrives): each report says whether the
//!   character is at its spot (`arrived`); a member alive, on the leader's spot and not there yet
//!   is in View::away, and the leader keeps its spot while one is, for up to LEADER_WAIT after
//!   its last move (bot.rs), unless its own death skip, a blocked or an unreachable spot forces it.
//! - Carry groups: with opted-in carriers (level CARRIER_MIN
//!   or more) and carried candidates (CARRY_LOW..=CARRY_HIGH) of one town, each carrier takes up to
//!   CARRY_MAX carried, LEVEL_GAP aside, before the pairs are made of everyone else. The OpenSRO
//!   server's reward_group.go gives an exp-share member its level/sum share (floored at 1/N)
//!   without attacking, alive and within 1000 of the top damager, plus 15/30/45% for monsters
//!   5/7/9+ levels above it; loot and gold go to the top damager. So the carrier hunts at its own
//!   level's spot (the group's spot level is the carrier's) and the carried stand off (bot.rs).
//!   Carry groups are kept as the pairs are: the carrier and its carried stay while they still
//!   qualify (a carried member at CARRY_HIGH + 1 is back in the pairs at the next plan); new
//!   candidates go to the carrier with the fewest carried. With no carrier, the plan is the pairs'.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use crate::{leveling::Pick, party::PartySettings, wire::Pos};

/// The most members of a group.
pub const GROUP_MAX: usize = 8;
/// While leveling (a group whose highest member is under GROUP_SMALL_BELOW), at most this many: low
/// level spots hold a handful of monsters, and larger parties stand waiting for them.
pub const GROUP_MAX_LEVELING: usize = 4;
/// The level from which groups hold GROUP_MAX again (the Wing farm parties).
pub const GROUP_SMALL_BELOW: u8 = 60;

/// The most members of a group whose highest member has this level.
pub fn group_max(highest: u8) -> usize {
    if highest < GROUP_SMALL_BELOW {
        GROUP_MAX_LEVELING
    } else {
        GROUP_MAX
    }
}
/// Party board titles (View::title): short philosophical quotes.
pub const TITLES: &[&str] = &[
    "Amor fati",
    "Memento mori",
    "This too shall pass",
    "Know thyself",
    "The obstacle is the way",
    "No man steps in the same river twice",
    "I think, therefore I am",
    "The unexamined life is not worth living",
    "Become who you are",
    "Nothing in excess",
    "All is flux",
    "Carpe diem",
];
pub const LEVEL_GAP: u8 = 5;
pub const REPLAN: Duration = Duration::from_secs(30);
pub const REPORT_TTL: Duration = Duration::from_secs(120);
/// Carry groups (module notes): carriers from this level, carried from CARRY_LOW to CARRY_HIGH,
/// at most CARRY_MAX carried per carrier.
pub const CARRIER_MIN: u8 = 87;
/// Carry groups are off: carried characters may die on the road to the carrier's spot.
pub static CARRY_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Carry groups on or off for this process (tests turn them on).
pub fn set_carry(on: bool) {
    CARRY_ON.store(on, std::sync::atomic::Ordering::Relaxed);
}
pub const CARRY_LOW: u8 = 75;
pub const CARRY_HIGH: u8 = 84;
pub const CARRY_MAX: usize = 2;
/// How often each bot reports (bot.rs).
pub const REPORT_EVERY: Duration = Duration::from_secs(3);
/// The party board refuses a listing under level 5 (party.rs recruit).
pub const MIN_LEVEL: u8 = 5;
/// A member's flag on the leader's spot counts this long.
pub const FLAG_TTL: Duration = Duration::from_secs(600);
/// A leader keeps its spot while a member walks there for at most this long after its last move
/// (module notes).
pub const LEADER_WAIT: Duration = Duration::from_secs(180);

/// One character's report.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub name: String,
    pub level: u8,
    /// The home (return point) town key; None outside any town's reach.
    pub town: Option<String>,
    pub alive: bool,
    /// Leveling on and `party.levelGroups` on.
    pub wants: bool,
    /// `party.joinMain` with this main's name.
    pub main: Option<String>,
    /// The spot in use (only the leader's is read).
    pub spot: Option<Pick>,
    /// At that spot: set on arriving ("arrived at the hunting spot", "attacked near the hunting
    /// spot; fighting"), cleared on leaving (bot.rs).
    pub arrived: bool,
}

/// One planned group: its town, its leader, its members (the leader among them).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub town: String,
    pub leader: String,
    pub members: Vec<String>,
    /// A carry group: the leader is the carrier, the others are carried (module notes).
    pub carry: bool,
}

/// A character the plan places.
#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub name: String,
    pub level: u8,
    pub town: String,
}

fn by_level(a: &&Person, b: &&Person) -> std::cmp::Ordering {
    b.level.cmp(&a.level).then_with(|| a.name.cmp(&b.name))
}

fn fits(members: &[&Person], p: &Person) -> bool {
    let hi = members.iter().map(|m| m.level).chain([p.level]).max().unwrap_or(0);
    let lo = members.iter().map(|m| m.level).chain([p.level]).min().unwrap_or(0);
    hi - lo <= LEVEL_GAP
}

/// The plan: carry groups first (`carry_plan`), then `prev` kept where it still fits and everyone
/// else placed greedily (see the module notes). Deterministic for the same input in any order.
pub fn regroup(prev: &[Group], people: &[Person]) -> Vec<Group> {
    regroup_with(prev, people, CARRY_ON.load(std::sync::atomic::Ordering::Relaxed))
}

/// `regroup` with carry groups on or off (tests run both).
pub fn regroup_with(prev: &[Group], people: &[Person], carry: bool) -> Vec<Group> {
    let mut out = if carry { carry_plan(prev, people) } else { vec![] };
    let placed: HashSet<&str> = out.iter().flat_map(|g| g.members.iter().map(String::as_str)).collect();
    let rest: Vec<Person> = people.iter().filter(|p| !placed.contains(p.name.as_str())).cloned().collect();
    let pairs: Vec<Group> = prev.iter().filter(|g| !g.carry).cloned().collect();
    out.extend(pairs_plan(&pairs, &rest));
    out
}

fn carrier(p: &Person) -> bool {
    p.level >= CARRIER_MIN
}

fn carried(p: &Person) -> bool {
    (CARRY_LOW..=CARRY_HIGH).contains(&p.level)
}

/// The carry groups (module notes): `prev`'s kept while the carrier and its carried still qualify,
/// then each candidate not carried to the carrier of its town with the fewest carried (then the
/// earlier group, kept ones first, new carriers highest first). Candidates outside any old pair
/// go first, so a pair is broken only when a carrier has room left. A carrier with nobody to carry
/// is no carry group.
fn carry_plan(prev: &[Group], people: &[Person]) -> Vec<Group> {
    let by: HashMap<&str, &Person> = people.iter().map(|p| (p.name.as_str(), p)).collect();
    let mut placed: HashSet<&str> = HashSet::new();
    let mut groups: Vec<(&Person, Vec<&Person>)> = vec![];
    for g in prev.iter().filter(|g| g.carry) {
        let Some(lead) = by.get(g.leader.as_str()).copied().filter(|l| carrier(l) && l.town == g.town && !placed.contains(l.name.as_str())) else { continue };
        let mut ms: Vec<&Person> = g
            .members
            .iter()
            .filter(|n| **n != g.leader)
            .filter_map(|n| by.get(n.as_str()).copied())
            .filter(|p| carried(p) && p.town == g.town && !placed.contains(p.name.as_str()))
            .collect();
        ms.sort_by(by_level);
        ms.dedup_by(|a, b| a.name == b.name);
        ms.truncate(CARRY_MAX);
        if ms.is_empty() {
            continue;
        }
        placed.insert(lead.name.as_str());
        for m in &ms {
            placed.insert(m.name.as_str());
        }
        groups.push((lead, ms));
    }
    let mut free: Vec<&Person> = people.iter().filter(|p| carrier(p) && !placed.contains(p.name.as_str())).collect();
    free.sort_by(by_level);
    free.dedup_by(|a, b| a.name == b.name);
    let paired: HashSet<&str> = prev.iter().filter(|g| !g.carry && g.members.len() >= 2).flat_map(|g| g.members.iter().map(String::as_str)).collect();
    let mut cands: Vec<&Person> = people.iter().filter(|p| carried(p) && !placed.contains(p.name.as_str())).collect();
    cands.sort_by(|a, b| paired.contains(a.name.as_str()).cmp(&paired.contains(b.name.as_str())).then_with(|| by_level(a, b)));
    cands.dedup_by(|a, b| a.name == b.name);
    groups.extend(free.into_iter().map(|c| (c, vec![])));
    for p in cands {
        let fit = groups.iter().enumerate().filter(|(_, (l, ms))| l.town == p.town && ms.len() < CARRY_MAX).min_by_key(|(i, (_, ms))| (ms.len(), *i)).map(|(i, _)| i);
        if let Some(i) = fit {
            groups[i].1.push(p);
        }
    }
    groups
        .into_iter()
        .filter(|(_, ms)| !ms.is_empty())
        .map(|(lead, mut ms)| {
            ms.sort_by(by_level);
            Group { town: lead.town.clone(), leader: lead.name.clone(), members: std::iter::once(lead).chain(ms).map(|p| p.name.clone()).collect(), carry: true }
        })
        .collect()
}

/// The pairs (the plan before carry groups): `prev` kept where it still fits, everyone else
/// placed greedily.
fn pairs_plan(prev: &[Group], people: &[Person]) -> Vec<Group> {
    // The size a group may reach with `p` in it: by its highest member then.
    let cap = |ms: &[&Person], p: &Person| group_max(ms.iter().map(|m| m.level).chain([p.level]).max().unwrap_or(0));
    let by: HashMap<&str, &Person> = people.iter().map(|p| (p.name.as_str(), p)).collect();
    let mut placed: HashSet<&str> = HashSet::new();
    // (town, leader, members)
    let mut groups: Vec<(String, String, Vec<&Person>)> = vec![];
    for g in prev {
        let mut ms: Vec<&Person> = g.members.iter().filter_map(|n| by.get(n.as_str()).copied()).filter(|p| p.town == g.town && !placed.contains(p.name.as_str())).collect();
        if ms.is_empty() {
            continue;
        }
        ms.sort_by(by_level);
        ms.dedup_by(|a, b| a.name == b.name);
        let leader = ms.iter().find(|p| p.name == g.leader).copied().unwrap_or(ms[0]);
        // The LEVEL_GAP window around the leader that keeps the most members (then the higher one).
        let lo = (leader.level.saturating_sub(LEVEL_GAP)..=leader.level)
            .map(|lo| (ms.iter().filter(|p| p.level >= lo && p.level <= lo.saturating_add(LEVEL_GAP)).count(), lo))
            .max()
            .map(|(_, lo)| lo)
            .unwrap_or(leader.level);
        ms.retain(|p| p.level >= lo && p.level <= lo.saturating_add(LEVEL_GAP));
        let max = group_max(ms.iter().map(|p| p.level).max().unwrap_or(0));
        if ms.len() > max {
            let others: Vec<&Person> = ms.iter().copied().filter(|p| p.name != leader.name).take(max - 1).collect();
            ms = std::iter::once(leader).chain(others).collect();
            ms.sort_by(by_level);
        }
        // A group of one is no group: its member is placed again below.
        if ms.len() < 2 {
            continue;
        }
        for p in &ms {
            placed.insert(p.name.as_str());
        }
        groups.push((g.town.clone(), leader.name.clone(), ms));
    }
    let kept = groups.len();
    let mut pool: Vec<&Person> = people.iter().filter(|p| !placed.contains(p.name.as_str())).collect();
    pool.sort_by(by_level);
    pool.dedup_by(|a, b| a.name == b.name);
    for p in pool {
        // A kept group it fits (the largest, then the earliest), else the last new group of its
        // town it fits (the pool is sorted down, so that group's first is its highest), else a new one.
        let fit = groups[..kept]
            .iter()
            .enumerate()
            .filter(|(_, (t, _, ms))| *t == p.town && ms.len() < cap(ms, p) && fits(ms, p))
            .max_by_key(|(i, (_, _, ms))| (ms.len(), std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
            .or_else(|| (kept..groups.len()).rev().find(|&i| groups[i].0 == p.town).filter(|&i| groups[i].2.len() < cap(&groups[i].2, p) && fits(&groups[i].2, p)));
        match fit {
            Some(i) => groups[i].2.push(p),
            None => groups.push((p.town.clone(), p.name.clone(), vec![p])),
        }
    }
    groups
        .into_iter()
        .map(|(town, leader, mut ms)| {
            ms.sort_by(by_level);
            Group { town, leader, members: ms.into_iter().map(|p| p.name.clone()).collect(), carry: false }
        })
        .collect()
}

/// A character's place in the plan, with the group's current levels.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub leader: String,
    /// The members with a live report, the leader among them, highest first.
    pub members: Vec<String>,
    pub lead: bool,
    /// The lowest and highest level among `members` now.
    pub min: u8,
    pub max: u8,
    /// The leader's spot (from its last report).
    pub leader_spot: Option<Pick>,
    /// A carry group (module notes): the leader carries, the others are carried.
    pub carry: bool,
    /// The members (never the leader) alive, on the leader's spot and not there yet: walking to it.
    pub away: Vec<String>,
}

impl View {
    /// A group of one: no party.
    pub fn solo(&self) -> bool {
        self.members.len() < 2
    }

    /// A short philosophical quote, the same for a leader every time. At most 50 characters (party board title).
    pub fn title(&self) -> String {
        let h = self.leader.to_lowercase().bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
        TITLES[h as usize % TITLES.len()].to_string()
    }

    /// A carry group's carried member (bot.rs: no attacks, no loot, a standoff from the carrier).
    pub fn carried(&self) -> bool {
        self.carry && !self.lead && !self.solo()
    }

    /// The party settings the plan gives this character, from the profile's (`base`: resurrection
    /// settings kept). `plan` changes when the character's place changes (party.rs starts its
    /// application count afresh).
    pub fn settings(&self, base: &PartySettings, plan: u64) -> PartySettings {
        let mut s = PartySettings {
            join_main: false,
            main_name: String::new(),
            auto_recruit: false,
            auto_accept: false,
            accept_names: vec![],
            invite: false,
            invite_names: vec![],
            title: String::new(),
            purpose: 0,
            exp_share: false,
            item_share: false,
            solo: false,
            need_exp_share: false,
            plan,
            ..base.clone()
        };
        if self.solo() {
            s.solo = true;
        } else if self.lead {
            s.auto_recruit = true;
            s.auto_accept = true;
            s.accept_names = self.members.iter().filter(|m| **m != self.leader).map(|m| m.to_lowercase()).collect();
            s.exp_share = true;
            s.item_share = false;
            s.title = self.title();
            // The listing's range admits every level that fits the group (a member levels up
            // before it applies; the accept list keeps everyone else out).
            s.min = self.max.saturating_sub(LEVEL_GAP).max(1);
            s.max = self.min.saturating_add(LEVEL_GAP).min(90);
            if self.carry {
                // A carry group spans more than LEVEL_GAP: every carried level up to the top.
                // Exp share is what carries them (reward_group.go): a party without it is left
                // and formed again (party.rs need_exp_share).
                s.min = self.min.min(CARRY_LOW).max(1);
                s.max = 90;
                s.need_exp_share = true;
            }
        } else {
            s.join_main = true;
            s.main_name = self.leader.clone();
        }
        s
    }
}

#[derive(Debug, Default)]
pub struct Planner {
    entries: HashMap<String, (Report, Instant)>,
    groups: Vec<Group>,
    first: Option<Instant>,
    planned: Option<Instant>,
    /// Spot key → (member, why, when): a member's skip for its leader.
    flags: HashMap<String, (String, String, Instant)>,
}

impl Planner {
    pub fn report(&mut self, r: Report, now: Instant) {
        self.first.get_or_insert(now);
        self.entries.insert(r.name.clone(), (r, now));
    }

    pub fn forget(&mut self, name: &str) {
        self.entries.remove(name);
    }

    fn live(&self, name: &str, now: Instant) -> Option<&Report> {
        self.entries.get(name).filter(|(_, t)| now.saturating_duration_since(*t) < REPORT_TTL).map(|(r, _)| r)
    }

    /// The opted-in characters with a live report (module notes).
    pub fn people(&self, now: Instant) -> Vec<Person> {
        let named_main = |n: &str| self.entries.values().any(|(r, t)| now.saturating_duration_since(*t) < REPORT_TTL && r.main.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(n)));
        let mut out: Vec<Person> = self
            .entries
            .values()
            .filter(|(_, t)| now.saturating_duration_since(*t) < REPORT_TTL)
            .map(|(r, _)| r)
            .filter(|r| r.wants && r.main.is_none() && r.level >= MIN_LEVEL && !named_main(&r.name))
            .filter_map(|r| Some(Person { name: r.name.clone(), level: r.level, town: r.town.clone()? }))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// The plan, recomputed when due.
    pub fn plan(&mut self, now: Instant) -> &[Group] {
        let due = match self.planned {
            Some(t) => now.saturating_duration_since(t) >= REPLAN,
            None => self.first.is_some_and(|f| now.saturating_duration_since(f) >= REPLAN),
        };
        if due {
            self.entries.retain(|_, (_, t)| now.saturating_duration_since(*t) < REPORT_TTL);
            let people = self.people(now);
            self.groups = regroup(&self.groups, &people);
            self.planned = Some(now);
            self.flags.retain(|_, (_, _, t)| now.saturating_duration_since(*t) < FLAG_TTL);
        }
        &self.groups
    }

    /// The character's place in the plan: None while not planned (not opted in, not yet planned, or
    /// its home town no longer the group's).
    pub fn view(&mut self, name: &str, now: Instant) -> Option<View> {
        self.plan(now);
        let opted = self.people(now).into_iter().find(|p| p.name == name)?;
        let g = self.groups.iter().find(|g| g.members.iter().any(|m| m == name))?;
        if g.town != opted.town {
            return None;
        }
        let mut sorted: Vec<(String, u8)> = g.members.iter().filter_map(|m| self.live(m, now).map(|r| (m.clone(), r.level))).collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let min = sorted.iter().map(|m| m.1).min().unwrap_or(opted.level);
        let max = sorted.iter().map(|m| m.1).max().unwrap_or(opted.level);
        let leader_spot = self.live(&g.leader, now).and_then(|r| r.spot.clone());
        let away = match &leader_spot {
            Some(ls) => sorted
                .iter()
                .filter(|(m, _)| *m != g.leader)
                .filter(|(m, _)| self.live(m, now).is_some_and(|r| r.alive && !r.arrived && r.spot.as_ref().is_some_and(|s| s.key == ls.key)))
                .map(|(m, _)| m.clone())
                .collect(),
            None => vec![],
        };
        Some(View {
            leader: g.leader.clone(),
            members: sorted.into_iter().map(|m| m.0).collect(),
            lead: g.leader == name,
            min,
            max,
            leader_spot,
            carry: g.carry,
            away,
        })
    }

    /// A member passes over the leader's spot (`why`: no monsters, deaths).
    pub fn flag(&mut self, member: &str, key: &str, why: &str, now: Instant) {
        self.flags.insert(key.to_string(), (member.to_string(), why.to_string(), now));
    }

    /// The leader's spot flagged by one of its members: (member, why), and the flag is gone.
    pub fn take_flag(&mut self, leader: &str, key: &str, now: Instant) -> Option<(String, String)> {
        let (member, _, at) = self.flags.get(key)?;
        if now.saturating_duration_since(*at) >= FLAG_TTL {
            self.flags.remove(key);
            return None;
        }
        let ours = self.groups.iter().any(|g| g.leader == leader && g.members.iter().any(|m| m == member));
        if !ours {
            return None;
        }
        self.flags.remove(key).map(|(m, why, _)| (m, why))
    }
}

/// The process-wide planner every bot of this process reports to.
fn planner() -> &'static Mutex<Planner> {
    static P: OnceLock<Mutex<Planner>> = OnceLock::new();
    P.get_or_init(Default::default)
}

pub fn report(r: Report, now: Instant) {
    if let Ok(mut p) = planner().lock() {
        p.report(r, now);
    }
}

pub fn forget(name: &str) {
    if let Ok(mut p) = planner().lock() {
        p.forget(name);
    }
}

pub fn view(name: &str, now: Instant) -> Option<View> {
    planner().lock().ok()?.view(name, now)
}

pub fn flag(member: &str, key: &str, why: &str, now: Instant) {
    if let Ok(mut p) = planner().lock() {
        p.flag(member, key, why, now);
    }
}

pub fn take_flag(leader: &str, key: &str, now: Instant) -> Option<(String, String)> {
    planner().lock().ok()?.take_flag(leader, key, now)
}

// ───────────────────────────── carried members' standoff ─────────────────────────────

/// A carried member's place (bot.rs carry_tick): STANDOFF_MIN..=STANDOFF_MAX from the carrier,
/// aiming at STANDOFF, and never farther than CARRY_LEASH (reward_group.go shares only within
/// 1000 of the top damager). Monsters within MOB_SCAN of the carrier set the side to keep away
/// from; one within MOB_CLEAR of the member moves it when the aim point is clearer.
pub const STANDOFF_MIN: f32 = 300.0;
pub const STANDOFF_MAX: f32 = 600.0;
pub const STANDOFF: f32 = 450.0;
pub const CARRY_LEASH: f32 = 900.0;
pub const MOB_SCAN: f32 = 900.0;
pub const MOB_CLEAR: f32 = 200.0;

fn gx(p: &Pos) -> f32 {
    (p.region & 0xff) as f32 * 1920.0 + p.x
}

fn gz(p: &Pos) -> f32 {
    ((p.region >> 8) & 0x7f) as f32 * 1920.0 + p.z
}

/// Where a carried member should move, or None to stay: STANDOFF from the carrier on the far side
/// from the monsters' centre (with none, on the member's own side). Out of the band, it moves;
/// in it, only when a monster is within MOB_CLEAR and the aim point is clearer.
pub fn standoff(carrier: &Pos, me: &Pos, mobs: &[Pos]) -> Option<Pos> {
    let d = me.dist(carrier)?;
    let near: Vec<&Pos> = mobs.iter().filter(|m| m.dist(carrier).is_some_and(|x| x <= MOB_SCAN)).collect();
    let unit = |dx: f32, dz: f32| {
        let n = (dx * dx + dz * dz).sqrt();
        (n > 1.0).then(|| (dx / n, dz / n))
    };
    let own = unit(gx(me) - gx(carrier), gz(me) - gz(carrier));
    let away = if near.is_empty() {
        None
    } else {
        let (sx, sz) = near.iter().fold((0.0, 0.0), |(x, z), m| (x + gx(m), z + gz(m)));
        let k = near.len() as f32;
        unit(gx(carrier) - sx / k, gz(carrier) - sz / k)
    };
    let (ux, uz) = away.or(own).unwrap_or((1.0, 0.0));
    let aim = crate::cmd::canonical(Pos { region: carrier.region, x: carrier.x + ux * STANDOFF, y: carrier.y, z: carrier.z + uz * STANDOFF });
    let closest = |p: &Pos| near.iter().filter_map(|m| m.dist(p)).fold(f32::INFINITY, f32::min);
    if (STANDOFF_MIN..=STANDOFF_MAX).contains(&d) {
        let mine = closest(me);
        if mine >= MOB_CLEAR || closest(&aim) <= mine + 50.0 {
            return None;
        }
    }
    Some(aim)
}
