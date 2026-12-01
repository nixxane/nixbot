//! SPEC §3 acceptance tests: loot rules (loot_rules.rs).

use std::time::{Duration, Instant};

use nix_native::{
    loot::Pickup,
    loot_rules::{self, before, Candidate, Search},
    refs::{self, ItemRef, RefView},
    wire::Pos,
    world::{Entity, Kind, World},
};

fn word(flag: u32, t1: u32, t2: u32, t3: u32, t4: u32) -> u32 {
    (flag << 1) | (t1 << 2) | (t2 << 5) | (t3 << 7) | (t4 << 11)
}

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0; 4], fields: Default::default() }
}

const SWORD: u32 = 10;
const STAR: u32 = 11;
const MOON: u32 = 12;
const SUN: u32 = 13;
const GOLD: u32 = 14;
const ARROW: u32 = 15;
const POTION: u32 = 16;
const STAR_STONE: u32 = 17;

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    let eq = word(0, 3, 1, 1, 1);
    r.local.items.insert(SWORD, item(eq, "Iron Sword", "ITEM_CH_SWORD_01"));
    r.local.items.insert(STAR, item(eq, "Star Sword", "ITEM_CH_SWORD_08_A_RARE"));
    r.local.items.insert(MOON, item(eq, "Moon Sword", "ITEM_CH_SWORD_08_B_RARE"));
    r.local.items.insert(SUN, item(eq, "Sun Sword", "ITEM_CH_SWORD_08_C_RARE"));
    r.local.items.insert(GOLD, item(word(0, 3, 3, 5, 0), "Gold", "ITEM_ETC_GOLD_01"));
    r.local.items.insert(ARROW, item(word(0, 3, 3, 4, 1), "Arrow", "ITEM_ETC_AMMO_ARROW_01"));
    r.local.items.insert(POTION, item(0x8EC, "HP Recovery Herb", "ITEM_ETC_HP_POTION_01"));
    // A Star code on something that is no equipment.
    r.local.items.insert(STAR_STONE, item(word(0, 3, 3, 11, 2), "Star stone", "ITEM_ETC_STONE_A_RARE"));
    r
}

fn drop(ref_id: u32, x: f32) -> Entity {
    Entity { ref_id, kind: Kind::Item, pos: at(x), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None }
}

fn pickup(kinds: &[&str]) -> Pickup {
    let mut p = Pickup { enabled: true, radius: 300.0, retries: 2, ..Default::default() };
    for k in kinds {
        p.kinds.insert((*k).into(), true);
    }
    p
}

/// 1. The type words.
#[test]
fn type_words() {
    assert!(loot_rules::recovery_potion(0x8EC) && loot_rules::stacks(0x8EC));
    // Each row matches, and does not with one of its numbers changed; bit 0 is not looked at.
    let rows: [(fn(u32) -> bool, u32, Vec<u32>); 5] = [
        (loot_rules::gold_heap, word(0, 0, 3, 5, 9), vec![word(0, 0, 2, 5, 9), word(0, 0, 3, 4, 9)]),
        (loot_rules::recovery_potion, word(0, 3, 3, 1, 9), vec![word(1, 3, 3, 1, 9), word(0, 2, 3, 1, 9), word(0, 3, 1, 1, 9), word(0, 3, 3, 3, 9)]),
        (loot_rules::cure_potion, word(0, 3, 3, 2, 1), vec![word(1, 3, 3, 2, 1), word(0, 4, 3, 2, 1), word(0, 3, 2, 2, 1), word(0, 3, 3, 1, 1), word(0, 3, 3, 2, 7)]),
        (loot_rules::equipment, word(0, 3, 1, 6, 2), vec![word(1, 3, 1, 6, 2), word(0, 1, 1, 6, 2), word(0, 3, 2, 6, 2)]),
        (loot_rules::stacks, word(0, 3, 3, 6, 2), vec![word(1, 3, 3, 6, 2), word(0, 5, 3, 6, 2), word(0, 3, 0, 6, 2)]),
    ];
    for (i, (f, yes, nos)) in rows.iter().enumerate() {
        assert!(f(*yes) && f(*yes | 1), "row {i}: {yes:#x}");
        for no in nos {
            assert!(!f(*no), "row {i}: {no:#x}");
        }
    }
    // Recovery potions take any T4 (pet potions too).
    assert!(loot_rules::recovery_potion(word(0, 3, 3, 1, 0)) && loot_rules::recovery_potion(word(0, 3, 3, 1, 31)));
    // A cure with T4 7 stacks, but is no cure.
    let pet_cure = word(0, 3, 3, 2, 7);
    assert!(loot_rules::stacks(pet_cure) && !loot_rules::cure_potion(pet_cure));
}

