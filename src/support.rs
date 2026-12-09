//! Party support: heals (group heal, heal the lowest member, group MP heal, restore the lowest member's
//! MP) and then the party buffs.
//!
//! Members come from the party list; HP is exact for the character itself and in tenths for the
//! others (status & 15, as the game's party window draws it: the native world has no maximum HP
//! for other players). Only living members in view
//! and within the support range are cast on; this never walks. One cast per tick, after potions and
//! before hunting.
//!
//! Party buffs go after the heals: each chosen buff to every member in range who does not show it yet
//! (the character itself last). The numbers below (6 s to show, a minute after two misses, 30 minutes
//! for a buff that does not stack) are the browser bot's, so imported settings behave the same.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::{
    support_pick::{in_need, Bar, Healer, Need},
    world::{Kind, World},
};

/// One heal setting: the skill (id and group; group 0 = none), the % below which it goes, and, for
/// a heal, whether the character heals itself too; for a group heal, how many must be low.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HealEntry {
    pub id: u32,
    pub group: u32,
    pub pct: u32,
    pub self_too: bool,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SupportSettings {
    pub enabled: bool,
    /// Support range in metres (game units / 10).
    pub range: f32,
    pub heal: HealEntry,
    pub group: HealEntry,
    pub mp_heal: HealEntry,
    pub mp_group: HealEntry,
    /// The party buffs chosen, in order.
    pub buffs: Vec<BuffEntry>,
}

/// One party buff setting: the skill (id and group; the best learned level of the group is cast),
/// and who gets it. The file's "gear" (0 automatic, or primary / secondary / shield) is kept in the
/// file but not read: buffs are cast with the weapon that is worn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuffEntry {
    pub id: u32,
    pub group: u32,
    /// Lower-case names; empty = every member.
    pub only: Vec<String>,
}

/// At most this many party buffs are read (the settings editor allows as many).
pub const MAX_BUFFS: usize = 16;

impl SupportSettings {
    pub fn from_profile(pr: &Value) -> SupportSettings {
        let s = &pr["party"]["support"];
        let entry = |v: &Value| HealEntry {
            id: v["id"].as_u64().unwrap_or(0) as u32,
            group: v["group"].as_u64().unwrap_or(0) as u32,
            pct: v["pct"].as_u64().unwrap_or(60).min(100) as u32,
            self_too: v["self"].as_bool().unwrap_or(false),
            count: v["count"].as_u64().unwrap_or(2).max(1) as usize,
        };
        SupportSettings {
            enabled: s["enabled"].as_bool() == Some(true),
            // 30 when unset.
            range: s["range"].as_f64().filter(|r| *r > 0.0).unwrap_or(30.0) as f32,
            heal: entry(&s["heal"]),
            group: entry(&s["group"]),
            mp_heal: entry(&s["mpHeal"]),
            mp_group: entry(&s["mpGroup"]),
            buffs: s["buffs"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_BUFFS)
                .map(|v| BuffEntry {
                    id: v["id"].as_u64().unwrap_or(0) as u32,
                    group: v["group"].as_u64().unwrap_or(0) as u32,
                    only: v["only"].as_str().unwrap_or("").split(',').map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect(),
                })
                .filter(|b| b.id != 0 || b.group != 0)
                .collect(),
        }
    }
}

/// The character first, then every party member.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub me: bool,
    pub name: String,
    /// The member's gid when in view (0 otherwise).
    pub gid: u32,
    pub hp_pct: f32,
    pub mp_pct: f32,
    pub alive: bool,
    pub in_range: bool,
}

pub fn members(w: &World, range_m: f32) -> Vec<Member> {
    let me = &w.me;
    let pct = |v: u32, max: u32| if max > 0 { (v as f32 * 100.0 / max as f32).clamp(0.0, 100.0) } else { 100.0 };
    let mut out = vec![Member {
        me: true,
        name: me.name.clone(),
        gid: me.gid,
        hp_pct: pct(me.hp, me.max_hp),
        mp_pct: pct(me.mp, me.max_mp),
        alive: !me.dead,
        in_range: true,
    }];
    let range = range_m * 10.0;
    for m in &w.social.members {
        if m.name.is_empty() || m.name == me.name || w.social.self_id == Some(m.id) {
            continue;
        }
        let e = w.ents.iter().find(|(_, e)| e.kind == Kind::Player && e.name.as_deref() == Some(m.name.as_str()));
        let distance = e.and_then(|(_, e)| me.pos.dist(&e.pos)).unwrap_or(f32::INFINITY);
        out.push(Member {
            me: false,
            name: m.name.clone(),
            gid: e.map(|(g, _)| *g).unwrap_or(0),
            hp_pct: (m.status & 15).min(10) as f32 * 10.0,
            mp_pct: (m.status >> 4).min(10) as f32 * 10.0,
            alive: m.status & 15 != 0 && e.is_none_or(|(_, e)| !e.dead),
            in_range: e.is_some() && distance <= range,
        });
    }
    out
}

