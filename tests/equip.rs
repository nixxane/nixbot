//! Auto-equip (equip.rs): stats as the tooltip computes them, the swap pick and
//! its protections, the blacksmith visit that wears the better piece and sells the old one back,
//! leveling's bag sales, and leveling's NPC gear agreeing with carried drops.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use nix_native::{
    cmd,
    equip::{self, PieceId},
    leveling,
    refs::{self, ItemFields, ItemRef, RefView},
    town::{Ctx, ItemRules, TownSettings},
    town_round::{Round, VisitEnd},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const MAN: u32 = 1907; // CHAR_CH_MAN_ADVENTURER
const SWORD_8: u32 = 74; // Jangan's level 8 sword (leveling.json)
const SWORD_1: u32 = 71;
const BLADE: u32 = 900_010;
const SWORD_20: u32 = 900_011;
const RING_A: u32 = 900_020;
const RING_B: u32 = 900_021;
const LOOT_CHEST: u32 = 900_030;
const SMITH: u32 = 700_001;

fn base(tid3: u32, tid4: u32, level: i64, name: &str) -> ItemRef {
    ItemRef {
        type_flags: 0x2C | (tid3 << 7) | (tid4 << 11),
        name: name.into(),
        codename: format!("ITEM_CH_{}", name.to_uppercase().replace(' ', "_")).into(),
        params: [0; 4],
        fields: ItemFields { rarity: Some(0), can_sell: Some(1), req_level_type: [1, 0, 0, 0], required_level: [level, 0, 0, 0], max_stack: 1, country: Some(0), req_gender: Some(2), ..Default::default() },
    }
}

/// A Chinese weapon: physical attack min in [lo, lo+10], max in [lo+10, lo+20], 2 per plus; a weak
/// magical attack.
fn weapon(tid4: u32, level: i64, lo: f64, name: &str) -> ItemRef {
    let mut i = base(6, tid4, level, name);
    for (k, v) in [
        ("varianceIntMin240", lo),
        ("varianceIntMax244", lo + 10.0),
        ("varianceIntMin248", lo + 10.0),
        ("varianceIntMax24c", lo + 20.0),
        ("varianceFloatPerPlus250", 2.0),
        ("varianceIntMin254", 1.0),
        ("varianceIntMax258", 2.0),
        ("varianceIntMin25c", 2.0),
        ("varianceIntMax260", 3.0),
        ("varianceFloatPerPlus264", 0.5),
    ] {
        i.fields.set_stat(k, v);
    }
    i
}

fn ring(level: i64, lo: f64, name: &str) -> ItemRef {
    let mut i = base(5, 3, level, name);
    for (k, v) in [("varianceFloatMin1e0", lo), ("varianceFloatMax1e4", lo + 0.1), ("varianceFloatPerPlus1e8", 0.01), ("varianceFloatMin200", lo), ("varianceFloatMax204", lo + 0.1), ("varianceFloatPerPlus208", 0.01)] {
        i.fields.set_stat(k, v);
    }
    i
}

fn chest(level: i64, lo: f64, name: &str) -> ItemRef {
    let mut i = base(1, 3, level, name);
    for (k, v) in [("varianceFloatMin1c8", lo), ("varianceFloatMax1cc", lo + 6.0), ("varianceFloatPerPlus1d0", 1.0), ("varianceFloatMin1f4", lo), ("varianceFloatMax1f8", lo + 6.0), ("varianceFloatPerPlus1fc", 1.0)] {
        i.fields.set_stat(k, v);
    }
    i
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(SWORD_8, weapon(2, 8, 10.0, "sword 8"));
    r.local.items.insert(SWORD_1, weapon(2, 1, 2.0, "sword 1"));
    r.local.items.insert(BLADE, weapon(3, 8, 40.0, "blade 8"));
    r.local.items.insert(SWORD_20, weapon(2, 20, 80.0, "sword 20"));
    r.local.items.insert(RING_A, ring(5, 0.02, "ring a"));
    r.local.items.insert(RING_B, ring(5, 0.05, "ring b"));
    r.local.items.insert(LOOT_CHEST, chest(5, 4.0, "garment chest 5"));
    r
}

