//! Reasons for a trip to town (town_return.rs): SPEC.md section 6, acceptance tests 28 to 33.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use nix_native::{
    refs::{self, ItemFields, ItemRef, ObjRef, RefView},
    town::{Ctx, ItemRules, Supply, TownSettings},
    town_return::{TripReason, TripReasons},
    wire::Pos,
    world::{Entity, Kind, Pet, Slot, World},
};

const ME: u32 = 100_003;
const PET: u32 = 500_001;
const PET_REF: u32 = 9001;
const HP: u32 = 8;
const LOOT: u32 = 900_001;
const JUNK: u32 = 900_002;
const SWORD: u32 = 900_003;

fn item(tf: u32, name: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: "ITEM_X".into(), params: [0; 4], fields: ItemFields { rarity: Some(0), can_sell: Some(1), max_stack: 1000, ..Default::default() } }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(HP, item(0x08EC, "HP potion"));
    r.local.items.insert(LOOT, item(0x2C | (6 << 7) | (3 << 11), "Loot"));
    r.local.items.insert(JUNK, item(0x6C | (13 << 7), "Junk"));
    r.local.items.insert(SWORD, item(0x2C | (6 << 7) | (2 << 11), "Sword"));
    r.local.objs.insert(PET_REF, ObjRef { kind: "cos".into(), tid_word: 0x1C6 | (4 << 11), name: "Grab pet".into(), level: 1 });
    r
}

fn settings() -> TownSettings {
    TownSettings { enabled: true, pet_full: true, pet_free: 1, broken: true, supplies: vec![Supply { kind: "hp", ref_id: HP, low: 20, target: 300 }], ..Default::default() }
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.level = 20;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.pos = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(13, Slot { ref_id: HP, qty: 200, ..Default::default() });
    w
}

fn fill_bag(w: &mut World) {
    for k in w.equipment_slots..w.inventory_slots {
        w.bag.entry(k).or_insert(Slot { ref_id: 10376, qty: 1, ..Default::default() });
    }
}

fn pet(w: &mut World, items: &[u32]) {
    let bag = items.iter().enumerate().map(|(k, r)| (k as u8, Slot { ref_id: *r, qty: 1, ..Default::default() })).collect();
    w.pets.insert(PET, Pet { ref_id: PET_REF, band: 4, hp: 500, capacity: items.len() as u8, bag, dead: false, command_mode: None });
    w.ents.insert(PET, Entity { ref_id: PET_REF, kind: Kind::Cos, pos: w.me.pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: Some(ME) });
}

/// Rules: the pet's loot sells by an item rule (so no loot rule is asked); the junk is kept.
fn acts() -> HashMap<u32, (String, String)> {
    HashMap::from([(LOOT, ("yes".into(), "sell".into())), (JUNK, ("yes".into(), "keep".into()))])
}

struct T {
    w: World,
    r: RefView,
    s: TownSettings,
    a: HashMap<u32, (String, String)>,
    tr: TripReasons,
    now: Instant,
}

impl T {
    fn new(w: World) -> T {
        T { w, r: refs(), s: settings(), a: acts(), tr: TripReasons::default(), now: Instant::now() }
    }
    fn ctx(&self) -> Ctx<'_> {
        Ctx { w: &self.w, refs: &self.r, nav: None, s: &self.s, rules: ItemRules { settings: &self.s, by_item: &self.a }, now: self.now }
    }
    fn due(&mut self) -> Option<TripReason> {
        let c = Ctx { w: &self.w, refs: &self.r, nav: None, s: &self.s, rules: ItemRules { settings: &self.s, by_item: &self.a }, now: self.now };
        self.tr.watch(&c, true);
        self.tr.due(&c)
    }
    fn after_round(&mut self) {
        let c = Ctx { w: &self.w, refs: &self.r, nav: None, s: &self.s, rules: ItemRules { settings: &self.s, by_item: &self.a }, now: self.now };
        self.tr.after_round(&c);
    }
    fn pass(&mut self, secs: u64) {
        self.now += Duration::from_secs(secs);
    }
}

