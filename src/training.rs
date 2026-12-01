//! Leveling's character build: stat points, masteries and skills, for the build the player chose for the auto-created characters.
//!
//! The nuker build: every stat point to INT. Bicheon (sword) first, up to 30, for
//! its early attacks; then Lightning, Fire and Force to 90 and Cold with what is left (Chinese
//! characters have 300 mastery levels in all, or the server's `masteryTotalOverride`). Skills:
//! the nuker attacks (Lightning Storm, Fire Gigongsul, Lightning Chundung) and buffs (Fire Ganggi,
//! Gongup; Lightning Gwantong, Jipjung, Gyeonggong; Water Harmony), always the highest tier the
//! masteries allow, plus Bicheon's attacks for the early levels, and Water Resurrection for the
//! party (never in the rotation). The rotation uses Bicheon only
//! until a nuker attack is learned, Chundung only until Storm or Gigongsul is.
//!
//! Server rules (progression/runtime.go): a mastery level is at most the character level and 120;
//! level 0 → 1 is free, L → L+1 costs leveldata column 2 at row L. A skill level needs its
//! masteries, the previous level of its group, its prerequisite groups and its SP.

use std::collections::{BTreeMap, HashMap};

use crate::refs::{family, RefView, SkillRef};

/// leveldata.txt column 2, levels 1 to 120: the SP to raise a mastery from that level by one.
pub const MASTERY_SP: [u32; 120] = [
    1, 1, 1, 2, 2, 4, 5, 6, 7, 9, 12, 15, 18, 21, 24, 30, 35, 41, 47, 53, 62, 71, 80, 89, 98, 108, 117, 126, 135, 144, 158, 172, 185, 199,
    212, 226, 239, 253, 266, 280, 299, 318, 336, 355, 374, 393, 412, 431, 449, 468, 494, 520, 546, 571, 597, 623, 649, 675, 700, 726, 770,
    813, 856, 1079, 1358, 1420, 1482, 1545, 1607, 1670, 1752, 1834, 1917, 1999, 2082, 2164, 2247, 2329, 2412, 2494, 2600, 2705, 2810, 2915,
    3021, 3126, 3231, 3336, 3442, 3547, 3740, 3932, 4125, 4318, 4511, 4703, 4896, 5089, 5282, 5474, 5798, 6122, 6446, 6770, 7094, 7418,
    7742, 8066, 8390, 8714, 9213, 9712, 10211, 10710, 11209, 11971, 12732, 13494, 14255, 15017,
];

/// runtime.go MasteryLevelUpCost: free from 0, else the table's cost of the current level.
pub fn mastery_cost(level: u32) -> Option<u32> {
    if level == 0 {
        return Some(0);
    }
    MASTERY_SP.get(level as usize - 1).copied()
}

/// runtime.go: the Chinese total mastery allowance.
pub const CHINESE_MASTERY_TOTAL: u32 = 300;
pub const MASTERY_LEVEL_CAP: u32 = 120;
pub const BICHEON: u32 = 257;

/// A build: masteries in order with their caps, the attack and buff families, groups never used.
pub struct Build {
    pub masteries: &'static [(u32, u32)],
    /// Attack families, best first; the last ones are used only until an earlier one is learned.
    pub attacks: &'static [&'static str],
    /// Attacks used only until one of `attacks[..main]` is learned.
    pub main: usize,
    pub buffs: &'static [&'static str],
    /// The weapon imbue (macro.imbue, with "imbue before attack"), its best tier.
    pub imbue: &'static str,
    /// Learned after the buffs and never cast by the rotation: Force's Resurrection, which
    /// party.rs casts on fallen members.
    pub extras: &'static [&'static str],
    /// Walls that root the caster and Gyeonggong's
    /// teleporting tiers (B 261, D 768). Resurrections (299, 300, 301, 800) are learned (extras).
    pub blocked: &'static [u32],
}

