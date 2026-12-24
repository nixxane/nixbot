//! The pickup pet as collector, beside hunting (it never holds the hunt up).

use std::time::{Duration, Instant};

use crate::{
    cmd::{self, Frame},
    loot::{self, Looter, Pickup},
    loot_rules::{self, Search},
    refs::RefView,
    wire::Pos,
    world::{Entity, Kind, Pet, World},
};

/// How far from the pet a drop may lie.
pub const PET_REACH: f32 = 500.0;
/// Coming nearer by more than this is progress.
const PROGRESS: f32 = 2.0;
/// The gap before a new order (writer's choice in 0.2-1 s: half a second keeps the pet from being
/// sent a stream of orders, yet it hardly waits between drops).
pub const ORDER_GAP: Duration = Duration::from_millis(500);

/// One pickup the pet was told to make.
#[derive(Debug, Clone)]
struct Order {
    pet: u32,
    gid: u32,
    ref_id: u32,
    gold: bool,
    /// The gold, or the count of this item in the pet's bag, at the order.
    before: u64,
    /// The pet's bag slots already holding this item.
    held: Vec<u8>,
    at: Instant,
    progress_at: Instant,
    best: f32,
    attempts: u32,
    retry_at: Option<Instant>,
    gone_at: Option<Instant>,
}

/// What the pet has been told to fetch.
#[derive(Default)]
pub struct PetOrders {
    order: Option<Order>,
    /// When the last order went out.
    sent_at: Option<Instant>,
}

impl PetOrders {
    pub fn fetching(&self, gid: u32) -> bool {
        self.order.as_ref().is_some_and(|o| o.gid == gid)
    }
}

/// What the pet looter looks at. `area`: drops only within this of the hunting spot (and the pickup
/// radius), when given.
pub struct PetView<'a> {
    pub w: &'a World,
    pub refs: &'a RefView,
    pub settings: &'a Pickup,
    pub area: Option<(&'a Pos, f32)>,
    pub now: Instant,
}

fn pet_count(pet: &Pet, ref_id: u32) -> u64 {
    pet.bag.values().filter(|s| s.ref_id == ref_id).map(|s| s.qty as u64).sum()
}

fn free_slots(pet: &Pet) -> usize {
    (0..pet.capacity).filter(|s| !pet.bag.contains_key(s)).count()
}

/// The pet's bag has room for this item.
pub(crate) fn room(pet: &Pet, ref_id: u32, tf: u32) -> bool {
    loot_rules::has_room(tf, free_slots(pet), pet_count(pet, ref_id) > 0)
}

fn type_word(refs: &RefView, e: &Entity) -> Option<u32> {
    refs.item(e.ref_id).map(|i| i.type_flags)
}

fn is_gold(refs: &RefView, e: &Entity) -> bool {
    e.gold > 0 || type_word(refs, e).is_some_and(loot_rules::gold_heap)
}

/// The pet may fetch this drop (settings, owner, kind, room), apart from where it lies.
fn fetchable(v: &PetView, pet: &Pet, e: &Entity) -> bool {
    if e.kind != Kind::Item || !loot::owned(v.w, e) || !loot_rules::wants(v.settings, v.refs, e) {
        return false;
    }
    let Some(tf) = type_word(v.refs, e) else { return false };
    v.settings.by_pet(tf) && room(pet, e.ref_id, tf)
}

