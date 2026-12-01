//! SPEC §4 acceptance tests: the pickup pet (pet_loot.rs) through `Looter::pet_tick`.

use std::time::{Duration, Instant};

use nix_native::{
    cmd,
    loot::{Looter, Pickup},
    pet_loot,
    refs::{self, ItemRef, ObjRef, RefView},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const ME: u32 = 100_003;
const PET: u32 = 500_001;
const PET2: u32 = 500_002;
const PET_REF: u32 = 9001;
const SWORD: u32 = 3000;
const MOON: u32 = 3001;
const GOLD: u32 = 1;
const POTION: u32 = 8;
const POTION2: u32 = 9;

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0; 4], fields: Default::default() }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.objs.insert(PET_REF, ObjRef { kind: "cos".into(), tid_word: 0x1C6 | (4 << 11), name: "Grab pet".into(), level: 1 });
    r.local.items.insert(SWORD, item(0x2C | (1 << 7), "Blade", "ITEM_CH_SWORD_08"));
    r.local.items.insert(MOON, item(0x2C | (1 << 7), "Moon Blade", "ITEM_CH_SWORD_08_B_RARE"));
    r.local.items.insert(GOLD, item(0x60 | 0x280 | 0xC, "Gold", "ITEM_ETC_GOLD_01"));
    r.local.items.insert(POTION, item(0x08EC, "HP potion", "ITEM_ETC_HP_POTION_05"));
    r.local.items.insert(POTION2, item(0x08EC, "MP potion", "ITEM_ETC_MP_POTION_05"));
    r
}

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn ground(ref_id: u32, x: f32) -> Entity {
    Entity { ref_id, kind: Kind::Item, pos: at(x), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None }
}

/// 0x3158 for a band-4 pickup pet (as tests/loot.rs builds it).
fn pet_record(gid: u32, mode: u32, capacity: u8, items: &[(u8, u32, u16)]) -> Vec<u8> {
    let mut p = vec![];
    p.extend_from_slice(&gid.to_le_bytes());
    p.extend_from_slice(&PET_REF.to_le_bytes());
    p.extend_from_slice(&500u32.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&mode.to_le_bytes());
    p.extend_from_slice(&3u16.to_le_bytes());
    p.extend_from_slice(b"Pip");
    p.push(capacity);
    p.push(items.len() as u8);
    for (slot, r, qty) in items {
        p.push(*slot);
        p.extend_from_slice(&r.to_le_bytes());
        p.extend_from_slice(&qty.to_le_bytes());
    }
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(30);
    p
}

fn add_pet(w: &mut World, r: &RefView, gid: u32, mode: u32, capacity: u8, items: &[(u8, u32, u16)]) {
    w.apply(0x3158, &pet_record(gid, mode, capacity, items), r);
    let mut pet = ground(PET_REF, 1010.0);
    pet.kind = Kind::Cos;
    pet.owner_gid = Some(ME);
    w.ents.insert(gid, pet);
}

fn world(r: &RefView) -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.pos = at(1000.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    add_pet(&mut w, r, PET, 0, 6, &[]);
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
    w
}

fn pickup() -> Pickup {
    let mut p = Pickup { enabled: true, collector_pet: true, radius: 300.0, retries: 2, ..Default::default() };
    for k in ["gold", "equipment", "potions"] {
        p.kinds.insert(k.into(), true);
    }
    p
}

fn put(w: &mut World, pet: u32, slot: u8, ref_id: u32, qty: u32, plus: u8) {
    w.pets.get_mut(&pet).unwrap().bag.insert(slot, Slot { ref_id, qty, plus, ..Default::default() });
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

/// 1. Sealed tiers alike: the nearer first; counted by the bag and the gold.
#[test]
fn the_nearer_first_then_counted() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(70, ground(GOLD, 1070.0));
    w.ents.insert(40, ground(SWORD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 40)));
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 500)), None, "one order at a time");
    put(&mut w, PET, 0, SWORD, 1, 0);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), Some(cmd::pet_pickup(PET, 70)));
    w.me.gold += 500;
    l.pet_tick(&w, &r, &p, None, ms(t0, 2000));
    assert_eq!((l.items, l.pet_pickups, l.sox), (1, 2, 0));
    assert!(l.message.contains("free"), "{}", l.message);
}

