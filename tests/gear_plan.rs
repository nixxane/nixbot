//! Leveling's gear (leveling.rs gear_plan, unlocking, next_town) on the real Jangan tables, and a
//! blacksmith visit that buys, wears and sells back (town.rs gear steps).

use std::{collections::HashMap, time::{Duration, Instant}};

use nix_native::{
    cmd,
    leveling::{self, GearBuy},
    refs::{self, ItemFields, ItemRef, RefView},
    town::{Ctx, ItemRules, TownSettings},
    town_round::{Round, VisitEnd},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const MAN: u32 = 1907; // CHAR_CH_MAN_ADVENTURER
const SWORD_1: u32 = 71;
const SWORD_8: u32 = 74;
const SHIELD_8: u32 = 254;
const CHEST_1: u32 = 899;
const SMITH: u32 = 700_001;

fn item(tid3: u32, tid4: u32, level: i64, name: &str) -> ItemRef {
    ItemRef {
        type_flags: 0x2C | (tid3 << 7) | (tid4 << 11),
        name: name.into(),
        codename: format!("ITEM_CH_{}", name.to_uppercase().replace(' ', "_")).into(),
        params: [0; 4],
        fields: ItemFields { rarity: Some(0), can_sell: Some(1), req_level_type: [1, 0, 0, 0], required_level: [level, 0, 0, 0], max_stack: 1, ..Default::default() },
    }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(SWORD_1, item(6, 2, 1, "sword 1"));
    r.local.items.insert(SWORD_8, item(6, 2, 8, "sword 8"));
    r.local.items.insert(SHIELD_8, item(4, 1, 8, "shield 8"));
    r.local.items.insert(CHEST_1, item(1, 3, 1, "garment chest 1"));
    r
}

fn jangan(x: f32, z: f32) -> Pos {
    Pos { region: 25000, x, y: 0.0, z }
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
    w.bag.insert(6, Slot { ref_id: SWORD_1, qty: 1, ..Default::default() });
    w.bag.insert(1, Slot { ref_id: CHEST_1, qty: 1, ..Default::default() });
    w
}

#[test]
fn plan_at_level_8_in_jangan() {
    let (r, w) = (refs(), world(8));
    let plan = leveling::gear_plan(leveling::data(), "CH", &w, &r, 8, leveling::who(MAN).unwrap(), true, 100_000, None);
    let at = |socket: u8| plan.iter().find(|g| g.socket == socket).cloned();
    // The level 8 sword replaces the level 1 one; a shield goes beside it.
    assert_eq!(at(6).map(|g| (g.ref_id, g.fill, g.role)), Some((SWORD_8, false, "smith")));
    assert_eq!(at(7).map(|g| (g.ref_id, g.fill)), Some((SHIELD_8, true)));
    // The level 1 chest stays (nothing better yet); empty garment parts and accessories are filled.
    assert!(at(1).is_none(), "{plan:?}");
    for socket in [0, 2, 3, 4, 5, 9, 10, 11, 12] {
        let g = at(socket).unwrap_or_else(|| panic!("socket {socket}: {plan:?}"));
        assert!(g.fill && g.level <= 8, "{g:?}");
    }
    // A small budget: the sword first, then what still fits.
    let plan = leveling::gear_plan(leveling::data(), "CH", &w, &r, 8, (0, 1), false, 4000, None);
    assert_eq!(plan[0].ref_id, SWORD_8);
    assert!(plan.iter().map(|g| g.price).sum::<u64>() <= 4000);
}

#[test]
fn tiers_open_together_and_the_next_town_follows_the_gear() {
    let d = leveling::data();
    let man = (0, 1);
    // Jangan's pieces for a man open at 1, 8-13 and 16-21: a trip waits until a tier is complete.
    assert!(leveling::unlocking(d, "CH", 8, man));
    assert!(!leveling::unlocking(d, "CH", 13, man));
    assert!(leveling::unlocking(d, "CH", 17, man));
    assert!(!leveling::unlocking(d, "CH", 21, man));
    // Jangan ends at 21, Donwhang's next pieces open at 24; Donwhang ends at 37, Hotan opens at 42.
    assert_eq!(leveling::next_town(d, "CH", 23, man), None);
    assert_eq!(leveling::next_town(d, "CH", 24, man).as_deref(), Some("WC"));
    assert_eq!(leveling::next_town(d, "WC", 41, man), None);
    assert_eq!(leveling::next_town(d, "WC", 42, man).as_deref(), Some("KT"));
}

#[test]
fn the_smith_sells_buys_and_the_sword_goes_on() {
    let r = refs();
    let mut w = world(8);
    w.ents.insert(SMITH, Entity { ref_id: 2003, kind: Kind::Npc, pos: jangan(332.73, 1406.7), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    let s = TownSettings { enabled: true, sell_bag: false, ..Default::default() };
    let acts = HashMap::new();
    let mut round = Round::default();
    let mut log = vec![];
    round.gear.buys = vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }];
    round.gear.reserve = 5000;
    round.gear.sell_old = true;
    let mut t = Instant::now();
    let mut sent = vec![];
    for _ in 0..60 {
        t += Duration::from_millis(400);
        let frame = round.tick(&Ctx { w: &w, refs: &r, nav: None, s: &s, rules: ItemRules { settings: &s, by_item: &acts }, now: t }, &mut log);
        if matches!(round.ended(), Some(VisitEnd::Leave { .. })) {
            break;
        }
        let Some((op, p)) = frame else { continue };
        sent.push((op, p.clone()));
        match (op, p.first()) {
            (0x0009, _) => {}
            (0x745A, _) => {
                let mut g = vec![1];
                g.extend_from_slice(&SMITH.to_le_bytes());
                g.push(0);
                g.extend_from_slice(&(8u32 | 1).to_le_bytes());
                g.push(0);
                let _ = w.apply(0xB45A, &g, &r);
            }
            (0x7338, _) => {
                let cat = format!(
                    r#"{{"version":1,"npc":{SMITH},"name":"Smith","tabs":[],"offers":[{{"tab":0,"slot":5,"refObjId":{SWORD_8},"name":"sword 8","price":"3500","currency":1,"maxStack":1,"purchaseLimit":1,"contents":[],"previews":[]}}]}}"#
                );
                let _ = w.apply(11, cat.as_bytes(), &r);
            }
            // Buy: the sword lands in bag slot 20.
            (0x706D, Some(8)) => {
                w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, ..Default::default() });
                w.me.gold -= 3500;
                w.answers += 1;
            }
            // Wear: slot 20 and the weapon socket swap.
            (0x706D, Some(0)) => {
                let (a, b) = (w.bag.remove(&p[1]).unwrap(), w.bag.remove(&p[2]));
                w.bag.insert(p[2], a);
                if let Some(b) = b {
                    w.bag.insert(p[1], b);
                }
                w.answers += 1;
            }
            // Sell: the slot empties.
            (0x706D, Some(9)) => {
                w.bag.remove(&p[1]);
                w.me.gold += 200;
                w.answers += 1;
            }
            (0x74B3, _) => {
                let _ = w.apply(0xB4B3, &[1], &r);
            }
            _ => {}
        }
    }
    assert_eq!(w.bag.get(&6).map(|s| s.ref_id), Some(SWORD_8), "{sent:?}");
    assert!(!w.bag.values().any(|s| s.ref_id == SWORD_1), "the old sword was sold back: {sent:?}");
    assert!(sent.contains(&cmd::shop_buy(0, 5, 1, SMITH)));
    assert!(sent.contains(&cmd::move_item(20, 6)));
    assert!(sent.contains(&cmd::shop_sell(20, 1, SMITH)));
}