/// The next command for the pet. It keeps `looter`'s totals, finds, skipped drops and message, and
/// turns the pet's own grabbing off first (`Looter::auto_grab_off`).
pub fn tick(looter: &mut Looter, v: &PetView) -> Option<Frame> {
    let (w, p, now) = (v.w, v.settings, v.now);
    if !p.enabled || !p.pet_mode() || w.me.dead {
        looter.pet_orders.order = None;
        return None;
    }
    let Some((pet_gid, pet, pet_e)) = loot::pickup_pet(w) else {
        looter.pet_orders.order = None;
        looter.message = "no pickup pet out".into();
        return None;
    };
    // The behaviour word not known yet: wait for it, keeping an order under way.
    let Some(mode) = pet.command_mode else {
        looter.message = "waiting for the pet's behaviour".into();
        return None;
    };
    let (grabbing, f) = looter.auto_grab_off(pet_gid, pet, mode, now);
    if grabbing {
        looter.pet_orders.order = None;
        return f;
    }
    // An order belongs to the pet it was given to.
    if looter.pet_orders.order.as_ref().is_some_and(|o| o.pet != pet_gid) {
        looter.pet_orders.order = None;
    }
    if let Some(mut o) = looter.pet_orders.order.take() {
        let gained = if o.gold { w.me.gold > o.before } else { pet_count(pet, o.ref_id) > o.before };
        if gained {
            looter.pet_pickups += 1;
            if !o.gold {
                looter.items += pet_count(pet, o.ref_id).saturating_sub(o.before);
                let tier = loot::seal(v.refs, o.ref_id);
                if tier > 0 {
                    looter.sox += 1;
                    looter.found.push((o.ref_id, tier, loot::new_plus(&pet.bag, 0, o.ref_id, &o.held)));
                }
            }
            looter.collected(o.gid, now);
        } else if let Some(e) = w.ents.get(&o.gid) {
            o.gone_at = None;
            let d = pet_e.pos.dist(&e.pos);
            if !fetchable(v, pet, e) || d.is_none_or(|d| d > PET_REACH) {
                // No longer to be fetched: another may be chosen.
            } else {
                let d = d.unwrap_or(f32::MAX);
                if d < o.best - PROGRESS {
                    o.best = d;
                    o.progress_at = now;
                }
                if let Some(r) = o.retry_at {
                    if now < r {
                        looter.pet_orders.order = Some(o);
                        return None;
                    }
                    o.attempts += 1;
                    o.retry_at = None;
                    o.at = now;
                    o.progress_at = now;
                    o.best = d;
                    let gid = o.gid;
                    looter.pet_orders.order = Some(o);
                    looter.pet_orders.sent_at = Some(now);
                    return Some(cmd::pet_pickup(pet_gid, gid));
                }
                if !loot_rules::stalled(o.at, o.progress_at, now) {
                    looter.pet_orders.order = Some(o);
                    return None;
                }
                if o.attempts > p.retries {
                    looter.skip(o.gid, now);
                } else {
                    o.retry_at = Some(loot_rules::again_at(now));
                    looter.pet_orders.order = Some(o);
                    return None;
                }
            }
        } else {
            // Out of view: the gain may still come.
            let since = *o.gone_at.get_or_insert(now);
            if !loot_rules::gone(since, now) {
                looter.pet_orders.order = Some(o);
                return None;
            }
        }
    }
    // No order under way.
    looter.message = format!("pet ready, {} free slots", free_slots(pet));
    if looter.pet_orders.sent_at.is_some_and(|t| now < t + ORDER_GAP) {
        return None;
    }
    let area = v.area.map(|(c, r)| (c, r + p.radius));
    let skipped = |gid: u32| looter.skipped(gid, now);
    let takes = |gid: u32, e: &Entity| !skipped(gid) && fetchable(v, pet, e);
    let search = Search { from: &pet_e.pos, reach: PET_REACH, area, takes: &takes };
    let c = loot_rules::next_drop(w, v.refs, &search)?;
    let e = &w.ents[&c.gid];
    let gold = is_gold(v.refs, e);
    looter.pet_orders.order = Some(Order {
        pet: pet_gid,
        gid: c.gid,
        ref_id: e.ref_id,
        gold,
        before: if gold { w.me.gold } else { pet_count(pet, e.ref_id) },
        held: loot::held(&pet.bag, 0, e.ref_id),
        at: now,
        progress_at: now,
        best: c.away,
        attempts: 1,
        retry_at: None,
        gone_at: None,
    });
    looter.pet_orders.sent_at = Some(now);
    looter.message = format!("pet fetching drop {:#x}", c.gid);
    Some(cmd::pet_pickup(pet_gid, c.gid))
}
