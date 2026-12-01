//! Potions and pills: when one is due, which one, and their use; and the stops for want of them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    bot::Bot,
    cmd::{self, Frame},
    refs::RefView,
    town,
    world::World,
};

/// 1 HP, 2 MP, 3 vigor (recovery potions); cure pills.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PotionKind {
    Hp,
    Mp,
    Vigor,
    Cure,
}

impl PotionKind {
    /// The profile's name for it.
    pub(crate) fn key(self) -> &'static str {
        match self {
            PotionKind::Hp => "hp",
            PotionKind::Mp => "mp",
            PotionKind::Vigor => "vigor",
            PotionKind::Cure => "cure",
        }
    }

    /// The potion lane (item-cooldowns.ts category).
    pub(crate) fn lane(self) -> u32 {
        match self {
            PotionKind::Hp => 1,
            PotionKind::Mp => 2,
            PotionKind::Vigor => 3,
            PotionKind::Cure => 4,
        }
    }

    pub(crate) fn holds(self, tf: u32) -> bool {
        match self {
            PotionKind::Hp => tf & 0x7FE == 0xEC && tf >> 11 == 1,
            PotionKind::Mp => tf & 0x7FE == 0xEC && tf >> 11 == 2,
            PotionKind::Vigor => tf & 0x7FE == 0xEC && tf >> 11 == 3,
            PotionKind::Cure => tf & 0x7FE == 364 && tf >> 11 != 7,
        }
    }
}

// Abnormal states: every bit but zombie (5) is curable; 14 cannot be cured.
const ZOMBIE: u32 = 1 << 5;
const UNCURABLE: u32 = 1 << 14;

/// Between a use and its receipt the server's lane is not known yet: the kind is held this long
/// from the send (the shortest server cooldown is 1 s, so a second use inside it would be refused).
const OWN_HOLD: Duration = Duration::from_secs(1);

/// What has been drunk when.
#[derive(Default)]
pub(crate) struct PotionState {
    /// The last use sent (potion or pill), for `potion_delay_ms`.
    last_use: Option<Instant>,
    /// The bot's own hold per lane, from the send.
    held: HashMap<u32, Instant>,
}

/// A whole-number percentage, rounded down; a maximum of 0 counts as full.
fn pct(v: u32, max: u32) -> u32 {
    if max == 0 {
        100
    } else {
        (v as u64 * 100 / max as u64) as u32
    }
}

/// How much an item restores for this character: flat plus percent of the maximum.
fn worth(kind: PotionKind, params: &[i64; 4], w: &World) -> i64 {
    let hp = params[0] + params[1] * w.me.max_hp as i64 / 100;
    let mp = params[2] + params[3] * w.me.max_mp as i64 / 100;
    match kind {
        PotionKind::Hp => hp,
        PotionKind::Mp => mp,
        PotionKind::Vigor => hp + mp,
        PotionKind::Cure => 0,
    }
}

/// The bag slot to use for a kind: the preferred item when carried, else the one worth most here;
/// equal ones (and pills) the lowest slot.
fn pick(kind: PotionKind, bot: &Bot, w: &World, refs: &RefView) -> Option<(u8, u32)> {
    let rows: Vec<(u8, u32, u32, &[i64; 4])> = w
        .bag
        .range(w.equipment_slots..)
        .filter(|(_, s)| s.qty >= 1)
        .filter_map(|(slot, s)| {
            let i = refs.item(s.ref_id)?;
            kind.holds(i.type_flags).then_some((*slot, s.ref_id, i.type_flags, &i.params))
        })
        .collect();
    if let Some(&want) = bot.profile.prefer.get(kind.key()) {
        if let Some(r) = rows.iter().find(|r| r.1 == want) {
            return Some((r.0, r.2));
        }
    }
    // The bag is in slot order: max_by_key keeps the last of equals, so walk it backwards.
    rows.iter().rev().max_by_key(|r| worth(kind, r.3, w)).map(|r| (r.0, r.2))
}

/// The kind can be used now: its server lane and the bot's own hold are both over.
fn lane_free(kind: PotionKind, bot: &Bot, w: &World, now: Instant) -> bool {
    let lane = kind.lane();
    w.combat.potion_ready.get(&lane).is_none_or(|t| now >= *t) && bot.potions.held.get(&lane).is_none_or(|t| now >= *t)
}

/// The potion or pill due now, by the profile's marks. One item use at a time (`Bot::item_sent`).
pub(crate) fn drink(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
    if w.me.dead || bot.item_sent.is_some() {
        return None;
    }
    if bot.potions.last_use.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(bot.profile.potion_delay_ms)) {
        return None;
    }
    let hp = pct(w.me.hp, w.me.max_hp);
    let mp = pct(w.me.mp, w.me.max_mp);
    let zombie = w.me.abnormal & ZOMBIE != 0;
    let p = &bot.profile;
    let hp_low = !zombie && p.hp_pct.is_some_and(|m| hp <= m);
    let mp_low = p.mp_pct.is_some_and(|m| mp <= m);
    // A mark of 0 is that side switched off.
    let vigor_hp = !zombie && p.vigor.is_some_and(|(h, _)| h > 0 && hp <= h);
    let vigor_mp = !zombie && p.vigor.is_some_and(|(_, m)| m > 0 && mp <= m);
    let states = w.me.abnormal & !ZOMBIE;
    let cure = p.cure && states != 0 && w.me.abnormal & UNCURABLE == 0;
    // Survival first: HP (plain, then vigor), then MP (plain, then vigor), pills last.
    let wanted = [
        (hp_low, PotionKind::Hp),
        (vigor_hp, PotionKind::Vigor),
        (mp_low, PotionKind::Mp),
        (vigor_mp, PotionKind::Vigor),
        (cure, PotionKind::Cure),
    ];
    for (due, kind) in wanted {
        if !due || !lane_free(kind, bot, w, now) {
            continue;
        }
        let Some((slot, tf)) = pick(kind, bot, w, refs) else { continue };
        bot.item_sent = Some(now);
        bot.potions.last_use = Some(now);
        bot.potions.held.insert(kind.lane(), now + OWN_HOLD);
        if kind == PotionKind::Cure {
            bot.event(format!("potion: cure pill for states {:#x} (HP {hp}%, MP {mp}%) from slot {slot}", states));
        } else {
            bot.event(format!("potion: {} at HP {hp}% MP {mp}% from slot {slot}", kind.key()));
        }
        return Some(cmd::use_item(slot, tf));
    }
    None
}

/// The bag holds an HP potion.
pub(crate) fn has_hp_potion(_bot: &Bot, w: &World, refs: &RefView) -> bool {
    w.bag
        .range(w.equipment_slots..)
        .any(|(_, s)| s.qty >= 1 && refs.item(s.ref_id).is_some_and(|i| PotionKind::Hp.holds(i.type_flags)))
}

/// Without the town round, the profile's own reasons to stop.
pub(crate) fn stop_reason(bot: &Bot, w: &World, refs: &RefView) -> Option<String> {
    let p = &bot.profile;
    if p.stop_no_hp_potion && p.hp_pct.is_some() && !has_hp_potion(bot, w, refs) {
        return Some("out of HP potions (profile: stop without HP potions)".into());
    }
    // alerts.rs picks the alert by this text's start.
    if p.stop_inv_full && w.inventory_slots > w.equipment_slots && town::free_bag_slots(w) == 0 {
        return Some("inventory full (profile: stop when the bag is full)".into());
    }
    None
}