/// Ten return scrolls: the visit has no grocer visit to make.
fn scrolls(r: &mut RefView, w: &mut World) {
    r.local.items.insert(61, ItemRef { type_flags: 0x09EC, name: "Return Scroll".into(), codename: "ITEM_ETC_SCROLL_RETURN_01".into(), params: [0, 1, 0, 0], fields: ItemFields { max_stack: 50, ..Default::default() } });
    w.bag.insert(40, Slot { ref_id: 61, qty: 10, ..Default::default() });
}

#[test]
fn a_new_leveler_without_gold_leaves_town_instead_of_parking() {
    let r = {
        let mut r = refs();
        r.local.items.insert(8, ItemRef { type_flags: 0x08EC, name: "HP potion".into(), codename: "ITEM_ETC_HP_POTION_01".into(), params: [0; 4], fields: ItemFields { max_stack: 1000, ..Default::default() } });
        scrolls(&mut r, &mut World::default());
        r
    };
    const VENDOR: u32 = 700_002;
    let run = |hunt_when_poor: bool| {
        let mut w = world(1);
        w.bag.insert(40, Slot { ref_id: 61, qty: 10, ..Default::default() });
        w.me.gold = 0;
        w.me.pos = jangan(1580.0, 1400.0);
        w.ents.insert(VENDOR, Entity { ref_id: 2005, kind: Kind::Npc, pos: jangan(1584.08, 1407.29), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
        let s = TownSettings { enabled: true, supplies: vec![nix_native::town::Supply { kind: "hp", ref_id: 8, low: 20, target: 300 }], ..Default::default() };
        let acts = HashMap::new();
        let mut round = Round::default();
    let mut log = vec![];
        round.hunt_when_poor = hunt_when_poor;
        let mut t = Instant::now();
        for _ in 0..40 {
            t += Duration::from_millis(400);
            match round.tick(&Ctx { w: &w, refs: &r, nav: None, s: &s, rules: ItemRules { settings: &s, by_item: &acts }, now: t }, &mut log) {
                Some((0x745A, _)) => {
                    let mut g = vec![1];
                    g.extend_from_slice(&VENDOR.to_le_bytes());
                    g.push(0);
                    g.extend_from_slice(&1u32.to_le_bytes());
                    g.push(0);
                    let _ = w.apply(0xB45A, &g, &r);
                }
                Some((0x7338, _)) => {
                    let cat = format!(r#"{{"version":1,"npc":{VENDOR},"name":"Potions","tabs":[],"offers":[{{"tab":0,"slot":0,"refObjId":8,"name":"HP potion","price":"10","currency":1,"maxStack":1000,"purchaseLimit":1000,"contents":[],"previews":[{{"slot":0,"refObjId":8,"typeFlags":{},"name":"x","body":[]}}]}}]}}"#, 0x08EC);
                    let _ = w.apply(11, cat.as_bytes(), &r);
                }
                Some((0x74B3, _)) => {
                    let _ = w.apply(0xB4B3, &[1], &r);
                }
                _ => {}
            }
            if let Some(end) = round.ended() {
                return Some(end.clone());
            }
        }
        None
    };
    assert_eq!(run(true), Some(VisitEnd::Leave { poor: true }));
    let stay = run(false);
    assert!(matches!(stay, Some(VisitEnd::Stay { .. })), "{stay:?}");
}

#[test]
fn repairs_nobody_pays_for_do_not_hold_the_round() {
    let mut r = refs();
    // A worn sword at 10 of 30 durability.
    let mut sword = r.local.items[&SWORD_1].clone();
    sword.fields.can_repair = true;
    sword.fields.variance_int_min = Some(30);
    sword.fields.variance_int_max = Some(30);
    r.local.items.insert(SWORD_1, sword);
    let mut w = world(3);
    scrolls(&mut r, &mut w);
    w.me.gold = 0;
    w.bag.get_mut(&6).unwrap().durability = Some(10);
    w.ents.insert(SMITH, Entity { ref_id: 2003, kind: Kind::Npc, pos: jangan(332.73, 1406.7), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    let s = TownSettings { enabled: true, ..Default::default() };
    let acts = HashMap::new();
    let mut round = Round::default();
    let mut log = vec![];
    let mut t = Instant::now();
    let mut repairs = 0;
    for _ in 0..200 {
        t += Duration::from_millis(400);
        match round.tick(&Ctx { w: &w, refs: &r, nav: None, s: &s, rules: ItemRules { settings: &s, by_item: &acts }, now: t }, &mut log) {
            Some((0x745A, _)) => {
                let mut g = vec![1];
                g.extend_from_slice(&SMITH.to_le_bytes());
                g.push(0);
                g.extend_from_slice(&9u32.to_le_bytes());
                g.push(0);
                let _ = w.apply(0xB45A, &g, &r);
            }
            Some((0x7338, _)) => {
                let cat = format!(r#"{{"version":1,"npc":{SMITH},"name":"Smith","tabs":[],"offers":[]}}"#);
                let _ = w.apply(11, cat.as_bytes(), &r);
            }
            // The game answers, but nothing is repaired (no gold).
            Some((op, _)) if op != 0x0009 => {
                if op == 0x7116 || op == 0x7034 || op == 0x703C {
                    repairs += 1;
                }
                w.answers += 1;
                if op == 0x74B3 {
                    let _ = w.apply(0xB4B3, &[1], &r);
                }
            }
            _ => {}
        }
        if matches!(round.ended(), Some(VisitEnd::Leave { .. })) {
            return;
        }
    }
    panic!("still in town after 80 s ({repairs} repair requests)");
}

#[test]
fn a_leveler_buys_the_potion_size_its_gold_carries() {
    let mut r = refs();
    let pot = |name: &str| ItemRef { type_flags: 0x08EC, name: name.into(), codename: "ITEM_ETC_HP_POTION".into(), params: [0; 4], fields: ItemFields { max_stack: 1000, ..Default::default() } };
    r.local.items.insert(4, pot("HP potion (small)"));
    r.local.items.insert(6, pot("HP potion (large)"));
    r.local.items.insert(8, pot("HP potion (X-Large)"));
    const VENDOR: u32 = 700_002;
    let mut w = world(5);
    w.me.gold = 30_000;
    w.me.pos = jangan(1580.0, 1400.0);
    w.ents.insert(VENDOR, Entity { ref_id: 2005, kind: Kind::Npc, pos: jangan(1584.08, 1407.29), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    // The supply: X-Large potions, 350, refill at 20.
    let s = TownSettings { enabled: true, leveling: true, supplies: vec![nix_native::town::Supply { kind: "hp", ref_id: 8, low: 20, target: 350 }], ..Default::default() };
    // Too poor for potions: no trip for them.
    let mut poor = world(1);
    poor.me.gold = 300;
    assert!(nix_native::town::low_supply(&s, &poor, &r).is_none());
    assert!(nix_native::town::low_supply(&s, &w, &r).is_some());
    let acts = HashMap::new();
    let mut round = Round::default();
    let mut log = vec![];
    let mut t = Instant::now();
    let mut bought = None;
    for _ in 0..60 {
        t += Duration::from_millis(400);
        match round.tick(&Ctx { w: &w, refs: &r, nav: None, s: &s, rules: ItemRules { settings: &s, by_item: &acts }, now: t }, &mut log) {
            Some((0x745A, _)) => {
                let mut g = vec![1];
                g.extend_from_slice(&VENDOR.to_le_bytes());
                g.push(0);
                g.extend_from_slice(&1u32.to_le_bytes());
                g.push(0);
                let _ = w.apply(0xB45A, &g, &r);
            }
            Some((0x7338, _)) => {
                let offer = |slot: u32, id: u32, price: u32| format!(r#"{{"tab":0,"slot":{slot},"refObjId":{id},"name":"p{id}","price":"{price}","currency":1,"maxStack":1000,"purchaseLimit":1000,"contents":[],"previews":[{{"slot":0,"refObjId":{id},"typeFlags":{},"name":"x","body":[]}}]}}"#, 0x08EC);
                let cat = format!(r#"{{"version":1,"npc":{VENDOR},"name":"Potions","tabs":[],"offers":[{},{},{}]}}"#, offer(0, 4, 20), offer(1, 6, 100), offer(2, 8, 900));
                let _ = w.apply(11, cat.as_bytes(), &r);
            }
            Some((0x706D, p)) if p[0] == 8 => {
                bought = Some((p[2], u16::from_le_bytes([p[3], p[4]])));
                break;
            }
            _ => {}
        }
    }
    // Large (100 each: 60 of them fit in half the gold), as many as half the gold buys.
    assert_eq!(bought, Some((1, 150)));
}

#[test]
fn a_leveling_round_leaves_even_with_supplies_this_town_does_not_sell() {
    let mut r = refs();
    const VENDOR: u32 = 700_002;
    let mut w = world(6);
    scrolls(&mut r, &mut w);
    w.me.gold = 96_000;
    w.me.pos = jangan(1580.0, 1400.0);
    w.ents.insert(VENDOR, Entity { ref_id: 2005, kind: Kind::Npc, pos: jangan(1584.08, 1407.29), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    // Cure pills: Jangan's potion merchant sells none.
    let s = TownSettings { enabled: true, leveling: true, supplies: vec![nix_native::town::Supply { kind: "cure", ref_id: 58, low: 10, target: 500 }], ..Default::default() };
    let acts = HashMap::new();
    let mut round = Round::default();
    let mut log = vec![];
    let mut t = Instant::now();
    for _ in 0..60 {
        t += Duration::from_millis(400);
        match round.tick(&Ctx { w: &w, refs: &r, nav: None, s: &s, rules: ItemRules { settings: &s, by_item: &acts }, now: t }, &mut log) {
            Some((0x745A, _)) => {
                let mut g = vec![1];
                g.extend_from_slice(&VENDOR.to_le_bytes());
                g.push(0);
                g.extend_from_slice(&1u32.to_le_bytes());
                g.push(0);
                let _ = w.apply(0xB45A, &g, &r);
            }
            Some((0x7338, _)) => {
                let cat = format!(r#"{{"version":1,"npc":{VENDOR},"name":"Potions","tabs":[],"offers":[]}}"#);
                let _ = w.apply(11, cat.as_bytes(), &r);
            }
            Some((0x74B3, _)) => {
                let _ = w.apply(0xB4B3, &[1], &r);
            }
            _ => {}
        }
        match round.ended() {
            Some(VisitEnd::Leave { .. }) => return,
            Some(VisitEnd::Stay { why }) => panic!("stays: {why}"),
            None => {}
        }
    }
    panic!("still in town");
}

#[test]
fn starter_gear_with_no_level_is_replaced() {
    let mut r = refs();
    // The sword and chest a character is made with: no required level, in no shop.
    let mut starter = |id: u32, tid3: u32, tid4: u32, name: &str| {
        let mut i = item(tid3, tid4, 0, name);
        i.fields.req_level_type = [0; 4];
        r.local.items.insert(id, i);
    };
    starter(900_001, 6, 2, "default sword");
    starter(900_002, 1, 3, "default chest");
    let mut w = world(12);
    w.bag.insert(6, Slot { ref_id: 900_001, qty: 1, ..Default::default() });
    w.bag.insert(1, Slot { ref_id: 900_002, qty: 1, ..Default::default() });
    let plan = leveling::gear_plan(leveling::data(), "CH", &w, &r, 12, leveling::who(MAN).unwrap(), false, 100_000, None);
    let at = |socket: u8| plan.iter().find(|g| g.socket == socket).cloned();
    assert_eq!(at(6).map(|g| (g.ref_id, g.fill)), Some((SWORD_8, false)), "{plan:?}");
    assert!(at(1).is_some_and(|g| !g.fill && g.level <= 12), "{plan:?}");
}