/// The 5-bit roll of stat `i`, all others 0.
fn roll(i: u32, v: u64) -> u64 {
    v << (i * 5)
}

fn jangan(x: f32, z: f32) -> Pos {
    Pos { region: 25000, x, y: 0.0, z }
}

fn piece(ref_id: u32, variance: u64, plus: u8) -> Slot {
    Slot { ref_id, qty: 1, durability: Some(30), variance, plus, ..Default::default() }
}

fn world(level: u32) -> World {
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.level = level;
    w.me.gold = 100_000;
    w.me.model_ref = MAN;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.pos = jangan(340.0, 1400.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(6, piece(SWORD_8, 0, 0));
    w
}

fn nothing(_: u32, _: &ItemRef) -> bool {
    false
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01
}

fn slot(ref_id: u32, variance: u64, plus: u8, magic: &[u64]) -> Slot {
    Slot { magic: magic.to_vec(), ..piece(ref_id, variance, plus) }
}

#[test]
fn stats_follow_the_roll_the_plus_and_the_fields() {
    let mut r = refs();
    let mut even = weapon(2, 8, 10.0, "even");
    even.fields.set_stat("varianceFloatPerPlus264", 2.0);
    r.local.items.insert(SWORD_8, even);
    // Roll 0, +0: min 10, max 20, mean 15. Roll 31: 20 and 30, mean 25. +3 adds 6.
    let t = equip::tooltip(&r, &piece(SWORD_8, 0, 0)).unwrap();
    assert!(near(t.physical, 15.0) && near(t.magical, 1.5), "{t:?}");
    let t = equip::tooltip(&r, &piece(SWORD_8, roll(4, 31), 0)).unwrap();
    assert!(near(t.physical, 25.0) && near(t.magical, 1.5), "{t:?}");
    let t = equip::tooltip(&r, &piece(SWORD_8, roll(4, 31), 3)).unwrap();
    assert!(near(t.physical, 31.0) && near(t.magical, 7.5), "{t:?}");
    // Armour rolls its defences on stats 3 and 4.
    let t = equip::tooltip(&r, &piece(LOOT_CHEST, roll(3, 31), 0)).unwrap();
    assert!(near(t.physical, 10.0) && near(t.magical, 4.0), "{t:?}");
    // A missing field: no stats (never guessed).
    let mut half = weapon(2, 8, 10.0, "half");
    half.fields.stats.as_mut().unwrap()[0] = f64::NAN;
    r.local.items.insert(SWORD_1, half);
    assert_eq!(equip::tooltip(&r, &piece(SWORD_1, 0, 0)), None);
    r.local.items.insert(SWORD_1, base(6, 2, 8, "bare"));
    assert_eq!(equip::tooltip(&r, &piece(SWORD_1, 0, 0)), None);
}

#[test]
fn the_options_that_help_the_wearer_count() {
    let mut r = refs();
    r.local.magic.insert(10, "MATTR_STR".into());
    r.local.magic.insert(11, "MATTR_INT".into());
    let option = |id: u64| [(4u64 << 32) | id];
    let plain = piece(SWORD_8, 0, 0);
    // Strength makes a physical weapon better; intelligence and an unknown option do not.
    assert!(equip::gain(&r, &plain, &slot(SWORD_8, 0, 0, &option(10))).unwrap() > 0.0);
    assert_eq!(equip::gain(&r, &plain, &slot(SWORD_8, 0, 0, &option(11))), Some(0.0));
    assert_eq!(equip::gain(&r, &plain, &slot(SWORD_8, 0, 0, &option(99))), Some(0.0));
    // Twice the attack beats any of them.
    let with_strength = slot(SWORD_8, 0, 0, &option(10));
    r.local.items.insert(SWORD_20, weapon(2, 20, 25.0, "sword of twice the attack"));
    assert!(equip::gain(&r, &with_strength, &piece(SWORD_20, 0, 0)).unwrap() > 0.0);
}

/// `next_swap` with nothing to leave alone.
fn swap(w: &World, r: &RefView) -> Option<equip::Swap> {
    equip::next_swap(w, r, &|_, _| false)
}

#[test]
fn the_better_roll_of_the_same_sword_is_picked() {
    let r = refs();
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_8, roll(4, 31), 0));
    assert_eq!(swap(&w, &r), Some(equip::Swap { from: 20, socket: 6 }));
    // An equal piece: no swap.
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_8, roll(4, 0), 0));
    assert!(swap(&w, &r).is_none());
    // A socket leveling is buying for is left alone; a refused piece is not tried again.
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_8, roll(4, 31), 0));
    assert!(equip::next_swap(&w, &r, &|socket, _| socket == 6).is_none());
    let refused = HashSet::from([PieceId::from(&w.bag[&20])]);
    assert!(equip::next_swap(&w, &r, &|_, s| refused.contains(&PieceId::from(s))).is_none());
}

