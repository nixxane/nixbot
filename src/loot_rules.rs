//! What an item is, whether the profile wants a drop, which drop is next, and how long a pickup may take.

use std::time::{Duration, Instant};

use crate::{
    loot::{self, Pickup},
    refs::RefView,
    wire::Pos,
    world::{Entity, Kind, World},
};

/// How long a drop may be out of view before it, and the gain from it, count as gone.
pub const GONE_AFTER: Duration = Duration::from_millis(1500);
/// A pickup that has not come nearer for this long has stalled...
pub const NO_NEARER: Duration = Duration::from_secs(8);
/// ...and so has one this old.
pub const PICKUP_MAX: Duration = Duration::from_secs(45);
/// A stalled pickup is ordered again this much later (the old order is over then).
pub const AGAIN_AFTER: Duration = Duration::from_millis(700);

/// The parts of an item type word: (flag, T1, T2, T3, T4). Bit 0 is not looked at.
fn parts(tf: u32) -> (u32, u32, u32, u32, u32) {
    ((tf >> 1) & 1, (tf >> 2) & 7, (tf >> 5) & 3, (tf >> 7) & 15, tf >> 11)
}

/// What an item is, from its type word.
pub fn gold_heap(tf: u32) -> bool {
    let (_, _, t2, t3, _) = parts(tf);
    t2 == 3 && t3 == 5
}

pub fn recovery_potion(tf: u32) -> bool {
    let (flag, t1, t2, t3, _) = parts(tf);
    flag == 0 && t1 == 3 && t2 == 3 && t3 == 1
}

pub fn cure_potion(tf: u32) -> bool {
    let (flag, t1, t2, t3, t4) = parts(tf);
    flag == 0 && t1 == 3 && t2 == 3 && t3 == 2 && t4 != 7
}

pub fn equipment(tf: u32) -> bool {
    let (flag, t1, t2, _, _) = parts(tf);
    flag == 0 && t1 == 3 && t2 == 1
}

pub fn stacks(tf: u32) -> bool {
    let (flag, t1, t2, _, _) = parts(tf);
    flag == 0 && t1 == 3 && t2 == 3
}

/// The kind of an item, one of `loot::CATEGORIES`.
pub fn category(tf: u32) -> &'static str {
    let (flag, t1, t2, t3, t4) = parts(tf);
    // One lookup over the type numbers, the rows of the table in order. T4 is 5 bits wide for the
    // alchemy rows (T3 10 and 11); the cure row looks at the whole T4.
    match (flag, t1, t2, t3, t4 & 31) {
        (_, _, 3, 5, _) => "gold",
        (0, 3, 3, 1, _) => "potions",
        (0, 3, 3, 2, _) if t4 != 7 => "potions",
        (0, 3, 1, _, _) => "equipment",
        (0, 3, 3, 10, 1) => "elixirs",
        (0, 3, 3, 10, 2) => "powders",
        (0, 3, 3, 11, 1 | 7) => "magicStones",
        (0, 3, 3, 11, 2) => "attrStones",
        (0, 3, 3, 10 | 11, _) => "alchemy",
        _ => "others",
    }
}

/// A bag has room for an item. `free`: its free slots; `holds`: it holds this item already.
pub fn has_room(tf: u32, free: usize, holds: bool) -> bool {
    gold_heap(tf) || free > 0 || (stacks(tf) && holds)
}

/// The pickup settings want this drop.
pub fn wants(p: &Pickup, refs: &RefView, drop: &Entity) -> bool {
    verdict(p, refs, drop).0
}

/// `wants`, and which setting decided (the words the deck's Item filter tab explains).
pub fn verdict(p: &Pickup, refs: &RefView, drop: &Entity) -> (bool, &'static str) {
    let Some(item) = refs.item(drop.ref_id) else { return (false, "unknown") };
    // The player's rule for this very item, strongest.
    if let Some((pick, act)) = p.rules.get(&drop.ref_id) {
        // The words in lower case, as the rest of the program compares them.
        if pick == "no" || act == "drop" {
            return (false, "rule");
        }
        if pick == "yes" {
            return (true, "rule");
        }
    }
    let name = item.name.to_lowercase();
    if p.exclude.iter().any(|x| !x.is_empty() && name.contains(x.as_str())) {
        return (false, "excluded");
    }
    let tf = item.type_flags;
    if equipment(tf) {
        let tier = loot::seal_tier(&item.codename);
        if p.skip_star && tier == 1 {
            return (false, "star");
        }
        if p.sox_only {
            return (tier > 0, "sox");
        }
    }
    if p.include.iter().any(|x| !x.is_empty() && name.contains(x.as_str())) {
        return (true, "included");
    }
    (p.kinds.get(category(tf)).copied().unwrap_or(false), "kind")
}

/// A drop as a candidate for the next pickup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub gid: u32,
    /// Its seal tier (0 none, 1 Star, 2 Moon, 3 Sun).
    pub seal: u8,
    /// How far the collector has to go.
    pub away: f32,
}

/// `a` is picked up before `b`.
pub fn before(a: &Candidate, b: &Candidate) -> bool {
    if a.seal != b.seal {
        return a.seal > b.seal;
    }
    a.away < b.away
}

/// Where a collector looks for drops.
pub struct Search<'a> {
    pub from: &'a Pos,
    pub reach: f32,
    /// Only within this of a place, when given.
    pub area: Option<(&'a Pos, f32)>,
    /// What else the caller asks of a drop (its gid and itself).
    pub takes: &'a dyn Fn(u32, &Entity) -> bool,
}

/// The drop the collector goes for, if any.
pub fn next_drop(w: &World, refs: &RefView, s: &Search) -> Option<Candidate> {
    let in_area = |e: &Entity| s.area.is_none_or(|(center, r)| center.dist(&e.pos).is_some_and(|d| d <= r));
    w.ents
        .iter()
        .filter(|(_, e)| e.kind == Kind::Item)
        // A distance that cannot be worked out is out of reach.
        .filter_map(|(gid, e)| Some((*gid, e, s.from.dist(&e.pos).filter(|d| *d <= s.reach)?)))
        .filter(|(_, e, _)| in_area(e))
        .filter(|(gid, e, _)| (s.takes)(*gid, e))
        .map(|(gid, e, away)| Candidate { gid, seal: loot::seal(refs, e.ref_id), away })
        .min_by(order)
}

/// `before` as an ordering; a tie on both goes to the lower gid, which keeps the choice steady from
/// step to step.
fn order(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    if before(a, b) {
        std::cmp::Ordering::Less
    } else if before(b, a) {
        std::cmp::Ordering::Greater
    } else {
        a.gid.cmp(&b.gid)
    }
}

/// A drop out of view since `since` is not coming back, nor its receipt.
pub fn gone(since: Instant, now: Instant) -> bool {
    now.saturating_duration_since(since) >= GONE_AFTER
}

/// A pickup ordered at `ordered`, last nearer to its drop at `progress`, has come to nothing.
pub fn stalled(ordered: Instant, progress: Instant, now: Instant) -> bool {
    now.saturating_duration_since(progress) >= NO_NEARER || now.saturating_duration_since(ordered) >= PICKUP_MAX
}

/// When a pickup that stalled now is ordered again.
pub fn again_at(now: Instant) -> Instant {
    now + AGAIN_AFTER
}
