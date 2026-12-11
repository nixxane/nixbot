//! What happens to an item in town: what the character must keep on hand, what goes to the storage,
//! what may be let go; and what needs the smith.
//!
//! Ported from the owner's JavaScript (`needed`, `depositItem`, `disposable`, `kept`, `repairable` /
//! `damaged`, `petClearable`). Cheap tests come before the type tests (`loot_rules`) where the order
//! does not change the answer.

use crate::{
    equip::PieceId,
    gear, loot, loot_rules,
    refs::{ItemRef, RefView},
    town::{self, Ctx, ItemRules},
    world::{Slot, World},
};

/// Arrows and bolts: an archer shoots them whether or not the round restocks them.
const AMMUNITION: [u32; 2] = [62, 10376];
/// The speed scroll.
const SPEED_SCROLL: u32 = 24198;

/// Return, reverse and similar scrolls.
fn return_like(tf: u32) -> bool {
    tf & 0x7FC == 0x1EC
}

/// A supply the round buys (potions, pills, ammunition).
fn restocked(rules: &ItemRules, ref_id: u32) -> bool {
    rules.settings.supplies.iter().any(|s| s.ref_id == ref_id) || rules.settings.ammo.iter().any(|a| a.1 == ref_id)
}

/// `_RARE`, `_MAGIC`, `_LEGEND` or `_MYTH` at the end of a codename, `_HONOR` after it allowed.
fn rare_codename(codename: &str) -> bool {
    let c = codename.to_ascii_uppercase();
    let c = c.strip_suffix("_HONOR").unwrap_or(&c);
    ["_RARE", "_MAGIC", "_LEGEND", "_MYTH"].iter().any(|s| c.ends_with(s))
}

/// What the gold storage character itself uses (town_round.rs keeper_stores): return-like scrolls
/// and what its own round restocks. Other potions and scrolls a depositor handed it are surplus.
pub(crate) fn own_need(rules: &ItemRules, ref_id: u32, item: &ItemRef) -> bool {
    return_like(item.type_flags) || restocked(rules, ref_id)
}

/// The character wants it on hand: it is neither sold nor stored from the bag.
pub(crate) fn on_hand(rules: &ItemRules, ref_id: u32, item: &ItemRef) -> bool {
    let tf = item.type_flags;
    return_like(tf)
        || ref_id == SPEED_SCROLL
        || AMMUNITION.contains(&ref_id)
        || restocked(rules, ref_id)
        || loot_rules::recovery_potion(tf)
        || loot_rules::cure_potion(tf)
}

/// The bag slots of the weapons the buff weapon cycle would wear: for each weapon kind set a buff needs and the worn
/// weapon does not fit, the one `gear::pick` takes (the lowest slot). Only that one: the cycle needs a single weapon,
/// and keeping every white rod picked up would fill the bag.
pub(crate) fn buff_slots(c: &Ctx) -> Vec<u8> {
    let worn = gear::tf_at(c.w, c.refs, gear::WEAPON_SLOT).map(|(_, tf)| tf).filter(|tf| gear::is_weapon(*tf));
    let mut out: Vec<u8> = vec![];
    for kinds in &c.s.buff_weapons {
        if worn.is_some_and(|tf| kinds.contains(&gear::weapon_kind(tf))) {
            continue;
        }
        if let Some(slot) = gear::pick(c.w, c.refs, kinds).filter(|k| !out.contains(k)) {
            out.push(slot);
        }
    }
    out
}

/// The bag item in this slot is kept for the buff weapon cycle: no town path sells, stores or wears it. Only the
/// automatic rules give way: an item rule "sell" or "store" the player set for this very item wins ("keep" already
/// keeps it).
pub(crate) fn buff_kept(c: &Ctx, slot: u8, ref_id: u32) -> bool {
    !c.s.buff_weapons.is_empty() && c.rules.act(ref_id).is_none() && buff_slots(c).iter().any(|k| c.w.bag.get(k).is_some_and(|s| *k == slot && s.ref_id == ref_id))
}

/// The same for a piece seen without its slot (auto-equip's candidates): it is the piece of a kept slot.
pub(crate) fn buff_kept_piece(c: &Ctx, p: &Slot) -> bool {
    !c.s.buff_weapons.is_empty() && c.rules.act(p.ref_id).is_none() && buff_slots(c).iter().any(|k| c.w.bag.get(k).is_some_and(|s| PieceId::from(s) == PieceId::from(p)))
}