#[test]
fn protections_keep_pieces_out() {
    let r = refs();
    // Another weapon type, however good: never.
    let mut w = world(8);
    w.bag.insert(20, piece(BLADE, 0, 0));
    assert!(swap(&w, &r).is_none());
    // Above the character's level.
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_20, 0, 0));
    assert!(swap(&w, &r).is_none());
    w.me.level = 20;
    assert!(swap(&w, &r).is_some());
    // A keep rule.
    assert!(equip::next_swap(&w, &r, &|_, s| s.ref_id == SWORD_20).is_none());
    // The other sex, the other race, an unknown level requirement, a broken piece.
    let mut r2 = refs();
    r2.local.items.get_mut(&SWORD_20).unwrap().fields.req_gender = Some(0);
    assert!(swap(&w, &r2).is_none());
    let mut r2 = refs();
    r2.local.items.get_mut(&SWORD_20).unwrap().fields.country = Some(1);
    assert!(swap(&w, &r2).is_none());
    let mut r2 = refs();
    r2.local.items.get_mut(&SWORD_20).unwrap().fields.req_level_type = [0; 4];
    assert!(swap(&w, &r2).is_none());
    w.bag.get_mut(&20).unwrap().durability = Some(0);
    assert!(swap(&w, &r).is_none());
}

#[test]
fn a_better_ring_replaces_the_weaker_one() {
    let r = refs();
    let mut w = world(8);
    w.bag.insert(11, piece(RING_B, 0, 0));
    w.bag.insert(12, piece(RING_A, 0, 0));
    w.bag.insert(20, piece(RING_B, roll(0, 31) | roll(1, 31), 0));
    assert_eq!(swap(&w, &r), Some(equip::Swap { from: 20, socket: 12 }));
}

