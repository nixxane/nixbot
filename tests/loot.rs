//! Loot rules, the pet record and pet bag, and both collectors.

use std::time::{Duration, Instant};

use nix_native::{
    cmd,
    loot::{self, Looter, Pickup},
    refs::{self, ItemRef, ObjRef, RefView},
    wire::Pos,
    world::{Entity, Kind, World},
};

const ME: u32 = 100_003;
const PET: u32 = 500_001;
const PET_REF: u32 = 9001;
const SWORD: u32 = 3000; // equipment
const GOLD: u32 = 1; // gold heap
const POTION: u32 = 8;

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0; 4], fields: Default::default() }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.objs.insert(PET_REF, ObjRef { kind: "cos".into(), tid_word: 0x1C6 | (4 << 11), name: "Grab pet".into(), level: 1 });
    r.local.items.insert(SWORD, item(0x2C | (1 << 7), "Blade", "ITEM_CH_SWORD_08_A_RARE"));
    r.local.items.insert(GOLD, item(0x60 | 0x280 | 0xC, "Gold", "ITEM_ETC_GOLD_01"));
    r.local.items.insert(POTION, item(0x08EC, "HP potion", "ITEM_ETC_HP_POTION_05"));
    r
}

fn ground(ref_id: u32, x: f32) -> Entity {
    Entity {
        ref_id,
        kind: Kind::Item,
        pos: Pos { region: 25256, x, y: 0.0, z: 450.0 },
        name: None,
        hp: None,
        dead: false,
        rarity: 0,
        aux: 0,
        attack_flags: 0,
        gold: 0,
        owner: None,
        owner_gid: None,
    }
}

/// 0x3158 for a band-4 pickup pet: [gid][ref][hp][mp][mode][str name][cap][n][slot][item][dead][slot].
fn pet_record(mode: u32, capacity: u8, items: &[(u8, u32, u16)]) -> Vec<u8> {
    let mut p = vec![];
    p.extend_from_slice(&PET.to_le_bytes());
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

fn world(refs: &RefView, mode: u32) -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.pos = Pos { region: 25256, x: 1000.0, y: 0.0, z: 450.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.apply(0x3158, &pet_record(mode, 6, &[(0, POTION, 20)]), refs);
    let mut pet = ground(PET_REF, 1010.0);
    pet.kind = Kind::Cos;
    pet.owner_gid = Some(ME);
    w.ents.insert(PET, pet);
    w
}

fn pickup(pet: bool) -> Pickup {
    let mut p = Pickup { enabled: true, collector_pet: pet, radius: 300.0, after_kill_only: true, retries: 2, ..Default::default() };
    p.kinds.insert("gold".into(), true);
    p.kinds.insert("equipment".into(), true);
    p
}

#[test]
fn categories_and_seals() {
    assert_eq!(loot::category(0x2C | (1 << 7)), "equipment");
    assert_eq!(loot::category(0x60 | 0x280 | 0xC), "gold");
    assert_eq!(loot::category(0x08EC), "potions");
    assert_eq!(loot::seal_tier("ITEM_CH_SWORD_08_A_RARE"), 1);
    assert_eq!(loot::seal_tier("ITEM_EU_STAFF_10_C_RARE_HONOR"), 3);
    assert_eq!(loot::seal_tier("ITEM_CH_SWORD_08"), 0);
}

#[test]
fn pet_record_and_pet_bag() {
    let r = refs();
    let mut w = world(&r, 0);
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
    let pet = &w.pets[&PET];
    assert_eq!((pet.band, pet.capacity, pet.bag.len(), pet.command_mode), (4, 6, 1, Some(0)));
    // 0xB06D pet pickup into slot 1: [1][0x11][gid][slot][item]
    let mut p = vec![1, 0x11];
    p.extend_from_slice(&PET.to_le_bytes());
    p.push(1);
    p.extend_from_slice(&SWORD.to_le_bytes());
    p.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // plus, variance u64, durability u32, 0 magic
    w.apply(0xB06D, &p, &r);
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
    assert_eq!(w.pets[&PET].bag[&1].ref_id, SWORD);
    // Pet -> bag transfer of slot 1 to bag slot 20.
    let mut t = vec![1, 0x1A];
    t.extend_from_slice(&PET.to_le_bytes());
    t.extend_from_slice(&[1, 20]);
    w.apply(0xB06D, &t, &r);
    assert_eq!(w.bag[&20].ref_id, SWORD);
    assert!(!w.pets[&PET].bag.contains_key(&1));
}

#[test]
fn pet_turns_auto_grab_off_then_collects() {
    let r = refs();
    let mut w = world(&r, 128 | 1);
    w.ents.insert(7, ground(SWORD, 1050.0));
    let p = pickup(true);
    let mut l = Looter::default();
    let t0 = Instant::now();
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0), Some(cmd::pet_behavior(PET, 4, 1)));
    // The server confirms: [1][gid][2][mode]
    let mut b = vec![1];
    b.extend_from_slice(&PET.to_le_bytes());
    b.push(2);
    b.extend_from_slice(&1u32.to_le_bytes());
    w.apply(0xB05B, &b, &r);
    assert_eq!(l.pet_tick(&w, &r, &p, None, t0 + Duration::from_secs(1)), Some(cmd::pet_pickup(PET, 7)));
}