/// 28. Bag and pet both full: the bag is named. After the visit both still full: none for 20
/// minutes, then the bag again; a level gained earlier: at once.
#[test]
fn a_full_bag_is_named_then_held_back_for_twenty_minutes() {
    let mut w = world();
    fill_bag(&mut w);
    pet(&mut w, &[LOOT, LOOT]);
    let mut t = T::new(w);
    assert_eq!(t.due(), Some(TripReason::BagFull));
    assert!(t.ctx().s.pet_full && nix_native::town_rules::pet_full(&t.ctx()));
    assert!(TripReason::BagFull.text(&t.ctx()).contains("bag"));
    t.after_round();
    assert_eq!(t.due(), None);
    t.pass(19 * 60);
    assert_eq!(t.due(), None);
    t.pass(61);
    assert_eq!(t.due(), Some(TripReason::BagFull));
    // A level gained: at once.
    let mut w = world();
    fill_bag(&mut w);
    pet(&mut w, &[LOOT, LOOT]);
    let mut t = T::new(w);
    t.after_round();
    t.pass(60);
    assert_eq!(t.due(), None);
    t.w.me.level += 1;
    assert_eq!(t.due(), Some(TripReason::BagFull));
}

/// 28, the pet alone: named once the bag has room.
#[test]
fn a_full_pet_is_a_reason() {
    let mut w = world();
    pet(&mut w, &[LOOT, LOOT]);
    let mut t = T::new(w);
    assert_eq!(t.due(), Some(TripReason::PetFull));
    t.s.pet_full = false;
    assert_eq!(t.due(), None);
}

/// 29. Potions still low after a visit: none; potions filled, then low again: a reason.
#[test]
fn low_potions_after_a_visit_wait_until_filled_once() {
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    let mut t = T::new(w);
    assert_eq!(t.due(), Some(TripReason::Potions));
    t.after_round();
    assert_eq!(t.due(), None);
    t.pass(3600);
    assert_eq!(t.due(), None, "until false once, however long");
    t.w.bag.get_mut(&13).unwrap().qty = 300;
    assert_eq!(t.due(), None);
    t.w.bag.get_mut(&13).unwrap().qty = 10;
    assert_eq!(t.due(), Some(TripReason::Potions));
}

/// 30. `hold` on potions, then the end of the visit: a reason again 10 minutes later.
#[test]
fn a_hold_before_the_end_of_a_visit_lasts_ten_minutes() {
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    let mut t = T::new(w);
    t.tr.hold(TripReason::Potions);
    t.after_round();
    assert_eq!(t.due(), None);
    t.pass(9 * 60 + 50);
    assert_eq!(t.due(), None);
    t.pass(11);
    assert_eq!(t.due(), Some(TripReason::Potions));
    // A new level ends a hold at once.
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    let mut t = T::new(w);
    t.tr.hold(TripReason::Potions);
    assert_eq!(t.due(), None);
    t.pass(60);
    t.w.me.level += 1;
    assert_eq!(t.due(), Some(TripReason::Potions));
    // The time starts when the reason is next looked at.
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    let mut t = T::new(w);
    t.tr.hold(TripReason::Potions);
    t.pass(20 * 60);
    assert_eq!(t.due(), None);
}

/// A broke leveler: the low-potion hold lasts its 10 minutes even when its gold dips under the
/// leveling potion gold for a while (the reason false) and comes back.
#[test]
fn a_broke_levelers_potion_hold_outlasts_a_dip_in_gold() {
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    w.me.gold = 1500;
    let mut t = T::new(w);
    t.s.leveling = true;
    t.tr.hold(TripReason::Potions);
    t.after_round();
    assert_eq!(t.due(), None, "held after the broke visit");
    t.pass(30);
    t.w.me.gold = 600; // gear bought: under LEVELING_POTION_GOLD, low potions no reason
    assert_eq!(t.due(), None);
    t.pass(30);
    t.w.me.gold = 1100; // a monster's gold: the reason is true again
    assert_eq!(t.due(), None, "still held: not back to town at once");
    t.pass(8 * 60); // 9 minutes since the hold began
    assert_eq!(t.due(), None);
    t.pass(61);
    assert_eq!(t.due(), Some(TripReason::Potions), "after its 10 minutes");
}

