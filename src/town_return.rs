//! When a hunting character goes to town.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{loot_rules, town, town::Ctx, town_rules};

/// A reason to go to town.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TripReason {
    BagFull,
    PetFull,
    Potions,
    Ammunition,
    WeaponBroken,
    GearWorn,
    NoExperience,
    Periodic,
}

/// The order the reasons are asked in (the excerpt's `reason`): the first true one is the trip's.
const ORDER: [TripReason; 8] = [
    TripReason::BagFull,
    TripReason::PetFull,
    TripReason::Potions,
    TripReason::Ammunition,
    TripReason::WeaponBroken,
    TripReason::GearWorn,
    TripReason::NoExperience,
    TripReason::Periodic,
];

/// A full bag or pet that a visit could not empty counts again after this, or after a new level:
/// what can be sold changes (nixxane's value).
pub const BAG_RECHECK: Duration = Duration::from_secs(20 * 60);
/// `hold`: no reason for this long, or until a new level (nixxane's value).
pub const HOLD_FOR: Duration = Duration::from_secs(10 * 60);

const WEAPON_SLOT: u8 = 6;

fn minutes(m: u64) -> Duration {
    Duration::from_secs(m * 60)
}

impl TripReason {
    /// True now (the clocks aside, which `TripReasons` keeps).
    fn holds(self, c: &Ctx) -> bool {
        let (w, s) = (c.w, c.s);
        match self {
            TripReason::BagFull => town::free_bag_slots(w) <= 1,
            TripReason::PetFull => s.pet_full && town_rules::pet_full(c),
            TripReason::Potions => town::low_supply(s, w, c.refs).is_some(),
            TripReason::Ammunition => s.ammo.iter().any(|(_, r, low, _)| town::count(w, *r) <= *low),
            TripReason::WeaponBroken => {
                s.broken
                    && w.bag.get(&WEAPON_SLOT).is_some_and(|p| p.durability == Some(0) && c.refs.item(p.ref_id).is_some_and(|i| loot_rules::equipment(i.type_flags)))
            }
            // An unknown maximum is no reason (wear_pct leaves such pieces out).
            TripReason::GearWorn => s.wear_pct.is_some_and(|p| town::wear_pct(w, c.refs).is_some_and(|x| x < p)),
            // The clocks decide these two.
            TripReason::NoExperience | TripReason::Periodic => false,
        }
    }

