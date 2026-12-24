//! What became of the drops seen, and why: picked up, waiting, or left and by which setting. For the
//! deck's Item filter tab; it only looks, the looters decide.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

use crate::{
    loot::{self, Looter, Pickup},
    loot_rules,
    pet_loot,
    refs::RefView,
    world::{Entity, Kind, World},
};

/// Drops remembered.
const KEEP: usize = 200;
/// Drops still on the ground are judged again this often (an owner's time runs out, a bag fills).
const AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Picked,
    /// Wanted, still on the ground.
    Waiting,
    /// Wanted, but out of view before it was picked up.
    Gone,
    Left,
}

#[derive(Debug, Clone)]
pub struct Seen {
    pub ref_id: u32,
    pub at_ms: u64,
    pub gold: u32,
    pub state: State,
    pub why: &'static str,
}

#[derive(Default)]
pub struct DropLog {
    seen: VecDeque<(u64, Seen)>,
    /// Drops in view: their number in `seen`.
    live: HashMap<u32, u64>,
    next: u64,
    judged_at: Option<Instant>,
    /// Counts up on every change.
    pub version: u64,
}

/// What the looters do with this drop now, and why.
pub fn judge(w: &World, refs: &RefView, p: &Pickup, looter: &Looter, gid: u32, e: &Entity, now: Instant) -> (State, &'static str) {
    if !p.enabled {
        return (State::Left, "off");
    }
    let (wanted, why) = loot_rules::verdict(p, refs, e);
    if !wanted {
        return (State::Left, why);
    }
    if !loot::owned(w, e) {
        return (State::Left, "owner");
    }
    let tf = refs.item(e.ref_id).map(|i| i.type_flags).unwrap_or(0);
    let pet = loot::pickup_pet(w);
    if p.by_pet(tf) && !(p.pet_or_character && pet.is_none()) {
        match pet {
            None => return (State::Left, "noPet"),
            Some((_, pet, _)) if !pet_loot::room(pet, e.ref_id, tf) => return (State::Left, "petFull"),
            _ => {}
        }
    } else if !loot::bag_room(w, e.ref_id, tf) {
        return (State::Left, "bagFull");
    }
    if looter.failed(gid, now) {
        return (State::Left, "failed");
    }
    (State::Waiting, why)
}

impl DropLog {
    fn get(&mut self, n: u64) -> Option<&mut Seen> {
        let first = self.seen.front()?.0;
        self.seen.get_mut(n.checked_sub(first)? as usize).map(|(_, s)| s)
    }

    fn change(&mut self, n: u64, state: State, why: &'static str) {
        if let Some(s) = self.get(n).filter(|s| (s.state, s.why) != (state, why)) {
            (s.state, s.why) = (state, why);
            self.version += 1;
        }
    }

    /// Every bot step: `taken` are the drops the looters collected since the last one.
    pub fn look(&mut self, w: &World, refs: &RefView, p: &Pickup, looter: &Looter, taken: &[u32], now: Instant) {
        for n in taken.iter().filter_map(|gid| self.live.get(gid).copied()).collect::<Vec<_>>() {
            let why = self.get(n).map(|s| s.why).unwrap_or("");
            self.change(n, State::Picked, why);
        }
        let away: Vec<(u32, u64)> = self.live.iter().filter(|(gid, _)| w.ents.get(gid).is_none_or(|e| e.kind != Kind::Item)).map(|(g, n)| (*g, *n)).collect();
        for (gid, n) in away {
            // A pickup under way: its gain may still come.
            if looter.fetching(gid) {
                continue;
            }
            self.live.remove(&gid);
            if let Some(why) = self.get(n).filter(|s| s.state == State::Waiting).map(|s| s.why) {
                self.change(n, State::Gone, why);
            }
        }
        let again = self.judged_at.is_none_or(|t| now.saturating_duration_since(t) >= AGAIN);
        if again {
            self.judged_at = Some(now);
        }
        for (gid, e) in w.ents.iter().filter(|(_, e)| e.kind == Kind::Item) {
            match self.live.get(gid).copied() {
                None => {
                    let (state, why) = judge(w, refs, p, looter, *gid, e, now);
                    self.seen.push_back((self.next, Seen { ref_id: e.ref_id, at_ms: crate::world::now_ms(), gold: e.gold, state, why }));
                    self.live.insert(*gid, self.next);
                    self.next += 1;
                    self.version += 1;
                    if self.seen.len() > KEEP {
                        self.seen.pop_front();
                    }
                }
                Some(n) if again && self.get(n).is_some_and(|s| s.state != State::Picked) => {
                    let (state, why) = judge(w, refs, p, looter, *gid, e, now);
                    self.change(n, state, why);
                }
                _ => {}
            }
        }
    }

    pub fn rows(&self) -> impl DoubleEndedIterator<Item = &Seen> {
        self.seen.iter().map(|(_, s)| s)
    }

    /// The deck's rows, newest first.
    pub fn json(&self, refs: &RefView) -> Value {
        let row = |s: &Seen| {
            let item = refs.item(s.ref_id);
            json!({
                "id": s.ref_id,
                "name": item.map(|i| i.name.to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Item {}", s.ref_id)),
                "kind": item.map(|i| loot_rules::category(i.type_flags)),
                "seal": item.map(|i| loot::seal_tier(&i.codename)).unwrap_or(0),
                "gold": s.gold, "at": s.at_ms, "why": s.why,
                "state": match s.state { State::Picked => "picked", State::Waiting => "waiting", State::Gone => "gone", State::Left => "left" },
            })
        };
        Value::Array(self.rows().rev().map(row).collect())
    }
}