/// 31. Bag held back and weapon broken: the weapon is named.
#[test]
fn a_held_reason_does_not_hide_the_next() {
    let mut w = world();
    fill_bag(&mut w);
    let mut t = T::new(w);
    assert_eq!(t.due(), Some(TripReason::BagFull));
    t.after_round();
    assert_eq!(t.due(), None);
    t.w.bag.insert(6, Slot { ref_id: SWORD, qty: 1, durability: Some(0), ..Default::default() });
    assert_eq!(t.due(), Some(TripReason::WeaponBroken));
    t.s.broken = false;
    assert_eq!(t.due(), None);
}

/// 31, the same with potions after the bag (no loot rule needed).
#[test]
fn a_held_bag_does_not_hide_low_potions() {
    let mut w = world();
    fill_bag(&mut w);
    let mut t = T::new(w);
    t.after_round();
    assert_eq!(t.due(), None);
    t.w.bag.get_mut(&13).unwrap().qty = 10;
    assert_eq!(t.due(), Some(TripReason::Potions));
    assert!(TripReason::Potions.text(&t.ctx()).contains("hp"));
}

/// 32. No experience for the set 10 minutes, but dead in between: not yet.
#[test]
fn no_experience_counts_only_alive() {
    let mut t = T::new(world());
    t.s.no_xp_min = Some(10);
    assert_eq!(t.due(), None);
    t.pass(6 * 60);
    assert_eq!(t.due(), None);
    // Dead a moment: the clock starts again.
    t.w.me.dead = true;
    assert_eq!(t.due(), None);
    t.w.me.dead = false;
    t.pass(1);
    assert_eq!(t.due(), None);
    t.pass(5 * 60);
    assert_eq!(t.due(), None, "11 minutes out, but dead 5 minutes ago");
    t.pass(5 * 60);
    assert_eq!(t.due(), Some(TripReason::NoExperience));
    assert!(TripReason::NoExperience.text(&t.ctx()).contains("10 minutes"));
    // Experience came: none.
    t.w.me.exp += 5;
    assert_eq!(t.due(), None);
    // The periodic trip, from when it went out; after a visit the clock starts again.
    let mut t = T::new(world());
    t.s.every_min = Some(30);
    assert_eq!(t.due(), None);
    t.pass(30 * 60);
    assert_eq!(t.due(), Some(TripReason::Periodic));
    t.after_round();
    assert_eq!(t.due(), None);
    t.pass(29 * 60);
    assert_eq!(t.due(), None);
}

/// 33. Pet full of items with a keep rule: none.
#[test]
fn a_pet_full_of_kept_things_is_no_reason() {
    let mut w = world();
    pet(&mut w, &[JUNK, JUNK]);
    let mut t = T::new(w);
    assert_eq!(t.due(), None);
    assert!(!nix_native::town_rules::pet_full(&t.ctx()));
}

/// Finding 4: potions still low after a visit, then a level: still none (a level releases only the bag
/// and the pet).
#[test]
fn a_level_does_not_release_low_potions() {
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    let mut t = T::new(w);
    t.after_round();
    t.w.me.level += 1;
    assert_eq!(t.due(), None);
    // The same for ammunition.
    let mut t = T::new(world());
    t.s.ammo = vec![("arrow", 62, 200, 2000)];
    t.after_round();
    t.w.me.level += 1;
    assert_eq!(t.due(), None);
}