    /// What the log says.
    pub fn text(self, c: &Ctx) -> String {
        match self {
            TripReason::BagFull => format!("character bag nearly full ({} free)", town::free_bag_slots(c.w)),
            TripReason::PetFull => "pickup pet nearly full".into(),
            TripReason::Potions => match town::low_supply(c.s, c.w, c.refs) {
                Some(x) => format!("potions running low ({} {} of {} at the most)", town::supply_count(c.s, c.w, c.refs, x), x.kind, x.low),
                None => "potions running low".into(),
            },
            TripReason::Ammunition => match c.s.ammo.iter().find(|(_, r, low, _)| town::count(c.w, *r) <= *low) {
                Some((kind, r, low, _)) => format!("ammunition running low ({} {kind}s, low mark {low})", town::count(c.w, *r)),
                None => "ammunition running low".into(),
            },
            TripReason::WeaponBroken => "weapon broken".into(),
            TripReason::GearWorn => {
                let worst = c
                    .w
                    .bag
                    .range(..c.w.equipment_slots)
                    .filter_map(|(_, s)| {
                        let i = c.refs.item(s.ref_id)?;
                        let m = town::max_durability(s, i).filter(|m| *m > 0)?;
                        let d = s.durability?;
                        town_rules::smith_repairs(c.refs, s, i).then(|| (d as f32 / m as f32 * 100.0, i.name.to_string()))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                match worst {
                    Some((pct, name)) => format!("gear durability low ({name} at {}%)", pct.floor()),
                    None => "gear durability low".into(),
                }
            }
            TripReason::NoExperience => format!("no experience for {} minutes", c.s.no_xp_min.unwrap_or(0)),
            TripReason::Periodic => format!("every {} minutes", c.s.every_min.unwrap_or(0)),
        }
    }
}

/// When experience last came in, and since when the character has been out: both run only while it
/// hunts and lives.
#[derive(Default)]
struct Clocks {
    xp: Option<(u32, u64)>,
    last_xp: Option<Instant>,
    out_since: Option<Instant>,
}

/// Why a reason is held back.
#[derive(Debug, Clone, Copy)]
enum Hold {
    /// True after a visit: none until it has been false once; `recheck` (bag, pet): or until this
    /// long after `since`, or a level above `level`.
    UntilFalse { recheck: Option<Duration>, since: Instant, level: u32 },
    /// `hold`: none for HOLD_FOR or until a new level, or until false once. The time starts when the
    /// reason is next looked at (`from` None until then).
    Timed { from: Option<(Instant, u32)> },
}

/// The reasons for a trip, and those held back.
#[derive(Default)]
pub struct TripReasons {
    clocks: Clocks,
    held: HashMap<TripReason, Hold>,
}

impl TripReasons {
    fn true_now(&self, r: TripReason, c: &Ctx) -> bool {
        let k = &self.clocks;
        match r {
            TripReason::NoExperience => c.s.no_xp_min.is_some_and(|m| k.last_xp.is_some_and(|t| c.now.saturating_duration_since(t) >= minutes(m))),
            TripReason::Periodic => c.s.every_min.is_some_and(|m| k.out_since.is_some_and(|t| c.now.saturating_duration_since(t) >= minutes(m))),
            _ => r.holds(c),
        }
    }

    /// Still held back now (the reason is true).
    fn still_held(&mut self, r: TripReason, c: &Ctx) -> bool {
        let level = c.w.me.level;
        match self.held.get_mut(&r) {
            None => false,
            // The bag and the pet count again after a while or a new level (what can be sold
            // changes); the other reasons only once they have been false.
            Some(Hold::UntilFalse { recheck, since, level: at }) => !recheck.is_some_and(|d| c.now.saturating_duration_since(*since) >= d || level > *at),
            Some(Hold::Timed { from }) => {
                let (t, at) = *from.get_or_insert((c.now, level));
                c.now.saturating_duration_since(t) < HOLD_FOR && level <= at
            }
        }
    }

    /// The reason for a trip now. One held back is none.
    pub fn due(&mut self, c: &Ctx) -> Option<TripReason> {
        if !c.s.enabled {
            return None;
        }
        let mut found = None;
        for r in ORDER {
            let held = self.held.contains_key(&r);
            // Held reasons are always looked at, to see them false once; the others until the first.
            if found.is_some() && !held {
                continue;
            }
            if !self.true_now(r, c) {
                // A timed hold lasts its time even while the reason is false for a moment: a
                // leveler's gold dipping under LEVELING_POTION_GOLD turns low potions off and on,
                // and the broke character went straight back to town.
                if !matches!(self.held.get(&r), Some(Hold::Timed { .. })) {
                    self.held.remove(&r);
                }
                continue;
            }
            if self.still_held(r, c) {
                continue;
            }
            self.held.remove(&r);
            // A reason held back does not hide the next true one.
            found = found.or(Some(r));
        }
        found
    }

    /// Hold a reason back for a while: a town out of reach, or nothing there that helps.
    pub fn hold(&mut self, r: TripReason) {
        self.held.insert(r, Hold::Timed { from: None });
    }

    /// The clocks of no experience and of the periodic trip run only while hunting and alive.
    pub fn watch(&mut self, c: &Ctx, hunting: bool) {
        let k = &mut self.clocks;
        if !hunting || c.w.me.dead {
            *k = Clocks::default();
            return;
        }
        let key = (c.w.me.level, c.w.me.exp);
        if k.out_since.is_none() {
            k.last_xp = Some(c.now);
            k.out_since = Some(c.now);
            k.xp = Some(key);
        } else if k.xp != Some(key) {
            k.xp = Some(key);
            k.last_xp = Some(c.now);
        }
    }

    /// A visit to a town is over: the clocks start again, and what it could not help is no reason for
    /// another trip at once.
    pub fn after_round(&mut self, c: &Ctx) {
        // Both clocks start again with the hunt (`watch`).
        self.clocks = Clocks::default();
        for r in ORDER {
            if matches!(r, TripReason::NoExperience | TripReason::Periodic) || !r.holds(c) {
                continue;
            }
            // A hold set just before the end of the visit stays as it is; one that has run out
            // gives way to the hold after a visit.
            if let Some(Hold::Timed { from }) = self.held.get(&r) {
                let over = from.is_some_and(|(t, at)| c.now.saturating_duration_since(t) >= HOLD_FOR || c.w.me.level > at);
                if !over {
                    continue;
                }
            }
            let recheck = matches!(r, TripReason::BagFull | TripReason::PetFull).then_some(BAG_RECHECK);
            self.held.insert(r, Hold::UntilFalse { recheck, since: c.now, level: c.w.me.level });
        }
    }
}