/// 2. A full bag: only a stack it holds.
#[test]
fn a_full_bag_takes_only_what_stacks_on() {
    let r = refs();
    let mut w = World::default();
    w.me.gid = ME;
    w.me.pos = at(1000.0);
    add_pet(&mut w, &r, PET, 0, 1, &[(0, POTION, 20)]);
    w.ents.insert(7, ground(POTION2, 1020.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), None);
    w.ents.insert(8, ground(POTION, 1060.0));
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 8)));
}

/// 3. Who collects a kind.
#[test]
fn the_kind_goes_to_its_collector() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let mut p = pickup();
    p.by.insert("equipment".into(), "character".into());
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, None, Instant::now()), None);
    let mut p = pickup();
    p.collector_pet = false;
    p.by.insert("equipment".into(), "pet".into());
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, None, Instant::now()), Some(cmd::pet_pickup(PET, 7)));
    w.ents.insert(7, ground(GOLD, 1040.0));
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, None, Instant::now()), None, "gold is the character's here");
}

/// 4. A Moon sword +3 in a new slot.
#[test]
fn a_sealed_find_is_recorded_with_its_plus() {
    let r = refs();
    let mut w = world(&r);
    put(&mut w, PET, 0, MOON, 1, 7);
    w.ents.insert(7, ground(MOON, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 7)));
    put(&mut w, PET, 2, MOON, 1, 3);
    l.pet_tick(&w, &r, &p, None, ms(t0, 1000));
    assert_eq!(l.found, vec![(MOON, 2, Some(3))]);
    assert_eq!((l.sox, l.items), (1, 1));
}

/// 5. Out of view: counted when the bag rises later; else the next after 1.5 s.
#[test]
fn a_vanished_drop_waits_for_its_receipt() {
    let r = refs();
    let p = pickup();
    let t0 = Instant::now();
    for rises in [true, false] {
        let mut w = world(&r);
        w.ents.insert(7, ground(SWORD, 1040.0));
        w.ents.insert(8, ground(SWORD, 1200.0));
        let mut l = Looter::default();
        assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 7)));
        w.ents.remove(&7);
        assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), None);
        if rises {
            put(&mut w, PET, 0, SWORD, 1, 0);
            l.pet_tick(&w, &r, &p, None, ms(t0, 2000));
            assert_eq!(l.pet_pickups, 1);
        } else {
            assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2400)), None, "1.4 s gone");
            assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2500)), Some(cmd::pet_pickup(PET, 8)));
            assert_eq!(l.pet_pickups, 0);
        }
    }
}

/// 6. Retries 1: two orders, then skipped and another chosen.
#[test]
fn a_drop_never_reached_is_skipped_after_its_retries() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    w.ents.insert(8, ground(SWORD, 1300.0));
    let mut p = pickup();
    p.retries = 1;
    let mut l = Looter::default();
    let t0 = Instant::now();
    let mut orders = vec![];
    for n in (0..30_000).step_by(100) {
        if let Some(f) = l.pet_tick(&w, &r, &p, None, ms(t0, n)) {
            orders.push((f, n));
        }
    }
    let to7: Vec<u64> = orders.iter().filter(|(f, _)| *f == cmd::pet_pickup(PET, 7)).map(|(_, n)| *n).collect();
    assert_eq!(to7.len(), 2, "{orders:?}");
    assert_eq!(to7[1], 8700, "again 0.7 s after 8 s without coming nearer");
    assert!(orders.iter().any(|(f, n)| *f == cmd::pet_pickup(PET, 8) && *n > to7[1]), "{orders:?}");
    assert!(l.skipped(7, ms(t0, 17_000)));
    // Coming nearer by more than 2 is progress (the stall's 8 s start again); by 1.5 it is not.
    for (step, again_at) in [(2.5f32, 13_700u64), (1.5, 8700)] {
        let mut w = world(&r);
        w.ents.insert(7, ground(SWORD, 1400.0));
        let mut l = Looter::default();
        assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
        let mut again = None;
        for n in (100..20_000).step_by(100) {
            if n == 5000 {
                w.ents.get_mut(&PET).unwrap().pos.x += step;
            }
            if l.pet_tick(&w, &r, &p, None, ms(t0, n)).is_some() {
                again = Some(n);
                break;
            }
        }
        assert_eq!(again, Some(again_at), "nearer by {step}");
    }
}