/// A blacksmith visit: answers the select, the catalogue, moves (swap or refusal) and sales.
fn smith_round(w: &mut World, r: &RefView, s: &TownSettings, refuse_moves: bool) -> (Vec<cmd::Frame>, Round) {
    w.ents.insert(SMITH, Entity { ref_id: 2003, kind: Kind::Npc, pos: jangan(332.73, 1406.7), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    let acts = HashMap::new();
    let mut round = Round::default();
    let mut t = Instant::now();
    let (mut sent, mut log) = (vec![], vec![]);
    for _ in 0..80 {
        t += Duration::from_millis(400);
        let frame = round.tick(&Ctx { w, refs: r, nav: None, s, rules: ItemRules { settings: s, by_item: &acts }, now: t }, &mut log);
        if matches!(round.ended(), Some(VisitEnd::Leave { .. })) {
            break;
        }
        let Some((op, p)) = frame else { continue };
        sent.push((op, p.clone()));
        match (op, p.first()) {
            (0x745A, _) => {
                let mut g = vec![1];
                g.extend_from_slice(&SMITH.to_le_bytes());
                g.push(0);
                g.extend_from_slice(&(8u32 | 1).to_le_bytes());
                g.push(0);
                let _ = w.apply(0xB45A, &g, r);
            }
            (0x7338, _) => {
                let cat = format!(r#"{{"version":1,"npc":{SMITH},"name":"Smith","tabs":[],"offers":[]}}"#);
                let _ = w.apply(11, cat.as_bytes(), r);
            }
            (0x706D, Some(0)) => {
                if !refuse_moves {
                    let (a, b) = (w.bag.remove(&p[1]).unwrap(), w.bag.remove(&p[2]));
                    w.bag.insert(p[2], a);
                    if let Some(b) = b {
                        w.bag.insert(p[1], b);
                    }
                }
                w.answers += 1;
            }
            (0x706D, Some(9)) => {
                w.bag.remove(&p[1]);
                w.me.gold += 100;
                w.answers += 1;
            }
            (0x74B3, _) => {
                let _ = w.apply(0xB4B3, &[1], r);
            }
            _ => {}
        }
    }
    (sent, round)
}

#[test]
fn the_smith_wears_the_better_sword_and_sells_the_old_one_back() {
    let r = refs();
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_8, roll(4, 31), 0));
    // A third copy, which is not the one to sell.
    w.bag.insert(21, piece(SWORD_8, roll(4, 10), 0));
    // Auto-equip on its own (no leveling, no bag sales).
    let s = TownSettings { enabled: true, auto_equip: true, ..Default::default() };
    let (sent, _) = smith_round(&mut w, &r, &s, false);
    assert_eq!(w.bag.get(&6).map(PieceId::from), Some(PieceId::from(&piece(SWORD_8, roll(4, 31), 0))), "{sent:?}");
    assert!(sent.contains(&cmd::move_item(20, 6)), "{sent:?}");
    assert!(sent.contains(&cmd::shop_sell(20, 1, SMITH)), "{sent:?}");
    assert!(!w.bag.contains_key(&20) && w.bag.contains_key(&21));
}

#[test]
fn a_refused_swap_is_not_tried_again() {
    let r = refs();
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_8, roll(4, 31), 0));
    let s = TownSettings { enabled: true, auto_equip: true, ..Default::default() };
    let (sent, round) = smith_round(&mut w, &r, &s, true);
    assert_eq!(sent.iter().filter(|f| **f == cmd::move_item(20, 6)).count(), 1, "{sent:?}");
    assert!(round.refused.contains(&PieceId::from(&piece(SWORD_8, roll(4, 31), 0))));
    // Not sold either: sellBag is off and this is no leveling character.
    assert!(w.bag.contains_key(&20));
}

#[test]
fn auto_equip_off_leaves_the_bag_alone() {
    let r = refs();
    let mut w = world(8);
    w.bag.insert(20, piece(SWORD_8, roll(4, 31), 0));
    let s = TownSettings { enabled: true, ..Default::default() };
    let (sent, _) = smith_round(&mut w, &r, &s, false);
    assert!(sent.iter().all(|(op, _)| *op != 0x706D), "{sent:?}");
}

#[test]
fn leveling_sells_ordinary_bag_gear_without_sell_bag() {
    let r = refs();
    let run = |leveling: bool| {
        let mut w = world(8);
        // A worse chest than none worn (nothing to compare: not worn), plain gear.
        w.bag.insert(21, piece(LOOT_CHEST, 0, 0));
        let s = TownSettings { enabled: true, sell_bag: false, leveling, ..Default::default() };
        let (sent, _) = smith_round(&mut w, &r, &s, false);
        sent.contains(&cmd::shop_sell(21, 1, SMITH))
    };
    assert!(run(true));
    assert!(!run(false));
    // Seal pieces stay even then.
    let mut r = refs();
    let mut sealed = r.local.items[&LOOT_CHEST].clone();
    sealed.codename = "ITEM_CH_CLOTHES_05_BA_A_RARE".into();
    sealed.fields.rarity = Some(2);
    r.local.items.insert(LOOT_CHEST, sealed);
    let mut w = world(8);
    w.bag.insert(21, piece(LOOT_CHEST, 0, 0));
    let s = TownSettings { enabled: true, leveling: true, ..Default::default() };
    let (sent, _) = smith_round(&mut w, &r, &s, false);
    assert!(!sent.contains(&cmd::shop_sell(21, 1, SMITH)), "{sent:?}");
}

