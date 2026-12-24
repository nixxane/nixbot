//! Loot: the pickup settings, and the pickup pet or the character as collector.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::{
    cmd::{self, Frame},
    loot_rules::{self, Candidate, Search},
    pet_loot::{self, PetOrders, PetView},
    refs::RefView,
    world::{Entity, Kind, Pet, World},
};

pub const CATEGORIES: [&str; 9] = ["gold", "potions", "equipment", "elixirs", "powders", "magicStones", "attrStones", "alchemy", "others"];

pub use crate::loot_rules::category;

/// 0 none, 1 Star, 2 Moon, 3 Sun, from the codename.
pub fn seal_tier(codename: &str) -> u8 {
    for (i, t) in ["_A_", "_B_", "_C_"].iter().enumerate() {
        if let Some(at) = codename.rfind(t) {
            let rest = &codename[at + 3..];
            let rest = rest.strip_suffix("_HONOR").unwrap_or(rest);
            if matches!(rest, "RARE" | "MAGIC" | "LEGEND" | "MYTH") {
                return i as u8 + 1;
            }
        }
    }
    0
}

#[derive(Debug, Clone, Default)]
pub struct Pickup {
    pub enabled: bool,
    pub sox_only: bool,
    pub skip_star: bool,
    pub kinds: HashMap<String, bool>,
    pub by: HashMap<String, String>,
    pub collector_pet: bool,
    /// Zero-setup leveling and settings made with "Create new settings": while no pickup pet is out, the character collects what the pet would.
    pub pet_or_character: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub radius: f32,
    pub after_kill_only: bool,
    pub retries: u32,
    /// items.rules[refObjId]: (pick "yes"/"no", act "store"/"sell"/"drop"...).
    pub rules: HashMap<u32, (String, String)>,
}

