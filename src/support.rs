//! Party support heals: group heal, heal the lowest member, group MP heal, restore the lowest member's
//! MP.
//!
//! Members come from the party list; HP is exact for the character itself and in tenths for the
//! others (status & 15, as the game's party window draws it: the native world has no maximum HP
//! for other players). Only living members in view
//! and within the support range are cast on; this never walks. One cast per tick, after potions and
//! before hunting. Party buffs are not cast yet.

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
    /// Party buffs chosen (not cast by the native bot yet).
    pub buffs: usize,
}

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
            buffs: s["buffs"].as_array().map(|b| b.len()).unwrap_or(0),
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
