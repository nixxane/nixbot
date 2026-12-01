//! Item rules (town_rules.rs): SPEC.md section 6, acceptance tests 34 to 39.

use std::collections::HashMap;

use nix_native::{
    refs::{self, ItemFields, ItemRef, RefView},
    town::{ItemRules, Supply, TownSettings},
    town_rules,
};

const POTION: u32 = 8;
const SUN_BLADE: u32 = 4000;
const SHIELD_85: u32 = 4001;
const STAR: u32 = 4002;
const MOON: u32 = 4003;
const ELIXIR: u32 = 4004;
const STONE: u32 = 4005;
const PLAIN: u32 = 4006;

fn item(tf: u32, name: &str, codename: &str, rarity: Option<i64>, level: i64) -> ItemRef {
    ItemRef {
        type_flags: tf,
        name: name.into(),
        codename: codename.into(),
        params: [0; 4],
        fields: ItemFields { rarity, can_sell: Some(1), max_stack: 1, req_level_type: [1, 0, 0, 0], required_level: [level, 0, 0, 0], ..Default::default() },
    }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(POTION, item(0x08EC, "HP potion (X-Large)", "ITEM_ETC_HP_POTION_05", Some(0), 0));
    r.local.items.insert(SUN_BLADE, item(0x2C | (6 << 7) | (3 << 11), "Sun blade", "ITEM_CH_BLADE_10_C_RARE", Some(2), 90));
    r.local.items.insert(SHIELD_85, item(0x2C | (4 << 7) | (1 << 11), "Plain shield", "ITEM_CH_SHIELD_10_A", Some(0), 85));
    r.local.items.insert(STAR, item(0x2C | (1 << 7) | (3 << 11), "Star chest", "ITEM_CH_M_HEAVY_05_BA_A_RARE", Some(2), 40));
    r.local.items.insert(MOON, item(0x2C | (1 << 7) | (3 << 11), "Moon chest", "ITEM_CH_M_HEAVY_05_BA_B_RARE", Some(2), 40));
    // Elixirs and magic stones: their categories come from the loot rules (loot::category).
    r.local.items.insert(ELIXIR, item(0x6C | (10 << 7) | (1 << 11), "Elixir (weapon)", "ITEM_ETC_ARCHEMY_REINFORCE_RECIPE_WEAPON_B", Some(0), 0));
    r.local.items.insert(STONE, item(0x6C | (11 << 7) | (1 << 11), "Magic stone of Str", "ITEM_ETC_ARCHEMY_MAGICSTONE_STR_01", Some(0), 0));
    r.local.items.insert(PLAIN, item(0x2C | (6 << 7) | (2 << 11), "Sword", "ITEM_CH_SWORD_05_A", Some(0), 30));
    r
}

fn settings() -> TownSettings {
    TownSettings { enabled: true, store_sox: true, supplies: vec![Supply { kind: "hp", ref_id: 15, low: 20, target: 300 }], ..Default::default() }
}

fn acts(rows: &[(u32, &str)]) -> HashMap<u32, (String, String)> {
    rows.iter().map(|(id, a)| (*id, ("yes".to_string(), a.to_string()))).collect()
}

/// 34. Potion with a store rule: not stored from the bag, stored from the pet.
#[test]
fn a_stored_potion_stays_in_the_bag() {
    let (r, s) = (refs(), settings());
    let a = acts(&[(POTION, "store")]);
    let rules = ItemRules { settings: &s, by_item: &a };
    let p = r.item(POTION).unwrap();
    assert!(!town_rules::to_storage(&rules, POTION, p, true));
    assert!(town_rules::to_storage(&rules, POTION, p, false));
    assert!(rules.eligible(POTION, p));
}

/// 35. A sell rule on a Sun blade: not stored; `sellable` says yes. A keep rule: neither.
#[test]
fn item_rules_decide_first() {
    let (r, s) = (refs(), settings());
    let blade = r.item(SUN_BLADE).unwrap();
    let a = acts(&[(SUN_BLADE, "sell")]);
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(!town_rules::to_storage(&rules, SUN_BLADE, blade, true));
    assert!(!town_rules::to_storage(&rules, SUN_BLADE, blade, false));
    assert!(rules.sellable(SUN_BLADE, blade));
    let a = acts(&[(SUN_BLADE, "keep")]);
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(!town_rules::to_storage(&rules, SUN_BLADE, blade, true));
    assert!(!rules.sellable(SUN_BLADE, blade));
    assert!(!rules.eligible(SUN_BLADE, blade));
    // A store rule: stored from anywhere (not a thing the trip needs).
    let a = acts(&[(SUN_BLADE, "store")]);
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(town_rules::to_storage(&rules, SUN_BLADE, blade, false));
}