/// 7. Another pet: its own order, nothing counted for the old.
#[test]
fn a_new_pet_starts_anew() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 7)));
    w.pets.remove(&PET);
    w.ents.remove(&PET);
    add_pet(&mut w, &r, PET2, 0, 6, &[]);
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
    // The new pet already holds one sword: its count, not the old pet's, is the base.
    put(&mut w, PET2, 0, SWORD, 1, 0);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), Some(cmd::pet_pickup(PET2, 7)));
    assert_eq!(l.pet_pickups, 0);
}

/// 8. Within 500 of the pet and in the area.
#[test]
fn reach_and_area() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1490.0));
    let p = pickup();
    let spot = at(1010.0);
    // The area: 50 + the 300 pickup radius.
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, Some((&spot, 50.0)), Instant::now()), None);
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, Some((&spot, 200.0)), Instant::now()), Some(cmd::pet_pickup(PET, 7)));
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, None, Instant::now()), Some(cmd::pet_pickup(PET, 7)));
    w.ents.insert(7, ground(SWORD, 1520.0));
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, None, Instant::now()), None, "beyond 500 of the pet");
    assert_eq!(pet_loot::PET_REACH, 500.0);
}

/// 9. The behaviour word: unknown, auto-grab on, off, on again.
#[test]
fn auto_grab_is_turned_off_first() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let p = pickup();
    let t0 = Instant::now();
    w.pets.get_mut(&PET).unwrap().command_mode = None;
    let mut l = Looter::default();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), None);
    w.pets.get_mut(&PET).unwrap().command_mode = Some(129);
    let count = |l: &mut Looter, w: &World, from: u64, to: u64| {
        let mut frames = vec![];
        for n in (from..to).step_by(500) {
            if let Some(f) = l.pet_tick(w, &r, &p, None, ms(t0, n)) {
                frames.push(f);
            }
        }
        frames
    };
    let first = count(&mut l, &w, 1000, 30_000);
    assert_eq!(first, vec![cmd::pet_behavior(PET, 4, 1); 3], "the switch-off frame, three tries, no order");
    w.pets.get_mut(&PET).unwrap().command_mode = Some(1);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 30_000)), Some(cmd::pet_pickup(PET, 7)));
    w.pets.get_mut(&PET).unwrap().command_mode = Some(129);
    let again = count(&mut l, &w, 30_500, 60_000);
    assert_eq!(again, vec![cmd::pet_behavior(PET, 4, 1); 3], "three more tries");
}

/// An unknown behaviour word alone does not forget an order under way.
#[test]
fn an_unknown_word_keeps_the_order() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    w.pets.get_mut(&PET).unwrap().command_mode = None;
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), None);
    w.pets.get_mut(&PET).unwrap().command_mode = Some(0);
    put(&mut w, PET, 0, SWORD, 1, 0);
    l.pet_tick(&w, &r, &p, None, ms(t0, 2000));
    assert_eq!(l.pet_pickups, 1);
}