pub const NUKER: Build = Build {
    masteries: &[(BICHEON, 30), (274, 90), (275, 90), (276, 90), (273, 90)],
    attacks: &["CH_LIGHTNING_STORM", "CH_FIRE_GIGONGSUL", "CH_LIGHTNING_CHUNDUNG"],
    main: 2,
    buffs: &["CH_FIRE_GANGGI", "CH_LIGHTNING_GWANTONG", "CH_FIRE_GONGUP", "CH_LIGHTNING_JIPJUNG", "CH_LIGHTNING_GYEONGGONG", "CH_WATER_HARMONY"],
    imbue: "CH_LIGHTNING_GIGONGTA",
    extras: &["CH_WATER_RESURRECTION"],
    blocked: &[246, 247, 248, 283, 284, 261, 768],
};

/// One request to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Train {
    StatInt,
    Mastery(u32),
    Learn(u32),
}

/// The skill rows by group, lowest level first, and each group's family and tier.
pub struct Catalog {
    pub groups: BTreeMap<u32, Vec<(u32, u32)>>,
    pub family: HashMap<u32, (String, Option<char>)>,
}

impl Catalog {
    pub fn new(refs: &RefView) -> Catalog {
        let mut groups: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
        let mut fam = HashMap::new();
        for (id, s) in refs.shared.skills.iter().chain(refs.local.skills.iter()) {
            if s.group == 0 {
                continue;
            }
            let rows = groups.entry(s.group).or_default();
            if !rows.iter().any(|(_, i)| i == id) {
                rows.push((s.level, *id));
            }
            fam.entry(s.group).or_insert_with(|| family(&s.name));
        }
        for rows in groups.values_mut() {
            rows.sort();
        }
        Catalog { groups, family: fam }
    }

    /// The groups of a family, lowest tier first.
    pub fn family_groups(&self, name: &str) -> Vec<u32> {
        let mut g: Vec<(Option<char>, u32)> = self.family.iter().filter(|(_, (f, _))| f == name).map(|(g, (_, t))| (*t, *g)).collect();
        g.sort();
        g.into_iter().map(|(_, g)| g).collect()
    }

    fn row(&self, group: u32, level: u32) -> Option<u32> {
        self.groups.get(&group)?.iter().find(|(l, _)| *l == level).map(|(_, id)| *id)
    }
}

/// What the character has: masteries, learned levels per group, SP, stat points, INT/STR, level.
pub struct Have<'a> {
    pub level: u32,
    pub sp: u32,
    pub stat_points: u32,
    pub strength: u32,
    pub intellect: u32,
    pub masteries: &'a BTreeMap<u32, u32>,
    pub mastery_total: u32,
    /// Learned skill level per group.
    pub learned: HashMap<u32, u32>,
}

impl Have<'_> {
    pub fn learned_levels(learned: &[u32], refs: &RefView) -> HashMap<u32, u32> {
        let mut out = HashMap::new();
        for id in learned {
            if let Some(s) = refs.skill(*id) {
                let e = out.entry(s.group).or_insert(0);
                *e = (*e).max(s.level);
            }
        }
        out
    }

    fn masteries_met(&self, s: &SkillRef) -> bool {
        s.masteries.iter().all(|(id, lvl)| *id == 0 || self.masteries.get(id).is_some_and(|l| l >= lvl))
    }

    fn prerequisites_met(&self, s: &SkillRef) -> bool {
        s.prerequisites.iter().all(|(g, lvl)| *g == 0 || self.learned.get(g).is_some_and(|l| l >= lvl))
    }
}