/// 6. One word for each row of the category table.
#[test]
fn categories() {
    let s = |t3, t4| word(0, 3, 3, t3, t4);
    let cases = [
        (word(0, 0, 3, 5, 0), "gold"),
        (s(1, 1), "potions"),
        (s(2, 1), "potions"),
        (word(0, 3, 1, 4, 1), "equipment"),
        (s(10, 1), "elixirs"),
        (s(10, 2), "powders"),
        (s(11, 1), "magicStones"),
        (s(11, 7), "magicStones"),
        (s(11, 2), "attrStones"),
        (s(10, 3), "alchemy"),
        (s(11, 5), "alchemy"),
        (s(2, 7), "others"),
        (s(4, 1), "others"),
        (word(1, 3, 3, 10, 1), "others"),
    ];
    for (tf, name) in cases {
        assert_eq!(loot_rules::category(tf), name, "{tf:#x}");
    }
    // T4 is 5 bits wide for the alchemy rows: bit 16 up is not part of it.
    assert_eq!(loot_rules::category(s(10, 1 | 32)), "elixirs");
    assert!(nix_native::loot::CATEGORIES.contains(&loot_rules::category(s(11, 5))));
}

/// 2. The player's rule for the item.
#[test]
fn the_item_rule_is_strongest() {
    let r = refs();
    let rule = |pick: &str, act: &str| {
        let mut p = pickup(&["equipment"]);
        p.rules.insert(SWORD, (pick.into(), act.into()));
        p
    };
    let mut yes = rule("yes", "store");
    yes.exclude = vec!["sword".into()];
    yes.kinds.insert("equipment".into(), false);
    assert!(loot_rules::wants(&yes, &r, &drop(SWORD, 0.0)), "yes beats an excluded name");
    assert!(!loot_rules::wants(&rule("yes", "drop"), &r, &drop(SWORD, 0.0)), "drop beats yes");
    assert!(!loot_rules::wants(&rule("no", "store"), &r, &drop(SWORD, 0.0)), "no beats the category");
    let mut store = rule("", "store");
    assert!(loot_rules::wants(&store, &r, &drop(SWORD, 0.0)), "no pick: the category decides");
    store.kinds.insert("equipment".into(), false);
    assert!(!loot_rules::wants(&store, &r, &drop(SWORD, 0.0)));
    // Unknown to the data: not wanted.
    assert!(!loot_rules::wants(&pickup(&["equipment", "others"]), &r, &drop(999, 0.0)));
}

/// 3. Sealed only.
#[test]
fn sealed_only() {
    let r = refs();
    let mut p = pickup(&["gold"]);
    p.sox_only = true;
    assert!(loot_rules::wants(&p, &r, &drop(MOON, 0.0)), "Moon with equipment off");
    p.include = vec!["iron".into()];
    assert!(!loot_rules::wants(&p, &r, &drop(SWORD, 0.0)), "a plain sword, though included");
    assert!(loot_rules::wants(&p, &r, &drop(GOLD, 0.0)));
    p.kinds.insert("gold".into(), false);
    assert!(!loot_rules::wants(&p, &r, &drop(GOLD, 0.0)));
}