/// s4: a hold looked at more than 10 minutes ago, the visit ends with the reason still true: none at
/// once.
#[test]
fn an_old_hold_gives_way_to_the_hold_after_a_visit() {
    let mut w = world();
    w.bag.get_mut(&13).unwrap().qty = 10;
    let mut t = T::new(w);
    t.tr.hold(TripReason::Potions);
    assert_eq!(t.due(), None);
    t.pass(11 * 60);
    t.after_round();
    assert_eq!(t.due(), None);
    t.pass(3600);
    assert_eq!(t.due(), None, "until false once");
}

/// The bag: two free slots are no reason, one is.
#[test]
fn the_bag_counts_from_one_free_slot() {
    let mut w = world();
    fill_bag(&mut w);
    w.bag.remove(&44);
    w.bag.remove(&43);
    let mut t = T::new(w);
    assert_eq!(t.due(), None);
    t.w.bag.insert(43, Slot { ref_id: 10376, qty: 1, ..Default::default() });
    assert_eq!(t.due(), Some(TripReason::BagFull));
}

/// The clocks do not run while not hunting.
#[test]
fn the_clocks_run_only_while_hunting() {
    let mut t = T::new(world());
    t.s.no_xp_min = Some(10);
    t.s.every_min = Some(10);
    for _ in 0..20 {
        // Not hunting (in town, walking back): the clocks are reset.
        let mut tr = std::mem::take(&mut t.tr);
        let c = t.ctx();
        tr.watch(&c, false);
        assert_eq!(tr.due(&c), None);
        t.tr = tr;
        t.pass(60);
    }
    assert_eq!(t.due(), None);
}

/// A weapon at 1 durability is not broken.
#[test]
fn a_weapon_almost_broken_is_no_reason() {
    let mut t = T::new(world());
    t.w.bag.insert(6, Slot { ref_id: SWORD, qty: 1, durability: Some(1), ..Default::default() });
    assert_eq!(t.due(), None);
}

/// Worn gear at exactly the setting is no reason; below it is.
#[test]
fn gear_wear_counts_below_the_setting() {
    let mut t = T::new(world());
    let i = t.r.local.items.get_mut(&SWORD).unwrap();
    i.fields.can_repair = true;
    i.fields.variance_int_min = Some(100);
    i.fields.variance_int_max = Some(100);
    // 25 of 100 is exactly 25% (no rounding in the way).
    t.s.wear_pct = Some(25.0);
    t.w.bag.insert(6, Slot { ref_id: SWORD, qty: 1, durability: Some(25), ..Default::default() });
    assert_eq!(t.due(), None);
    t.w.bag.get_mut(&6).unwrap().durability = Some(24);
    assert_eq!(t.due(), Some(TripReason::GearWorn));
}

/// pet_free at equality: that many free slots or fewer is full.
#[test]
fn pet_free_at_equality_is_full() {
    let mut w = world();
    pet(&mut w, &[LOOT, LOOT]);
    w.pets.get_mut(&PET).unwrap().capacity = 3;
    let t = T::new(w);
    assert!(nix_native::town_rules::pet_full(&t.ctx()));
    let mut w = world();
    pet(&mut w, &[LOOT, LOOT]);
    w.pets.get_mut(&PET).unwrap().capacity = 4;
    let t = T::new(w);
    assert!(!nix_native::town_rules::pet_full(&t.ctx()));
}

/// Off: never; worn gear below the setting, an unknown maximum no reason.
#[test]
fn off_is_never_and_gear_wear_needs_a_known_maximum() {
    let mut w = world();
    fill_bag(&mut w);
    let mut t = T::new(w);
    t.s.enabled = false;
    assert_eq!(t.due(), None);
    // Ammunition at or below its low mark.
    let mut t = T::new(world());
    t.s.ammo = vec![("arrow", 62, 200, 2000)];
    t.w.bag.insert(20, Slot { ref_id: 62, qty: 200, ..Default::default() });
    assert_eq!(t.due(), Some(TripReason::Ammunition));
    t.w.bag.get_mut(&20).unwrap().qty = 201;
    assert_eq!(t.due(), None);
}