/// 35, without a rule: the Sun blade is stored, never sold.
#[test]
fn a_sun_blade_is_stored() {
    let (r, s) = (refs(), settings());
    let a = HashMap::new();
    let rules = ItemRules { settings: &s, by_item: &a };
    let blade = r.item(SUN_BLADE).unwrap();
    assert!(town_rules::to_storage(&rules, SUN_BLADE, blade, true));
    assert!(!rules.sellable(SUN_BLADE, blade));
}

/// 36. Rarity unknown: stays. Rarity 1, plus 5: may go. Rarity 0 with a codename ending
/// `_RARE_HONOR`: stays.
#[test]
fn rarity_and_codename_protect_gear() {
    let s = settings();
    let a = HashMap::new();
    let rules = ItemRules { settings: &s, by_item: &a };
    let sword = |rarity: Option<i64>, code: &str| item(0x2C | (6 << 7) | (2 << 11), "Sword", code, rarity, 30);
    assert!(!rules.sellable(PLAIN, &sword(None, "ITEM_CH_SWORD_05_A")), "unknown rarity stays");
    assert!(rules.sellable(PLAIN, &sword(Some(1), "ITEM_CH_SWORD_05_A")), "rarity 1 (a plus does not protect) may go");
    // No seal in it (that would store it): the codename alone protects it.
    assert_eq!(nix_native::loot::seal_tier("ITEM_CH_SWORD_05_RARE_HONOR"), 0);
    assert!(!rules.sellable(PLAIN, &sword(Some(0), "ITEM_CH_SWORD_05_RARE_HONOR")), "honour rare stays");
    assert!(!rules.sellable(PLAIN, &sword(Some(0), "ITEM_CH_SWORD_05_legend")), "any case");
    assert!(rules.sellable(PLAIN, &sword(Some(0), "ITEM_CH_SWORD_05_A")));
}

/// 37. Star gear with `sell_star`: may go, not stored; Moon with `store_sox`: stored.
#[test]
fn star_gear_sells_moon_gear_is_stored() {
    let r = refs();
    let mut s = settings();
    s.sell_star = true;
    let a = HashMap::new();
    let rules = ItemRules { settings: &s, by_item: &a };
    let star = r.item(STAR).unwrap();
    let moon = r.item(MOON).unwrap();
    assert!(!town_rules::to_storage(&rules, STAR, star, true));
    assert!(rules.sellable(STAR, star));
    assert!(town_rules::to_storage(&rules, MOON, moon, true));
    assert!(!rules.sellable(MOON, moon));
    // Without sell_star the Star piece is stored too.
    let s = settings();
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(town_rules::to_storage(&rules, STAR, star, true));
}

/// 38. Store levels 80-90: a level 85 plain shield is stored; if its name is in keep: not stored,
/// not sold.
#[test]
fn store_levels_and_kept_names() {
    let r = refs();
    let mut s = settings();
    s.store_levels = vec![(80, 90)];
    let a = HashMap::new();
    let shield = r.item(SHIELD_85).unwrap();
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(town_rules::to_storage(&rules, SHIELD_85, shield, true));
    s.keep = vec!["plain sh".into()];
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(!town_rules::to_storage(&rules, SHIELD_85, shield, true));
    assert!(!rules.sellable(SHIELD_85, shield) && !rules.sellable_bag(SHIELD_85, shield));
}

/// 38, the cheap half: outside the store levels a plain shield is not stored (no loot rule asked).
#[test]
fn store_levels_bound_the_deposits() {
    let r = refs();
    let mut s = settings();
    s.store_levels = vec![(80, 84), (86, 90)];
    let a = HashMap::new();
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(!town_rules::to_storage(&rules, SHIELD_85, r.item(SHIELD_85).unwrap(), true));
}