/// 4. Star skipped.
#[test]
fn star_skipped() {
    let r = refs();
    let mut p = pickup(&["equipment", "magicStones", "attrStones"]);
    p.skip_star = true;
    assert!(!loot_rules::wants(&p, &r, &drop(STAR, 0.0)));
    assert!(loot_rules::wants(&p, &r, &drop(SUN, 0.0)));
    p.kinds.insert("equipment".into(), false);
    assert!(!loot_rules::wants(&p, &r, &drop(SUN, 0.0)), "the Sun sword goes by the equipment switch");
    assert!(loot_rules::wants(&p, &r, &drop(STAR_STONE, 0.0)), "no equipment: untouched");
    // Star kept with the switch off.
    let p = pickup(&["equipment"]);
    assert!(loot_rules::wants(&p, &r, &drop(STAR, 0.0)));
}

/// 5. Exclude beats include.
#[test]
fn exclude_beats_include() {
    let r = refs();
    let mut p = pickup(&[]);
    p.include = vec!["arrow".into()];
    assert!(loot_rules::wants(&p, &r, &drop(ARROW, 0.0)));
    p.exclude = vec!["arrow".into()];
    assert!(!loot_rules::wants(&p, &r, &drop(ARROW, 0.0)));
    // Lower-case name parts.
    let mut p = pickup(&["others"]);
    p.exclude = vec!["arr".into()];
    assert!(!loot_rules::wants(&p, &r, &drop(ARROW, 0.0)));
}

/// 7. Room in a bag.
#[test]
fn room() {
    let gold = word(0, 3, 3, 5, 0);
    let arrows = word(0, 3, 3, 4, 1);
    let sword = word(0, 3, 1, 1, 1);
    assert!(loot_rules::has_room(gold, 0, false));
    assert!(loot_rules::has_room(arrows, 0, true));
    assert!(!loot_rules::has_room(arrows, 0, false));
    assert!(!loot_rules::has_room(sword, 0, true));
    assert!(loot_rules::has_room(sword, 1, false));
}

fn wanted_world() -> World {
    let mut w = World::default();
    w.me.pos = at(0.0);
    w
}

/// 8. Reach, area and the caller's word.
#[test]
fn next_drop_respects_reach_area_and_caller() {
    let r = refs();
    let mut w = wanted_world();
    w.ents.insert(1, drop(SWORD, 301.0)); // just outside the reach
    w.ents.insert(2, drop(SWORD, -150.0)); // outside the area
    w.ents.insert(3, drop(SWORD, 50.0)); // refused by the caller
    w.ents.insert(4, drop(SWORD, 200.0)); // fit, farther
    let mut monster = drop(SWORD, 10.0);
    monster.kind = Kind::Monster;
    w.ents.insert(5, monster);
    let area = at(100.0);
    let takes = |gid: u32, _: &Entity| gid != 3;
    let s = Search { from: &w.me.pos, reach: 300.0, area: Some((&area, 200.0)), takes: &takes };
    assert_eq!(loot_rules::next_drop(&w, &r, &s).map(|c| c.gid), Some(4));
    let s = Search { area: None, ..s };
    assert_eq!(loot_rules::next_drop(&w, &r, &s).map(|c| c.gid), Some(2), "no area: the second");
    let none = |_: u32, _: &Entity| false;
    let s = Search { takes: &none, ..s };
    assert_eq!(loot_rules::next_drop(&w, &r, &s), None);
    // Another dungeon: out of reach.
    let mut w = wanted_world();
    let mut far = drop(SWORD, 5.0);
    far.pos.region = 0x8001;
    w.ents.insert(9, far);
    let any = |_: u32, _: &Entity| true;
    assert_eq!(loot_rules::next_drop(&w, &r, &Search { from: &w.me.pos, reach: 300.0, area: None, takes: &any }), None);
}