#[test]
fn full_pet_bag_takes_only_gold() {
    let r = refs();
    let mut w = World::default();
    w.me.gid = ME;
    w.me.pos = Pos { region: 25256, x: 1000.0, y: 0.0, z: 450.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.apply(0x3158, &pet_record(0, 1, &[(0, POTION, 20)]), &r);
    let mut pet = ground(PET_REF, 1010.0);
    pet.kind = Kind::Cos;
    pet.owner_gid = Some(ME);
    w.ents.insert(PET, pet);
    w.ents.insert(7, ground(SWORD, 1050.0));
    let p = pickup(true);
    let mut l = Looter::default();
    assert_eq!(l.pet_tick(&w, &r, &p, None, Instant::now()), None);
    w.ents.insert(8, ground(GOLD, 1060.0));
    assert_eq!(l.pet_tick(&w, &r, &p, None, Instant::now()), Some(cmd::pet_pickup(PET, 8)));
}

#[test]
fn character_picks_up_nearest_wanted_drop_and_counts_it() {
    let r = refs();
    let mut w = world(&r, 0);
    w.pets.clear();
    w.ents.insert(7, ground(SWORD, 1100.0));
    w.ents.insert(8, ground(GOLD, 1040.0));
    w.ents.insert(9, ground(POTION, 1010.0)); // potions are off in the profile
    let p = pickup(false);
    let mut l = Looter::default();
    let t0 = Instant::now();
    // The sword has a Star seal: a higher tier goes before a nearer drop.
    assert_eq!(l.begin(&w, &r, &p, &w.me.pos.clone(), 400.0, t0), Some(cmd::pickup(7)));
    // The server puts it in the bag.
    w.bag.insert(20, nix_native::world::Slot { ref_id: SWORD, qty: 1, ..Default::default() });
    let (busy, f) = l.tick(&w, &r, &p, t0 + Duration::from_secs(1));
    assert!(busy && f.is_none());
    assert_eq!(l.pickups, 1);
}

#[test]
fn the_pet_collects_a_drop_the_character_walked_away_from() {
    let r = refs();
    let mut w = world(&r, 1);
    // The character walked off 400 units (past the 300 pickup radius); the pet stayed by the drop.
    w.me.pos.x = 1400.0;
    w.ents.insert(7, ground(GOLD, 1050.0));
    let p = pickup(true);
    let mut l = Looter::default();
    assert_eq!(l.pet_tick(&w, &r, &p, None, Instant::now()), Some(cmd::pet_pickup(PET, 7)));
    // Beyond the pet's reach too: left.
    let mut w = world(&r, 1);
    w.me.pos.x = 2000.0;
    w.ents.insert(7, ground(GOLD, 1600.0));
    assert_eq!(Looter::default().pet_tick(&w, &r, &p, None, Instant::now()), None);
}
