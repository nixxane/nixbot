//! Session stats for the deck's Stats tab:
//! hunting time, XP, gold, kills, deaths, potions, items and SoX. Counted only while the bot hunts
//! (a town trip counts; parked does not), from the world's counters sampled every bot tick.

use std::time::Instant;

use serde_json::{json, Value};

use crate::world::World;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Stats {
    pub ms: i64,
    pub xp: i64,
    pub gold: i64,
    pub kills: i64,
    pub deaths: i64,
    pub potions: i64,
    pub items: i64,
    pub sox: i64,
    /// Moon and Sun gear among the SoX (Stars are sold).
    pub moon: i64,
    pub sun: i64,
}

impl Stats {
    pub fn plus(self, o: Stats) -> Stats {
        Stats {
            ms: self.ms + o.ms,
            xp: self.xp + o.xp,
            gold: self.gold + o.gold,
            kills: self.kills + o.kills,
            deaths: self.deaths + o.deaths,
            potions: self.potions + o.potions,
            items: self.items + o.items,
            sox: self.sox + o.sox,
            moon: self.moon + o.moon,
            sun: self.sun + o.sun,
        }
    }

    pub fn minus(self, o: Stats) -> Stats {
        Stats {
            ms: self.ms - o.ms,
            xp: self.xp - o.xp,
            gold: self.gold - o.gold,
            kills: self.kills - o.kills,
            deaths: self.deaths - o.deaths,
            potions: self.potions - o.potions,
            items: self.items - o.items,
            sox: self.sox - o.sox,
            moon: self.moon - o.moon,
            sun: self.sun - o.sun,
        }
    }

    pub fn json(&self) -> Value {
        json!({ "ms": self.ms, "xp": self.xp, "gold": self.gold, "kills": self.kills, "deaths": self.deaths, "potions": self.potions, "items": self.items, "sox": self.sox, "moon": self.moon, "sun": self.sun })
    }
}

/// What the counters read at the last sample.
#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Instant,
    gid: u32,
    xp: u64,
    gold: u64,
    kills: u32,
    potions: u32,
    items: u64,
    sox: u64,
    dead: bool,
}

/// Deltas between samples count only while hunting, in one world (a new
/// character gid starts a fresh baseline).
#[derive(Debug, Default)]
pub struct Counter {
    pub session: Stats,
    last: Option<Sample>,
}

impl Counter {
    /// `active`: hunting (or on a town trip) in the world; `items`/`sox`: the looter's totals.
    pub fn sample(&mut self, w: &World, active: bool, items: u64, sox: u64, now: Instant) {
        let cur = Sample {
            at: now,
            gid: w.me.gid,
            xp: w.combat.xp_gained,
            gold: w.me.gold,
            kills: w.combat.kills,
            potions: w.combat.potions_used,
            items,
            sox,
            dead: w.me.dead,
        };
        if let (true, Some(prev)) = (active, self.last) {
            if prev.gid == cur.gid && cur.gid != 0 {
                let s = &mut self.session;
                s.ms += now.saturating_duration_since(prev.at).as_millis() as i64;
                s.xp += cur.xp.saturating_sub(prev.xp) as i64;
                s.gold += cur.gold as i64 - prev.gold as i64;
                s.kills += cur.kills.saturating_sub(prev.kills) as i64;
                s.potions += cur.potions.saturating_sub(prev.potions) as i64;
                s.items += cur.items.saturating_sub(prev.items) as i64;
                s.sox += cur.sox.saturating_sub(prev.sox) as i64;
                if cur.dead && !prev.dead {
                    s.deaths += 1;
                }
            }
        }
        self.last = active.then_some(cur);
    }

    /// A sealed item picked up: tier 2 Moon, 3 Sun (Stars count in `sox` only).
    pub fn found(&mut self, tier: u8) {
        match tier {
            2 => self.session.moon += 1,
            3 => self.session.sun += 1,
            _ => {}
        }
    }
}