/// 9. Higher tiers first, whatever the distance; alike, the nearer.
#[test]
fn sealed_tiers_go_first() {
    let r = refs();
    let mut w = wanted_world();
    w.ents.insert(1, drop(SUN, 290.0));
    w.ents.insert(2, drop(STAR, 5.0));
    w.ents.insert(3, drop(GOLD, 1.0));
    let any = |_: u32, _: &Entity| true;
    let s = Search { from: &w.me.pos, reach: 300.0, area: None, takes: &any };
    assert_eq!(loot_rules::next_drop(&w, &r, &s), Some(Candidate { gid: 1, seal: 3, away: 290.0 }));
    w.ents.remove(&1);
    assert_eq!(loot_rules::next_drop(&w, &r, &s).map(|c| c.gid), Some(2));
    let c = |seal, away| Candidate { gid: 0, seal, away };
    assert!(before(&c(2, 200.0), &c(1, 1.0)) && !before(&c(1, 1.0), &c(2, 200.0)));
    assert!(before(&c(0, 10.0), &c(0, 20.0)) && !before(&c(0, 20.0), &c(0, 10.0)));
    let mut w = wanted_world();
    w.ents.insert(1, drop(SWORD, 120.0));
    w.ents.insert(2, drop(GOLD, 60.0));
    assert_eq!(loot_rules::next_drop(&w, &r, &Search { from: &w.me.pos, reach: 300.0, area: None, takes: &any }).map(|c| c.gid), Some(2));
}

/// 10. Times.
#[test]
fn times() {
    let t0 = Instant::now();
    let s = |n: u64| t0 + Duration::from_secs(n);
    assert!(!loot_rules::stalled(t0, s(17), s(20)), "20 s old, nearer 3 s ago");
    assert!(loot_rules::stalled(t0, s(11), s(20)), "nearer 9 s ago");
    assert!(loot_rules::stalled(t0, s(45), s(46)), "46 s old");
    assert!(!loot_rules::gone(t0, t0 + Duration::from_millis(1400)));
    assert!(loot_rules::gone(t0, t0 + Duration::from_millis(1500)));
    assert_eq!(loot_rules::again_at(t0), t0 + Duration::from_millis(700));
}

/// The tie rule: alike in tier the nearer; a tie on both goes either way, and the choice stays.
#[test]
fn ties() {
    let c = |gid, seal, away| Candidate { gid, seal, away };
    assert!(!before(&c(1, 2, 50.0), &c(2, 2, 50.0)) && !before(&c(2, 2, 50.0), &c(1, 2, 50.0)), "neither goes before");
    assert!(before(&c(1, 2, 49.0), &c(2, 2, 50.0)));
    // Unsealed last: any tier before none, whatever the distance.
    assert!(before(&c(1, 1, 299.0), &c(2, 0, 1.0)) && !before(&c(2, 0, 1.0), &c(1, 1, 299.0)));
    let r = refs();
    let mut w = wanted_world();
    w.ents.insert(5, drop(SWORD, 40.0));
    w.ents.insert(6, drop(SWORD, -40.0));
    w.ents.insert(7, drop(SWORD, 41.0));
    let any = |_: u32, _: &Entity| true;
    let s = Search { from: &w.me.pos, reach: 300.0, area: None, takes: &any };
    let first = loot_rules::next_drop(&w, &r, &s).map(|c| c.gid);
    assert!(matches!(first, Some(5 | 6)), "{first:?}");
    for _ in 0..20 {
        assert_eq!(loot_rules::next_drop(&w, &r, &s).map(|c| c.gid), first);
    }
}

/// The rule words in lower case only.
#[test]
fn rule_words_are_lower_case() {
    let r = refs();
    let mut p = pickup(&["equipment"]);
    p.rules.insert(SWORD, ("No".into(), "Drop".into()));
    assert!(loot_rules::wants(&p, &r, &drop(SWORD, 0.0)), "not the words: the category decides");
    p.rules.insert(SWORD, ("no".into(), String::new()));
    assert!(!loot_rules::wants(&p, &r, &drop(SWORD, 0.0)));
    let mut p = pickup(&[]);
    p.rules.insert(SWORD, ("YES".into(), String::new()));
    assert!(!loot_rules::wants(&p, &r, &drop(SWORD, 0.0)));
    p.rules.insert(SWORD, ("yes".into(), String::new()));
    assert!(loot_rules::wants(&p, &r, &drop(SWORD, 0.0)));
}