/// What the tick chose: a skill on a member.
#[derive(Debug, Clone, PartialEq)]
pub struct SupportCast {
    pub skill: u32,
    pub member: Member,
    pub why: String,
}

/// A member in the log.
fn who(m: &Member) -> &str {
    if m.me {
        "myself"
    } else {
        &m.name
    }
}

/// The support cast to make now, in the settings' order.
pub fn choose(s: &SupportSettings, members: &[Member], healer: &dyn Healer) -> Option<SupportCast> {
    let hp_need = |below: u32, id: u32| in_need(members, s.heal.self_too, Bar::Hp, below, id, healer);
    let mp_need = |below: u32, id: u32| in_need(members, s.mp_heal.self_too, Bar::Mp, below, id, healer);
    // 1. Group heal when enough members are low.
    let id = if s.group.group != 0 { healer.learned(&s.group) } else { 0 };
    if id != 0 && healer.ready(id) {
        let Need { low: n, target } = hp_need(s.group.pct, id);
        if let Some(t) = target.filter(|_| n >= s.group.count) {
            return Some(SupportCast { skill: id, member: t, why: format!("group heal ({n} below {}%)", s.group.pct) });
        }
    }
    // 2. Heal the lowest member below the threshold.
    let id = if s.heal.group != 0 { healer.learned(&s.heal) } else { 0 };
    if id != 0 && healer.ready(id) {
        if let Some(t) = hp_need(s.heal.pct, id).target {
            let why = format!("heal {} ({}%)", who(&t), t.hp_pct.round());
            return Some(SupportCast { skill: id, member: t, why });
        }
    }
    // 3. Group MP restore when enough members are low.
    let id = if s.mp_group.group != 0 { healer.learned(&s.mp_group) } else { 0 };
    if id != 0 && healer.ready(id) {
        let Need { low: n, target } = mp_need(s.mp_group.pct, id);
        if let Some(t) = target.filter(|_| n >= s.mp_group.count) {
            return Some(SupportCast { skill: id, member: t, why: format!("group MP heal ({n} below {}%)", s.mp_group.pct) });
        }
    }
    // 4. Restore the lowest member's MP below the threshold.
    let id = if s.mp_heal.group != 0 { healer.learned(&s.mp_heal) } else { 0 };
    if id != 0 && healer.ready(id) {
        if let Some(t) = mp_need(s.mp_heal.pct, id).target {
            let why = format!("restore MP {} ({}%)", who(&t), t.mp_pct.round());
            return Some(SupportCast { skill: id, member: t, why });
        }
    }
    None
}

// ── party buffs ────────────────────────────────────────────────────────────

/// A buff cast that does not show on the member within this long is a miss (the browser bot's).
pub const SHOW_WITHIN: Duration = Duration::from_secs(6);
/// Misses in a row before that buff waits on that member.
const MISSES: u32 = 2;
/// How long it waits after that (the browser bot's: a minute).
const MISS_WAIT: Duration = Duration::from_secs(60);
/// A member whose own buffs do not stack with a buff is left alone for it until those buffs change,
/// at most this long (the browser bot's).
const STACK_WAIT: Duration = Duration::from_secs(30 * 60);

/// What the character can do with its skills and what it sees on the members.
pub trait BuffCaster {
    /// The learned skill of an entry (0 = none).
    fn learned(&self, entry: &BuffEntry) -> u32;
    /// The skill can be cast now (cooldown, MP, not held back as a whole).
    fn ready(&self, skill: u32) -> bool;
    /// The skill may be cast on this member now (not held back for them).
    fn may_target(&self, skill: u32, gid: u32) -> bool;
    /// The skill needs a weapon other than the one worn.
    fn other_weapon(&self, skill: u32) -> bool;
    /// What the skill is known by in the book: its group (the skill itself when it has none).
    fn key(&self, skill: u32) -> u32;
    /// The member shows an effect of this key.
    fn shows(&self, gid: u32, key: u32) -> bool;
    /// The tokens of every effect the member shows, sorted: they change when the member's buffs do.
    fn tokens(&self, gid: u32) -> Vec<u32>;
}