/// 39. Elixirs: from the pet stored, from the bag left; magic stones stored from both.
#[test]
fn elixirs_and_stones() {
    let (r, s) = (refs(), settings());
    let a = HashMap::new();
    let rules = ItemRules { settings: &s, by_item: &a };
    let elixir = r.item(ELIXIR).unwrap();
    let stone = r.item(STONE).unwrap();
    // From the bag: to_storage(.., true) or a stone.
    assert!(!(town_rules::to_storage(&rules, ELIXIR, elixir, true) || rules.stone(ELIXIR, elixir)));
    assert!(town_rules::to_storage(&rules, STONE, stone, true) || rules.stone(STONE, stone));
    // From the pet: eligible.
    assert!(rules.eligible(ELIXIR, elixir));
    assert!(rules.eligible(STONE, stone));
    assert!(!rules.sellable(ELIXIR, elixir) && !rules.sellable(STONE, stone));
}

fn worn_world(ref_id: u32, magic: &[u64]) -> nix_native::world::World {
    let mut w = nix_native::world::World::default();
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(1, nix_native::world::Slot { ref_id, qty: 1, durability: Some(10), magic: magic.to_vec(), ..Default::default() });
    w
}

fn repairable_refs(tid3: u32, max: i64) -> RefView {
    let mut r = refs();
    let mut i = item(0x2C | (tid3 << 7) | (3 << 11), "Chest", "ITEM_CH_CHEST", Some(0), 10);
    i.fields.can_repair = true;
    i.fields.variance_int_min = Some(max);
    i.fields.variance_int_max = Some(max);
    r.local.items.insert(1, i);
    r.local.magic.insert(30, "MATTR_REPAIR".into());
    r.local.magic.insert(31, "MATTR_NOT_REPARABLE".into());
    r
}

/// What the smith does not repair, seen through the wear the trip reasons read: "not repairable",
/// one repair or none left, job suits, an unknown or 0 maximum.
#[test]
fn what_the_smith_does_not_repair() {
    let r = repairable_refs(1, 60);
    assert_eq!(nix_native::town::wear_pct(&worn_world(1, &[(1 << 32) | 31]), &r), None, "MATTR_NOT_REPARABLE");
    assert_eq!(nix_native::town::wear_pct(&worn_world(1, &[(1 << 32) | 30]), &r), None, "MATTR_REPAIR 1");
    assert_eq!(nix_native::town::wear_pct(&worn_world(1, &[30]), &r), None, "MATTR_REPAIR 0");
    assert_eq!(nix_native::town::wear_pct(&worn_world(1, &[]), &repairable_refs(7, 60)), None, "job suit");
}

/// The repairable ones: plain, and with two repairs left.
#[test]
fn what_the_smith_repairs() {
    let r = repairable_refs(1, 60);
    assert!(nix_native::town::wear_pct(&worn_world(1, &[]), &r).is_some());
    assert!(nix_native::town::wear_pct(&worn_world(1, &[(2 << 32) | 30]), &r).is_some());
    assert_eq!(nix_native::town::wear_pct(&worn_world(1, &[]), &repairable_refs(1, 0)), None, "maximum 0");
}

/// Cures are on hand: a store rule does not take them from the bag.
#[test]
fn cures_are_on_hand() {
    let mut r = refs();
    r.local.items.insert(58, item(0x096C, "Universal pill", "ITEM_ETC_CURE_ALL_01", Some(0), 0));
    let s = settings();
    let a = acts(&[(58, "store")]);
    let rules = ItemRules { settings: &s, by_item: &a };
    assert!(!town_rules::to_storage(&rules, 58, r.item(58).unwrap(), true));
    assert!(town_rules::to_storage(&rules, 58, r.item(58).unwrap(), false));
}

/// Arrows and bolts are on hand whether or not they are restocked; return-like scrolls and the
/// speed scroll too: nothing on hand may go, a store rule keeps them in the bag.
#[test]
fn ammunition_and_scrolls_are_on_hand() {
    let mut r = refs();
    let s = settings();
    for (id, tf) in [(62u32, 0x0E6Cu32), (10376, 0x0E6C), (61, 0x09EC), (3795, 0x19EC), (24198, 0x0E6C)] {
        r.local.items.insert(id, item(tf, "x", "ITEM_ETC_X", Some(0), 0));
        let a = acts(&[(id, "store")]);
        let rules = ItemRules { settings: &s, by_item: &a };
        assert!(!town_rules::to_storage(&rules, id, r.item(id).unwrap(), true), "{id}");
        assert!(town_rules::to_storage(&rules, id, r.item(id).unwrap(), false), "{id}");
    }
}