/// It goes to the storage. `from_bag`: it lies in the character's bag (else the pet's).
pub fn to_storage(rules: &ItemRules, ref_id: u32, item: &ItemRef, from_bag: bool) -> bool {
    // An item rule decides first: store, any kind of item, except from the bag what the trip itself
    // needs; sell, keep or drop: never.
    match rules.act(ref_id) {
        Some("store") => return !(from_bag && on_hand(rules, ref_id, item)),
        Some(_) => return false,
        None => {}
    }
    let s = rules.settings;
    let sox = loot::seal_tier(&item.codename);
    let by_seal = s.store_sox && !(s.sell_star && sox == 1) && sox > 0;
    let by_level = ItemRules::required_level(item).is_some_and(|l| s.store_levels.iter().any(|(a, b)| l >= *a && l <= *b));
    if !by_seal && !by_level {
        return false;
    }
    if rules.name_kept(item) {
        return false;
    }
    loot_rules::equipment(item.type_flags)
}

/// Nothing speaks for keeping it.
pub(crate) fn may_go(rules: &ItemRules, ref_id: u32, item: &ItemRef) -> bool {
    // Gear marked for deposit is never sold; nothing on hand may go; a kept name stays.
    if on_hand(rules, ref_id, item) || rules.name_kept(item) || to_storage(rules, ref_id, item, false) {
        return false;
    }
    let s = rules.settings;
    let tf = item.type_flags;
    // Rarity 2 covers the seal tiers; plus and blue options do not protect ordinary gear; an unknown
    // rarity keeps it rather than guess.
    let star_sold = s.sell_star && loot::seal_tier(&item.codename) == 1;
    if !star_sold && (!matches!(item.fields.rarity, Some(0 | 1)) || rare_codename(&item.codename)) && loot_rules::equipment(tf) {
        return false;
    }
    true
}

/// An item of this loot category (`loot::category`) is stored rather than sold.
pub(crate) fn stored_category(category: &str) -> bool {
    matches!(category, "elixirs" | "magicStones" | "attrStones")
}

/// The magic options of a piece: (name, amount) of those the references name.
pub(crate) fn options<'a>(refs: &'a RefView, s: &Slot) -> Vec<(&'a str, u32)> {
    s.magic.iter().filter_map(|v| refs.magic((v & 0xFFFF) as u32).map(|n| (n, (v >> 32) as u32))).collect()
}

/// A worn piece has lost durability the smith can give back.
pub(crate) fn repairable(w: &World, refs: &RefView) -> bool {
    w.bag.range(..w.equipment_slots).any(|(_, s)| {
        let (Some(d), Some(i)) = (s.durability, refs.item(s.ref_id)) else { return false };
        let Some(max) = town::max_durability(s, i).filter(|m| *m > 0) else { return false };
        d < max && smith_repairs(refs, s, i)
    })
}

/// The smith repairs this piece: its type, `can_repair`, its options.
pub(crate) fn smith_repairs(refs: &RefView, s: &Slot, i: &ItemRef) -> bool {
    let family = (i.type_flags >> 7) & 15;
    if !i.fields.can_repair || matches!(family, 5 | 7 | 12) {
        return false;
    }
    if options(refs, s).iter().any(|(n, a)| *n == "MATTR_NOT_REPARABLE" || (*n == "MATTR_REPAIR" && *a <= 1)) {
        return false;
    }
    loot_rules::equipment(i.type_flags)
}

/// The pickup pet's bag is so full that the town's use of it is worth a trip.
pub fn pet_full(c: &Ctx) -> bool {
    let Some((_, pet, _)) = loot::pickup_pet(c.w) else { return false };
    let free = (pet.capacity as usize).saturating_sub(pet.bag.len());
    if free > c.s.pet_free {
        return false;
    }
    // Full of protected things is no reason: a visit must be able to sell or store one of them.
    pet.bag.values().any(|s| c.refs.item(s.ref_id).is_some_and(|i| c.rules.sellable(s.ref_id, i) || c.rules.eligible(s.ref_id, i)))
}