fn list(v: &Value) -> Vec<String> {
    v.as_str().unwrap_or("").to_lowercase().split([',', ';', '\n']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

impl Pickup {
    pub fn from_profile(pr: &Value) -> Pickup {
        let p = &pr["hunt"]["pickup"];
        let mut k = Pickup {
            enabled: p["enabled"].as_bool().unwrap_or(false),
            sox_only: p["soxOnly"].as_bool().unwrap_or(false),
            skip_star: p["skipStar"].as_bool().unwrap_or(false),
            collector_pet: p["collector"].as_str() == Some("pet"),
            pet_or_character: pr["leveling"]["on"].as_bool().unwrap_or(false) || p["petOrCharacter"].as_bool().unwrap_or(false),
            include: list(&p["include"]),
            exclude: list(&p["exclude"]),
            radius: p["radius"].as_f64().unwrap_or(300.0) as f32,
            after_kill_only: p["afterKillOnly"].as_bool().unwrap_or(true),
            retries: p["retries"].as_u64().unwrap_or(2) as u32,
            ..Default::default()
        };
        for c in CATEGORIES {
            k.kinds.insert(c.into(), p[c].as_bool().unwrap_or(false));
        }
        if let Some(by) = p["by"].as_object() {
            k.by = by.iter().filter_map(|(a, b)| Some((a.clone(), b.as_str()?.to_string()))).collect();
        }
        if let Some(rules) = pr["items"]["rules"].as_object() {
            for (id, r) in rules {
                if let Ok(id) = id.parse() {
                    k.rules.insert(id, (r["pick"].as_str().unwrap_or("").into(), r["act"].as_str().unwrap_or("").into()));
                }
            }
        }
        k
    }


    fn category_by_pet(&self, cat: &str) -> bool {
        match self.by.get(cat).map(String::as_str) {
            Some("pet") => true,
            Some("character") => false,
            _ => self.collector_pet,
        }
    }

    /// True = the pet collects it.
    pub fn by_pet(&self, tf: u32) -> bool {
        self.category_by_pet(category(tf))
    }

    /// True when the pickup settings can send drops to the pickup pet.
    pub fn pet_mode(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let any_include = self.include.iter().any(|s| !s.is_empty());
        let any_pick_yes = self.rules.values().any(|(pick, act)| pick == "yes" && act != "drop");
        CATEGORIES.iter().any(|&c| {
            self.category_by_pet(c)
                && (self.collector_pet || self.kinds.get(c) == Some(&true) || (c == "equipment" && self.sox_only) || any_include || any_pick_yes)
        })
    }
}

/// Free, ours, or a party member's when the party shares items.
pub(crate) fn owned(w: &World, e: &Entity) -> bool {
    e.owner.is_none_or(|o| crate::party::owns_drop(w, o))
}

pub(crate) fn seal(refs: &RefView, ref_id: u32) -> u8 {
    refs.item(ref_id).map(|i| seal_tier(&i.codename)).unwrap_or(0)
}

/// A pickup of the character's under way.
#[derive(Debug, Clone)]
struct Active {
    gid: u32,
    ref_id: u32,
    gold: bool,
    before: u64,
    at: Instant,
    progress_at: Instant,
    best: f32,
    attempts: u32,
    retry_at: Option<Instant>,
    gone_at: Option<Instant>,
    /// Bag slots already holding this item: the slot that is new after the pickup is its own
    /// (for the SoX alert's +N).
    held: Vec<u8>,
}

#[derive(Default)]
pub struct Looter {
    skips: HashMap<u32, Instant>,
    failures: HashMap<u32, u32>,
    active: Option<Active>,
    pub pet_orders: PetOrders,
    pet_setup: Option<(u32, u32, Instant)>,
    pub pickups: u32,
    pub pet_pickups: u32,
    /// Items picked up (quantity, gold left out) and Star/Moon/Sun gear among them, for the stats.
    pub items: u64,
    pub sox: u64,
    /// Sealed gear picked up since the bot last read it: (ref id, tier 1 Star / 2 Moon / 3 Sun,
    /// its plus when the new bag slot was seen).
    pub found: Vec<(u32, u8, Option<u8>)>,
    pub message: String,
    /// Drops collected since the bot last read it (drop_log.rs).
    pub taken: Vec<u32>,
}

/// The bit of a pet's behaviour by which it grabs drops on its own.
const AUTO_GRAB: u32 = 128;

fn free_bag_slots(w: &World) -> usize {
    (w.equipment_slots..w.inventory_slots).filter(|s| !w.bag.contains_key(s)).count()
}

pub(crate) fn held(bag: &std::collections::BTreeMap<u8, crate::world::Slot>, from: u8, ref_id: u32) -> Vec<u8> {
    bag.range(from..).filter(|(_, s)| s.ref_id == ref_id).map(|(k, _)| *k).collect()
}

/// The plus of the slot holding `ref_id` that was not in `before` (one new slot only).
pub(crate) fn new_plus(bag: &std::collections::BTreeMap<u8, crate::world::Slot>, from: u8, ref_id: u32, before: &[u8]) -> Option<u8> {
    let mut new = bag.range(from..).filter(|(k, s)| s.ref_id == ref_id && !before.contains(k));
    let (_, s) = new.next()?;
    new.next().is_none().then_some(s.plus)
}

fn bag_count(w: &World, ref_id: u32) -> u64 {
    w.bag.range(w.equipment_slots..).filter(|(_, s)| s.ref_id == ref_id).map(|(_, s)| s.qty as u64).sum()
}

/// The character's bag has room for this item.
pub(crate) fn bag_room(w: &World, ref_id: u32, tf: u32) -> bool {
    loot_rules::has_room(tf, free_bag_slots(w), bag_count(w, ref_id) > 0)
}

/// Our living pickup pet (band 4, with a bag) and its entity.
pub fn pickup_pet<'a>(w: &'a World) -> Option<(u32, &'a Pet, &'a Entity)> {
    w.pets.iter().find_map(|(gid, p)| {
        let e = w.ents.get(gid)?;
        (p.band == 4 && !p.dead && p.hp > 0 && p.capacity > 0 && e.kind == Kind::Cos && e.owner_gid == Some(w.me.gid) && e.ref_id == p.ref_id)
            .then_some((*gid, p, e))
    })
}

/// Our living pickup pet (band 4, with a bag) from its pet record, even while its entity is not
/// in view (for instance just after a teleport). If the entity is in view, it still must belong
/// to us.
pub fn pickup_pet_bag<'a>(w: &'a World) -> Option<(u32, &'a Pet)> {
    w.pets.iter().find_map(|(gid, p)| {
        let entity_ok = w.ents.get(gid).is_none_or(|e| e.kind == Kind::Cos && e.owner_gid == Some(w.me.gid) && e.ref_id == p.ref_id);
        (p.band == 4 && !p.dead && p.hp > 0 && p.capacity > 0 && entity_ok).then_some((*gid, p))
    })
}