/// 10. A counted drop still on the ground is not ordered again; another is.
#[test]
fn a_counted_drop_is_not_ordered_again() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    put(&mut w, PET, 0, SWORD, 1, 0);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), None);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2000)), None);
    w.ents.insert(8, ground(SWORD, 1100.0));
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2500)), Some(cmd::pet_pickup(PET, 8)));
}

/// 11. The character dies: the order is forgotten, no frame.
#[test]
fn death_forgets_the_order() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    w.me.dead = true;
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), None);
    w.me.dead = false;
    // Forgotten: ordered afresh at once, not after the old order's 8 s.
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2000)), Some(cmd::pet_pickup(PET, 7)));
}

/// No pet out: the message says so; the pet's gap between orders.
#[test]
fn no_pet_and_the_gap() {
    let r = refs();
    let mut w = world(&r);
    w.pets.clear();
    let p = pickup();
    let mut l = Looter::default();
    assert_eq!(l.pet_tick(&w, &r, &p, None, Instant::now()), None);
    assert!(l.message.contains("no pickup pet"), "{}", l.message);
    // Not while picking up is off or no pet is in use.
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let off = Pickup { enabled: false, ..pickup() };
    assert_eq!(Looter::default().pet_tick(&w, &r, &off, None, Instant::now()), None);
    let character = Pickup { collector_pet: false, ..pickup() };
    assert_eq!(Looter::default().pet_tick(&w, &r, &character, None, Instant::now()), None);
    // The gap: a new order not within the gap of the last.
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    put(&mut w, PET, 0, SWORD, 1, 0);
    w.ents.insert(8, ground(SWORD, 1100.0));
    let gap = pet_loot::ORDER_GAP.as_millis() as u64;
    assert!((200..=1000).contains(&gap));
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, gap - 50)), None);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, gap)), Some(cmd::pet_pickup(PET, 8)));
}

// ───────────────────────────── findings ─────────────────────────────

/// An order under way is forgotten (`forget`), then the same drop is ordered afresh at once.
fn forgotten_by(forget: impl Fn(&mut World, &mut Pickup), restore: impl Fn(&mut World, &mut Pickup)) {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let mut p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    forget(&mut w, &mut p);
    let f = l.pet_tick(&w, &r, &p, None, ms(t0, 1000));
    assert!(f.as_ref().is_none_or(|f| f.0 != 0x706D), "{f:?}");
    restore(&mut w, &mut p);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2000)), Some(cmd::pet_pickup(PET, 7)), "ordered afresh");
}

/// No pet in use: no order, and the one under way is forgotten.
#[test]
fn no_pet_in_use_forgets_the_order() {
    forgotten_by(|_, p| p.collector_pet = false, |_, p| p.collector_pet = true);
}

/// Auto-grab turned on: the switch-off frame, and the order is forgotten.
#[test]
fn auto_grab_forgets_the_order() {
    forgotten_by(|w, _| w.pets.get_mut(&PET).unwrap().command_mode = Some(129), |w, _| w.pets.get_mut(&PET).unwrap().command_mode = Some(1));
}

/// The pet gone: the message says so and the order is forgotten.
#[test]
fn a_pet_gone_forgets_the_order() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    let pet = w.ents.remove(&PET).unwrap();
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), None);
    assert!(l.message.contains("no pickup pet"), "{}", l.message);
    w.ents.insert(PET, pet);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2000)), Some(cmd::pet_pickup(PET, 7)));
}

/// Whose drop: free, ours, a member's with item share; not another's, nor a member's without it.
#[test]
fn the_owner_of_a_drop() {
    let r = refs();
    let p = pickup();
    let member = |id: u32| nix_native::party::Member { id, name: format!("m{id}"), level: 1, status: 0xAA, pos: None };
    for (owner, options, wanted) in [(None, 0, true), (Some(ME), 0, true), (Some(4242), 2, true), (Some(4242), 1, false), (Some(5555), 2, false)] {
        let mut w = world(&r);
        w.social.options = options;
        w.social.members = vec![member(ME), member(4242)];
        w.ents.insert(7, Entity { owner, ..ground(SWORD, 1040.0) });
        let got = Looter::default().pet_tick(&w, &r, &p, None, Instant::now());
        assert_eq!(got.is_some(), wanted, "owner {owner:?} options {options}");
    }
}