/// The next skill row to learn in a family: its best tier whose first level the masteries allow
/// (or a prerequisite of it first), the next level of that group. None when nothing is due.
fn next_in_family(b: &Build, cat: &Catalog, refs: &RefView, have: &Have, name: &str) -> Option<u32> {
    let groups: Vec<u32> = cat.family_groups(name).into_iter().filter(|g| !b.blocked.contains(g)).collect();
    // The best tier open to the masteries (at its next level).
    let best = groups.iter().rev().find(|g| {
        let next = have.learned.get(g).copied().unwrap_or(0) + 1;
        cat.row(**g, next).and_then(|id| refs.skill(id)).is_some_and(|s| have.masteries_met(s)) || have.learned.contains_key(g)
    })?;
    let try_group = |g: u32| -> Option<u32> {
        let next = have.learned.get(&g).copied().unwrap_or(0) + 1;
        let id = cat.row(g, next)?;
        let s = refs.skill(id)?;
        (s.trainable && have.masteries_met(s)).then_some(id)
    };
    // A prerequisite group short of its level: its next level first, down the chain (Resurrection
    // D needs C 6, C needs B 6, B needs A 6) to a row whose own prerequisites are met.
    fn resolve(have: &Have, refs: &RefView, try_group: &dyn Fn(u32) -> Option<u32>, id: u32, depth: u8) -> Option<u32> {
        let s = refs.skill(id)?;
        if have.prerequisites_met(s) {
            return Some(id);
        }
        if depth == 0 {
            return None;
        }
        s.prerequisites
            .iter()
            .filter(|(g, lvl)| *g != 0 && have.learned.get(g).copied().unwrap_or(0) < *lvl)
            .find_map(|(g, _)| try_group(*g).and_then(|next| resolve(have, refs, try_group, next, depth - 1)))
    }
    resolve(have, refs, &try_group, try_group(*best)?, 6)
}

/// Bicheon's attacks: learned while Bicheon is raised, for the early levels.
fn bicheon_attack(b: &Build, cat: &Catalog, refs: &RefView, have: &Have) -> Option<u32> {
    let mut fams: Vec<String> = cat
        .groups
        .iter()
        .filter(|(g, _)| !b.blocked.contains(g))
        .filter_map(|(g, rows)| {
            let s = refs.skill(rows.first()?.1)?;
            (s.masteries.iter().any(|(m, _)| *m == BICHEON) && s.target_required && s.targets & 4 != 0 && !s.ground && !s.basic_attack).then(|| cat.family.get(g).map(|f| f.0.clone()))?
        })
        .collect();
    fams.sort();
    fams.dedup();
    fams.iter().find_map(|f| next_in_family(b, cat, refs, have, f))
}

/// The next request, or None. `blocked`: a request set aside
/// after a refusal or a silent timeout.
pub fn next(b: &Build, cat: &Catalog, refs: &RefView, have: &Have, blocked: &dyn Fn(Train) -> bool) -> Option<Train> {
    if have.stat_points > 0 && !blocked(Train::StatInt) {
        return Some(Train::StatInt);
    }
    // Masteries in the build's order: the first below its cap (and the character level) that the
    // total allows and the SP pays for.
    if !have.masteries.is_empty() {
        let total: u32 = have.masteries.values().sum();
        // Room the masteries before this one still need to reach their caps: a later one (Cold)
        // never takes a level an earlier one needs, even the free first level.
        let mut reserved = 0;
        for &(id, cap) in b.masteries {
            let Some(&lvl) = have.masteries.get(&id) else { continue };
            let cap = cap.min(MASTERY_LEVEL_CAP);
            let room = total + 1 + reserved <= have.mastery_total;
            reserved += cap.saturating_sub(lvl);
            if lvl >= cap.min(have.level) || !room {
                continue;
            }
            if mastery_cost(lvl).is_some_and(|c| c <= have.sp) && !blocked(Train::Mastery(id)) {
                return Some(Train::Mastery(id));
            }
        }
    }
    // Skills: the nuker attacks, the buffs, then Bicheon's attacks while Bicheon is still raised.
    let affordable = |id: u32| {
        // INT and STR unknown (0, before the first stats packet): the server judges.
        refs.skill(id).is_some_and(|s| s.sp_cost <= have.sp && (have.intellect == 0 || s.req_int <= have.intellect) && (have.strength == 0 || s.req_str <= have.strength))
            && !blocked(Train::Learn(id))
    };
    for f in b.attacks.iter().chain(std::iter::once(&b.imbue)).chain(b.buffs.iter()).chain(b.extras.iter()) {
        if let Some(id) = next_in_family(b, cat, refs, have, f).filter(|id| affordable(*id)) {
            return Some(Train::Learn(id));
        }
    }
    let bicheon_cap = b.masteries.iter().find(|(m, _)| *m == BICHEON).map(|(_, c)| *c).unwrap_or(0);
    if bicheon_cap > 0 {
        if let Some(id) = bicheon_attack(b, cat, refs, have).filter(|id| affordable(*id)) {
            return Some(Train::Learn(id));
        }
    }
    None
}