/// Our living attack pet (band 3) and its entity (OpenSRO petcombat.go admitPetAttack: ours, alive).
pub fn attack_pet<'a>(w: &'a World) -> Option<(u32, &'a Pet, &'a Entity)> {
    w.pets.iter().find_map(|(gid, p)| {
        let e = w.ents.get(gid)?;
        (p.band == 3 && !p.dead && p.hp > 0 && !e.dead && e.hp != Some(0) && e.kind == Kind::Cos && e.owner_gid == Some(w.me.gid) && e.ref_id == p.ref_id).then_some((*gid, p, e))
    })
}

impl Looter {
    pub fn skip(&mut self, gid: u32, now: Instant) {
        let n = (self.failures.get(&gid).copied().unwrap_or(0) + 1).min(6);
        self.failures.insert(gid, n);
        self.skips.insert(gid, now + Duration::from_millis((5000u64 << (n - 1)).min(60_000)));
    }

    /// The drop has been collected: it is held back for 3 s and its failures are forgotten.
    pub(crate) fn collected(&mut self, gid: u32, now: Instant) {
        self.skips.insert(gid, now + Duration::from_secs(3));
        self.failures.remove(&gid);
        self.taken.push(gid);
    }

    /// Given up on for now after failed tries.
    pub fn failed(&self, gid: u32, now: Instant) -> bool {
        self.failures.contains_key(&gid) && self.skipped(gid, now)
    }

    /// The character or the pet is after this drop.
    pub fn fetching(&self, gid: u32) -> bool {
        self.active.as_ref().is_some_and(|a| a.gid == gid) || self.pet_orders.fetching(gid)
    }

    pub fn skipped(&self, gid: u32, now: Instant) -> bool {
        self.skips.get(&gid).is_some_and(|t| now < *t)
    }

    // ── character ──────────────────────────────────────────────────────────

    fn char_allowed(&self, w: &World, refs: &RefView, p: &Pickup, e: &Entity) -> bool {
        if e.kind != Kind::Item || !owned(w, e) || !loot_rules::wants(p, refs, e) {
            return false;
        }
        let tf = refs.item(e.ref_id).map(|i| i.type_flags).unwrap_or(0);
        if p.by_pet(tf) && !(p.pet_or_character && pickup_pet(w).is_none()) {
            return false;
        }
        bag_room(w, e.ref_id, tf)
    }

    pub fn looting(&self) -> bool {
        self.active.is_some()
    }

    /// Start the next pickup, if a drop is wanted.
    pub fn begin(&mut self, w: &World, refs: &RefView, p: &Pickup, center: &crate::wire::Pos, radius: f32, now: Instant) -> Option<Frame> {
        if !p.enabled {
            return None;
        }
        let takes = |gid: u32, e: &Entity| !self.skipped(gid, now) && self.char_allowed(w, refs, p, e);
        let search = Search { from: &w.me.pos, reach: p.radius, area: Some((center, radius + p.radius)), takes: &takes };
        let Candidate { gid, away: d, .. } = loot_rules::next_drop(w, refs, &search)?;
        let e = &w.ents[&gid];
        let gold = e.gold > 0 || refs.item(e.ref_id).is_some_and(|i| loot_rules::gold_heap(i.type_flags));
        self.active = Some(Active {
            gid,
            ref_id: e.ref_id,
            gold,
            before: if gold { w.me.gold } else { bag_count(w, e.ref_id) },
            at: now,
            progress_at: now,
            best: d,
            attempts: 1,
            retry_at: None,
            gone_at: None,
            held: held(&w.bag, w.equipment_slots, e.ref_id),
        });
        Some(cmd::pickup(gid))
    }