/// What party buffs remember between ticks, per member (gid) and buff (key).
#[derive(Debug, Default)]
pub struct BuffBook {
    /// Casts waiting to show on the member.
    sent: HashMap<(u32, u32), Instant>,
    misses: HashMap<(u32, u32), u32>,
    waits: HashMap<(u32, u32), Instant>,
    /// Refused as not stacking: until when, and the member's tokens then.
    stacking: HashMap<(u32, u32), (Instant, Vec<u32>)>,
    /// Buffs (keys) already reported as needing another weapon.
    pub weapon_told: HashSet<u32>,
}

impl BuffBook {
    /// A cast was sent to this member.
    pub fn cast(&mut self, gid: u32, key: u32, now: Instant) {
        self.sent.insert((gid, key), now);
    }

    /// The cast was refused, so it will never show: it is not a miss (the refusal has its own wait).
    pub fn refused(&mut self, gid: u32, key: u32) {
        self.sent.remove(&(gid, key));
    }

    /// The game said the member's buffs do not stack with this one: leave them alone for it until
    /// their buffs change (`tokens` now), at most 30 minutes.
    pub fn refused_stacking(&mut self, gid: u32, key: u32, now: Instant, tokens: Vec<u32>) {
        self.sent.remove(&(gid, key));
        self.stacking.insert((gid, key), (now + STACK_WAIT, tokens));
    }

    /// Judge the casts waiting: shown is fine; not shown after 6 s is a miss, and two misses in a row
    /// make that buff wait a minute on that member.
    ///
    /// `party`: the gids of the members now in view; the misses of anyone else are forgotten, so they
    /// cannot pile up over a long run (the waits and stacking notes end by their own time).
    pub fn settle(&mut self, now: Instant, party: &[u32], shows: &dyn Fn(u32, u32) -> bool) {
        let mut done = vec![];
        for (&(gid, key), at) in &self.sent {
            if shows(gid, key) {
                done.push((gid, key, true));
            } else if now.saturating_duration_since(*at) >= SHOW_WITHIN {
                done.push((gid, key, false));
            }
        }
        for (gid, key, shown) in done {
            self.sent.remove(&(gid, key));
            if shown {
                self.misses.remove(&(gid, key));
                continue;
            }
            let n = self.misses.entry((gid, key)).or_default();
            *n += 1;
            if *n >= MISSES {
                self.misses.remove(&(gid, key));
                self.waits.insert((gid, key), now + MISS_WAIT);
            }
        }
        self.misses.retain(|(gid, _), _| party.contains(gid));
        self.waits.retain(|_, t| now < *t);
        self.stacking.retain(|_, (t, _)| now < *t);
    }

    /// This buff is not to be cast on this member now: a cast is still waiting to show, a wait after
    /// misses runs, or the member's buffs are as they were when the game refused to stack it.
    fn held(&self, gid: u32, key: u32, now: Instant, tokens: &dyn Fn() -> Vec<u32>) -> bool {
        let k = (gid, key);
        self.sent.contains_key(&k)
            || self.waits.get(&k).is_some_and(|t| now < *t)
            || self.stacking.get(&k).is_some_and(|(t, seen)| now < *t && *seen == tokens())
    }
}

/// What the buff pass chose.
#[derive(Debug, Default, PartialEq)]
pub struct BuffPick {
    /// The skill and the member; `why` is the member as the log names them.
    pub cast: Option<SupportCast>,
    /// Learned skills of chosen buffs that need a weapon other than the worn one (not cast).
    pub other_weapon: Vec<u32>,
}

/// The party buff to cast now: the first chosen buff, in order, that some member in range lacks.
/// Members are the others in the party's order, then the character itself.
pub fn choose_buff(s: &SupportSettings, members: &[Member], c: &dyn BuffCaster, book: &BuffBook, now: Instant) -> BuffPick {
    let mut pick = BuffPick::default();
    for entry in &s.buffs {
        let id = c.learned(entry);
        if id == 0 {
            continue;
        }
        // Weapon changes are not made for party buffs yet.
        if c.other_weapon(id) {
            pick.other_weapon.push(id);
            continue;
        }
        if !c.ready(id) {
            continue;
        }
        let key = c.key(id);
        let order = members.iter().filter(|m| !m.me).chain(members.iter().filter(|m| m.me));
        for m in order {
            if !m.alive || !m.in_range || m.gid == 0 {
                continue;
            }
            if !entry.only.is_empty() && !entry.only.contains(&m.name.to_lowercase()) {
                continue;
            }
            if c.shows(m.gid, key) || book.held(m.gid, key, now, &|| c.tokens(m.gid)) || !c.may_target(id, m.gid) {
                continue;
            }
            pick.cast = Some(SupportCast { skill: id, member: m.clone(), why: who(m).to_string() });
            return pick;
        }
    }
    pick
}