/// The build's imbue at its best learned tier: (id, group).
pub fn imbue_in_use(b: &Build, cat: &Catalog, have: &Have) -> Option<(u32, u32)> {
    let g = cat.family_groups(b.imbue).into_iter().rev().find(|g| have.learned.contains_key(g))?;
    let lvl = *have.learned.get(&g)?;
    let id = cat.groups.get(&g)?.iter().filter(|(l, _)| *l <= lvl).last()?.1;
    Some((id, g))
}

/// The rotation (normal monsters) and buffs the build uses with what is learned: (id, group).
/// Attacks by tier, best first, Storm before Gigongsul at the same tier; Chundung only until Storm
/// or Gigongsul is learned; Bicheon's attacks only until a nuker attack is. One buff per family,
/// its best tier.
pub fn skills_in_use(b: &Build, cat: &Catalog, refs: &RefView, have: &Have) -> (Vec<(u32, u32)>, Vec<(u32, u32)>) {
    let best_id = |g: u32| -> Option<u32> {
        let lvl = *have.learned.get(&g)?;
        cat.row(g, lvl).or_else(|| cat.groups.get(&g)?.iter().filter(|(l, _)| *l <= lvl).last().map(|(_, id)| *id))
    };
    let mut attacks: Vec<(Option<char>, usize, u32, u32)> = vec![];
    for (rank, f) in b.attacks.iter().enumerate() {
        for g in cat.family_groups(f) {
            if b.blocked.contains(&g) {
                continue;
            }
            if let Some(id) = best_id(g) {
                attacks.push((cat.family.get(&g).and_then(|x| x.1), rank, g, id));
            }
        }
    }
    let has_main = attacks.iter().any(|a| a.1 < b.main);
    attacks.retain(|a| a.1 < b.main || !has_main);
    attacks.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
    let mut rotation: Vec<(u32, u32)> = attacks.iter().map(|a| (a.3, a.2)).collect();
    if rotation.is_empty() {
        // Bicheon's learned attacks, best tier first.
        let mut early: Vec<(Option<char>, u32, u32)> = have
            .learned
            .keys()
            .filter(|g| !b.blocked.contains(g))
            .filter_map(|g| {
                let id = best_id(*g)?;
                let s = refs.skill(id)?;
                (s.masteries.iter().any(|(m, _)| *m == BICHEON) && s.target_required && s.targets & 4 != 0 && !s.ground && !s.basic_attack).then(|| (cat.family.get(g).and_then(|x| x.1), *g, id))
            })
            .collect();
        early.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
        rotation = early.into_iter().map(|(_, g, id)| (id, g)).collect();
    }
    let mut buffs = vec![];
    for f in b.buffs {
        if let Some(g) = cat.family_groups(f).into_iter().filter(|g| !b.blocked.contains(g)).rev().find(|g| have.learned.contains_key(g)) {
            if let Some(id) = best_id(g) {
                buffs.push((id, g));
            }
        }
    }
    (rotation, buffs)
}