    /// Some(frame) to send, Ok-while-busy as `true`, done as `false`.
    pub fn tick(&mut self, w: &World, refs: &RefView, p: &Pickup, now: Instant) -> (bool, Option<Frame>) {
        let Some(mut a) = self.active.take() else { return (false, None) };
        let gained = if a.gold { w.me.gold > a.before } else { bag_count(w, a.ref_id) > a.before };
        if gained {
            self.pickups += 1;
            if !a.gold {
                self.items += bag_count(w, a.ref_id).saturating_sub(a.before);
                let tier = seal(refs, a.ref_id);
                if tier > 0 {
                    self.sox += 1;
                    self.found.push((a.ref_id, tier, new_plus(&w.bag, w.equipment_slots, a.ref_id, &a.held)));
                }
            }
            self.collected(a.gid, now);
            return (true, None);
        }
        let Some(e) = w.ents.get(&a.gid) else {
            let gone = *a.gone_at.get_or_insert(now);
            if !loot_rules::gone(gone, now) {
                self.active = Some(a);
                return (true, None);
            }
            return (false, None);
        };
        if !p.enabled || !self.char_allowed(w, refs, p, e) {
            return (false, None);
        }
        let d = w.me.pos.dist(&e.pos).unwrap_or(f32::MAX);
        if d < a.best - 2.0 {
            a.best = d;
            a.progress_at = now;
        }
        if let Some(r) = a.retry_at {
            if now < r {
                self.active = Some(a);
                return (true, None);
            }
            a.attempts += 1;
            a.retry_at = None;
            a.at = now;
            a.progress_at = now;
            a.best = d;
            let gid = a.gid;
            self.active = Some(a);
            return (true, Some(cmd::pickup(gid)));
        }
        if !loot_rules::stalled(a.at, a.progress_at, now) {
            self.active = Some(a);
            return (true, None);
        }
        if a.attempts > p.retries {
            self.skip(a.gid, now);
            return (false, None);
        }
        a.retry_at = Some(loot_rules::again_at(now));
        self.active = Some(a);
        (true, None)
    }

    // ── pet ────────────────────────────────────────────────────────────────

    /// The pet's next command. `area`: drops only around the hunting spot, when given.
    pub fn pet_tick(&mut self, w: &World, refs: &RefView, p: &Pickup, area: Option<(&crate::wire::Pos, f32)>, now: Instant) -> Option<Frame> {
        pet_loot::tick(self, &PetView { w, refs, settings: p, area, now })
    }

    /// The game's own auto-grab ignores these filters: while `mode` has it, it is turned off first (3
    /// tries, 5 s apart). (Still on, the command to send).
    pub fn auto_grab_off(&mut self, pet_gid: u32, pet: &Pet, mode: u32, now: Instant) -> (bool, Option<Frame>) {
        if mode & AUTO_GRAB == 0 {
            self.pet_setup = None;
            return (false, None);
        }
        let s = self.pet_setup.get_or_insert((pet_gid, 0, now - Duration::from_secs(10)));
        if s.0 != pet_gid {
            *s = (pet_gid, 0, now - Duration::from_secs(10));
        }
        if s.1 < 3 && now.duration_since(s.2) >= Duration::from_secs(5) {
            s.1 += 1;
            s.2 = now;
            self.message = "turning the pet's auto-grab off".into();
            return (true, Some(cmd::pet_behavior(pet_gid, pet.band, mode & !AUTO_GRAB)));
        }
        (true, None)
    }
}