/// An order whose drop is now beyond 500 of the pet is ended; another is chosen.
#[test]
fn an_order_beyond_reach_ends() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1400.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 7)));
    // The pet is moved off; another drop lies by it now.
    w.ents.get_mut(&PET).unwrap().pos.x = 800.0;
    w.ents.insert(8, ground(SWORD, 820.0));
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), Some(cmd::pet_pickup(PET, 8)));
}

/// Back in view, the out-of-view clock starts again.
#[test]
fn the_gone_clock_restarts_on_reappearing() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1040.0));
    w.ents.insert(8, ground(SWORD, 1200.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    let drop = w.ents.remove(&7).unwrap();
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1000)), None);
    w.ents.insert(7, drop.clone());
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1200)), None);
    w.ents.remove(&7);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 1400)), None);
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2800)), None, "1.4 s since it went again");
    assert_eq!(l.pet_tick(&w, &r, &p, None, ms(t0, 2900)), Some(cmd::pet_pickup(PET, 8)));
}

/// A retry is a fresh order: its own 45 s.
#[test]
fn a_retry_has_a_fresh_order_clock() {
    let r = refs();
    let mut w = world(&r);
    w.ents.insert(7, ground(SWORD, 1500.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    let mut orders = vec![];
    for n in (0..=100_000).step_by(100) {
        // Always coming nearer, so only the 45 s limit stalls it.
        if n % 1000 == 0 {
            w.ents.get_mut(&PET).unwrap().pos.x += 3.0;
        }
        if l.pet_tick(&w, &r, &p, None, ms(t0, n)).is_some() {
            orders.push(n);
        }
    }
    assert_eq!(orders, vec![0, 45_700, 91_400]);
}

/// Gold: counted by the character's gold, in the pickups but not in the items.
#[test]
fn gold_is_counted_apart() {
    let r = refs();
    let mut w = world(&r);
    w.me.gold = 100;
    w.ents.insert(7, ground(GOLD, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    // An item gained meanwhile is not this order's.
    put(&mut w, PET, 3, SWORD, 1, 0);
    l.pet_tick(&w, &r, &p, None, ms(t0, 500));
    assert_eq!(l.pet_pickups, 0);
    w.me.gold = 350;
    l.pet_tick(&w, &r, &p, None, ms(t0, 1000));
    assert_eq!((l.pet_pickups, l.items, l.sox), (1, 0, 0));
    // An item order is not counted by gold coming in.
    let mut w = world(&r);
    w.me.gold = 100;
    w.ents.insert(8, ground(SWORD, 1040.0));
    let mut l = Looter::default();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_pickup(PET, 8)));
    w.me.gold = 350;
    l.pet_tick(&w, &r, &p, None, ms(t0, 1000));
    assert_eq!(l.pet_pickups, 0);
}

/// A Star find counts in `sox` with tier 1.
#[test]
fn a_star_find_is_counted() {
    let mut r = refs();
    r.local.items.insert(4000, item(0x2C | (1 << 7), "Star Blade", "ITEM_CH_SWORD_08_A_RARE"));
    let mut w = world(&r);
    w.ents.insert(7, ground(4000, 1040.0));
    let p = pickup();
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert!(l.pet_tick(&w, &r, &p, None, t0).is_some());
    put(&mut w, PET, 1, 4000, 1, 0);
    l.pet_tick(&w, &r, &p, None, ms(t0, 1000));
    assert_eq!((l.sox, l.found.clone()), (1, vec![(4000, 1, Some(0))]));
}