#[test]
fn leveling_gear_agrees_with_drops() {
    let who = leveling::who(MAN).unwrap();
    let at6 = |plan: &[leveling::GearBuy]| plan.iter().find(|g| g.socket == 6).map(|g| g.ref_id);
    let kept: &dyn Fn(u32, &ItemRef) -> bool = &nothing;
    // The worn level 1 sword: Jangan's level 8 sword (stats known) beats it and is bought.
    let r = refs();
    let mut w = world(8);
    w.bag.insert(6, piece(SWORD_1, 0, 0));
    let plan = leveling::gear_plan(leveling::data(), "CH", &w, &r, 8, who, false, 100_000, Some(kept));
    assert_eq!(at6(&plan), Some(SWORD_8), "{plan:?}");
    // A worn level 1 drop at +3 and a top roll that beats the NPC sword's lowest roll: kept.
    // (Level 1 sword: mean 12 at roll 0, 28 at the top roll +3; the NPC sword's lowest is 15.)
    let r2 = refs();
    w.bag.insert(6, piece(SWORD_1, roll(4, 31), 3));
    assert_eq!(at6(&leveling::gear_plan(leveling::data(), "CH", &w, &r2, 8, who, false, 100_000, None)), None);
    // A carried drop at least as good: no purchase with auto-equip on, the purchase with it off.
    w.bag.insert(6, piece(SWORD_1, 0, 0));
    w.bag.insert(20, piece(SWORD_1, roll(4, 31), 3));
    assert_eq!(at6(&leveling::gear_plan(leveling::data(), "CH", &w, &r2, 8, who, false, 100_000, Some(kept))), None);
    assert_eq!(at6(&leveling::gear_plan(leveling::data(), "CH", &w, &r2, 8, who, false, 100_000, None)), Some(SWORD_8));
    // Without the NPC sword's stats, by required level: a carried level 8 sword stops the purchase,
    // a carried level 5 one does not.
    let mut r3 = refs();
    r3.local.items.insert(SWORD_8, base(6, 2, 8, "sword 8"));
    r3.local.items.insert(900_040, weapon(2, 8, 5.0, "dropped sword 8"));
    r3.local.items.insert(900_041, weapon(2, 5, 5.0, "dropped sword 5"));
    let mut w = world(8);
    w.bag.insert(6, piece(SWORD_1, 0, 0));
    w.bag.insert(20, piece(900_041, roll(4, 31), 0));
    assert_eq!(at6(&leveling::gear_plan(leveling::data(), "CH", &w, &r3, 8, who, false, 100_000, Some(kept))), Some(SWORD_8));
    w.bag.insert(21, piece(900_040, 0, 0));
    assert_eq!(at6(&leveling::gear_plan(leveling::data(), "CH", &w, &r3, 8, who, false, 100_000, Some(kept))), None);
}

#[test]
fn the_setting_defaults_to_leveling() {
    let on = |v: serde_json::Value| TownSettings::from_profile(&v).auto_equip;
    assert!(on(serde_json::json!({ "leveling": { "on": true } })));
    assert!(!on(serde_json::json!({ "leveling": { "on": false } })));
    assert!(!on(serde_json::json!({ "leveling": { "on": true }, "items": { "autoEquip": false } })));
    assert!(on(serde_json::json!({ "items": { "autoEquip": true } })));
}
