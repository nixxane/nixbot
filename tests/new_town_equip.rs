//! Auto-equip (equip.rs): SPEC.md section 6, acceptance tests 40 to 47.

use nix_native::{
    equip::{self, Swap},
    refs::{self, ItemFields, ItemRef, RefView},
    wire::Pos,
    world::{Slot, World},
};

const MAN: u32 = 1907;
const SWORD: u32 = 900_001;
const SWORD_2X: u32 = 900_002;
const STAFF_LIKE: u32 = 900_003;
const SHOES: u32 = 900_004;
const GARMENT_CHEST: u32 = 900_005;
const ARMOUR_CHEST: u32 = 900_006;
const RING_A: u32 = 900_007;
const RING_B: u32 = 900_008;
const BLADE: u32 = 900_009;

fn base(tid3: u32, tid4: u32, level: i64) -> ItemRef {
    ItemRef {
        type_flags: 0x2C | (tid3 << 7) | (tid4 << 11),
        name: format!("item {tid3}/{tid4}").into(),
        codename: "ITEM_CH_X".into(),
        params: [0; 4],
        fields: ItemFields { rarity: Some(0), can_sell: Some(1), req_level_type: [1, 0, 0, 0], required_level: [level, 0, 0, 0], max_stack: 1, country: Some(0), req_gender: Some(2), ..Default::default() },
    }
}

/// A weapon: physical min [p, p+10], max [p+10, p+20], per plus `pp`; magical the same from `m`.
fn weapon(tid4: u32, p: f64, m: f64, pp: f64) -> ItemRef {
    let mut i = base(6, tid4, 10);
    for (k, v) in [
        ("varianceIntMin240", p),
        ("varianceIntMax244", p + 10.0),
        ("varianceIntMin248", p + 10.0),
        ("varianceIntMax24c", p + 20.0),
        ("varianceFloatPerPlus250", pp),
        ("varianceIntMin254", m),
        ("varianceIntMax258", m + 10.0),
        ("varianceIntMin25c", m + 10.0),
        ("varianceIntMax260", m + 20.0),
        ("varianceFloatPerPlus264", pp),
    ] {
        i.fields.set_stat(k, v);
    }
    i
}

/// Armour of a TID3 and part: physical and magical defence [d, d+6], 1 per plus.
fn armour(tid3: u32, tid4: u32, d: f64) -> ItemRef {
    let mut i = base(tid3, tid4, 10);
    for (k, v) in [("varianceFloatMin1c8", d), ("varianceFloatMax1cc", d + 6.0), ("varianceFloatPerPlus1d0", 1.0), ("varianceFloatMin1f4", d), ("varianceFloatMax1f8", d + 6.0), ("varianceFloatPerPlus1fc", 1.0)] {
        i.fields.set_stat(k, v);
    }
    i
}

fn ring(lo: f64) -> ItemRef {
    let mut i = base(5, 3, 10);
    for (k, v) in [("varianceFloatMin1e0", lo), ("varianceFloatMax1e4", lo + 1.0), ("varianceFloatPerPlus1e8", 0.1), ("varianceFloatMin200", lo), ("varianceFloatMax204", lo + 1.0), ("varianceFloatPerPlus208", 0.1)] {
        i.fields.set_stat(k, v);
    }
    i
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(SWORD, weapon(2, 50.0, 5.0, 2.0));
    r.local.items.insert(SWORD_2X, weapon(2, 110.0, 5.0, 2.0));
    r.local.items.insert(STAFF_LIKE, weapon(2, 48.0, 500.0, 2.0));
    r.local.items.insert(BLADE, weapon(3, 200.0, 5.0, 2.0));
    r.local.items.insert(SHOES, armour(1, 6, 20.0));
    r.local.items.insert(GARMENT_CHEST, armour(1, 3, 20.0));
    r.local.items.insert(ARMOUR_CHEST, armour(3, 3, 40.0));
    r.local.items.insert(RING_A, ring(2.0));
    r.local.items.insert(RING_B, ring(4.0));
    r.local.magic.insert(10, "MATTR_STR".into());
    r.local.magic.insert(11, "MATTR_INT".into());
    r
}

fn piece(ref_id: u32, variance: u64, plus: u8) -> Slot {
    Slot { ref_id, qty: 1, durability: Some(30), variance, plus, ..Default::default() }
}

fn with(ref_id: u32, magic: &[u64]) -> Slot {
    Slot { magic: magic.to_vec(), ..piece(ref_id, 0, 0) }
}

fn opt(id: u64, amount: u64) -> u64 {
    (amount << 32) | id
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = 1;
    w.me.level = 20;
    w.me.model_ref = MAN;
    w.me.pos = Pos { region: 25000, x: 0.0, y: 0.0, z: 0.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w
}

fn none(_: u8, _: &Slot) -> bool {
    false
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// 40. Weapon with physical minimum 10 and maximum 20 whatever the roll, per plus 2: at +3 its mean
/// is 21. Armour with 31 in its physical defence roll has the highest one; 31 in the next roll
/// leaves it at the lowest.
#[test]
fn the_tooltip_follows_roll_plus_and_fields() {
    let mut r = refs();
    let mut w = base(6, 2, 1);
    for (k, v) in [
        ("varianceIntMin240", 10.0),
        ("varianceIntMax244", 10.0),
        ("varianceIntMin248", 20.0),
        ("varianceIntMax24c", 20.0),
        ("varianceFloatPerPlus250", 2.0),
        ("varianceIntMin254", 0.0),
        ("varianceIntMax258", 0.0),
        ("varianceIntMin25c", 0.0),
        ("varianceIntMax260", 0.0),
        ("varianceFloatPerPlus264", 0.0),
    ] {
        w.fields.set_stat(k, v);
    }
    r.local.items.insert(1, w);
    for roll in [0u64, 31 << 20, u64::MAX] {
        let t = equip::tooltip(&r, &piece(1, roll, 3)).unwrap();
        assert!(near(t.physical, 21.0), "{t:?}");
    }
    // Armour: physical defence on roll 3 (bits 15..19), magical on roll 4.
    let t = equip::tooltip(&r, &piece(GARMENT_CHEST, 31 << 15, 0)).unwrap();
    assert!(near(t.physical, 26.0) && near(t.magical, 20.0), "{t:?}");
    let t = equip::tooltip(&r, &piece(GARMENT_CHEST, 31 << 20, 0)).unwrap();
    assert!(near(t.physical, 20.0) && near(t.magical, 26.0), "{t:?}");
    // A shield rolls on 4 and 5; an accessory on 0 and 1.
    r.local.items.insert(2, armour(4, 1, 20.0));
    let t = equip::tooltip(&r, &piece(2, 31 << 20, 0)).unwrap();
    assert!(near(t.physical, 26.0) && near(t.magical, 20.0), "{t:?}");
    let t = equip::tooltip(&r, &piece(RING_A, 31, 2)).unwrap();
    assert!(near(t.physical, 3.2) && near(t.magical, 2.2), "{t:?}");
    // A weapon's magical attack rolls on 5 (min 15, max 25 at the top); its physical stays low.
    let t = equip::tooltip(&r, &piece(SWORD, 31 << 25, 0)).unwrap();
    assert!(near(t.magical, 20.0) && near(t.physical, 55.0), "{t:?}");
}

/// 41. Two equal physical swords, one with strength: that one is better; with intelligence instead:
/// no better.
#[test]
fn strength_helps_a_physical_sword_intelligence_does_not() {
    let r = refs();
    let plain = piece(SWORD, 0, 0);
    let strong = with(SWORD, &[opt(10, 4)]);
    assert!(equip::gain(&r, &plain, &strong).unwrap() > equip::SWAP_MIN);
    assert!(equip::gain(&r, &plain, &with(SWORD, &[opt(11, 4)])).unwrap() <= 0.0);
    assert!(equip::gain(&r, &plain, &with(SWORD, &[opt(99, 4)])).unwrap() <= 0.0, "an unknown option counts nothing");
    // A magical weapon: intelligence counts, strength does not.
    let magic = piece(STAFF_LIKE, 0, 0);
    assert!(equip::gain(&r, &magic, &with(STAFF_LIKE, &[opt(11, 4)])).unwrap() > 0.0);
    assert!(equip::gain(&r, &magic, &with(STAFF_LIKE, &[opt(10, 4)])).unwrap() <= 0.0);
}

/// 42. A sword of twice the attack without options beats the other with +8 strength.
#[test]
fn options_do_not_outweigh_a_clear_difference() {
    let r = refs();
    let strong = with(SWORD, &[opt(10, 8)]);
    assert!(equip::gain(&r, &strong, &piece(SWORD_2X, 0, 0)).unwrap() > 0.0);
    assert!(equip::gain(&r, &piece(SWORD_2X, 0, 0), &with(SWORD, &[opt(10, 30)])).unwrap() < 0.0);
    // A whole tier (+15%) outweighs any options.
    let mut r2 = refs();
    r2.local.items.insert(SWORD_2X, weapon(2, 50.0 * 1.15 + 1.5, 5.0, 2.0));
    assert!(equip::gain(&r2, &with(SWORD, &[opt(10, 30)]), &piece(SWORD_2X, 0, 0)).unwrap() > 0.0);
}

/// 43. An exact copy of the worn piece: no swap. After any swap, asked again: none. A worn garment
/// and a shop's armour of another kind: compared, but a carried one of that kind does not fit.
#[test]
fn swaps_come_to_an_end() {
    let r = refs();
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 5 << 20, 1));
    w.bag.insert(20, piece(SWORD, 5 << 20, 1));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
    // After a swap (the better one worn, the old one carried): none.
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 31 << 20, 0));
    w.bag.insert(20, piece(SWORD, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
    // Better by a hair (one roll step of 31: about 1%): no swap.
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 0, 0));
    w.bag.insert(20, piece(SWORD, 1 << 20, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
    // Garment worn, armour of another kind in the shop: compared.
    assert!(equip::gain(&r, &piece(GARMENT_CHEST, 0, 0), &piece(ARMOUR_CHEST, 0, 0)).unwrap() > 0.5);
    // But a carried one of that kind does not fit.
    let mut w = world();
    w.bag.insert(1, piece(GARMENT_CHEST, 0, 0));
    w.bag.insert(20, piece(ARMOUR_CHEST, 0, 0));
    assert!(!equip::fits(&w, &r, &w.bag[&20], 1));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
    // Not comparable: a weapon and armour, a ring and a shield.
    assert_eq!(equip::gain(&r, &piece(SWORD, 0, 0), &piece(SHOES, 0, 0)), None);
}

/// 43, the weapon case: a swap that changes which attack the worn weapon has more of is not undone.
#[test]
fn a_weapon_swap_is_not_undone_by_its_other_attack() {
    let mut r = refs();
    // Worn: physical 100 vs magical 90. Carried: physical 105 vs magical 200.
    r.local.items.insert(1, weapon(2, 85.0, 75.0, 0.0));
    r.local.items.insert(2, weapon(2, 90.0, 185.0, 0.0));
    let (a, b) = (piece(1, 0, 0), piece(2, 0, 0));
    assert!(equip::gain(&r, &a, &b).unwrap() > 0.0);
    assert!(equip::gain(&r, &b, &a).unwrap() < 0.0);
}

/// 43, with options: A worn (physical 100, magical 97 and intelligence), B carried (physical 98 and
/// strength, magical 99). B is better on A's physical attack, and A on B's magical one: each would
/// replace the other, so neither is swapped.
#[test]
fn options_cannot_make_two_pieces_replace_each_other() {
    let mut r = refs();
    r.local.items.insert(1, weapon(2, 95.0, 92.0, 0.0));
    r.local.items.insert(2, weapon(2, 93.0, 94.0, 0.0));
    let a = with(1, &[opt(11, 5)]);
    let b = with(2, &[opt(10, 5)]);
    assert!(equip::gain(&r, &a, &b).unwrap() > equip::SWAP_MIN);
    assert!(equip::gain(&r, &b, &a).unwrap() > equip::SWAP_MIN);
    let mut w = world();
    w.bag.insert(6, a);
    w.bag.insert(20, b);
    assert_eq!(equip::next_swap(&w, &r, &none), None);
}

/// 44. Ten times the magical attack and a slightly lower physical one, physical weapon worn: no swap.
#[test]
fn a_weapon_is_judged_on_the_worn_ones_attack() {
    let r = refs();
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 0, 0));
    w.bag.insert(20, piece(STAFF_LIKE, 0, 0));
    assert!(equip::gain(&r, &w.bag[&6], &w.bag[&20]).unwrap() < 0.0);
    assert_eq!(equip::next_swap(&w, &r, &none), None);
}

/// 45. One stat field missing, worn or carried: no swap. Race, sex, level or durability wrong: none.
#[test]
fn unknown_stats_and_unwearable_pieces_are_not_swapped() {
    let better = piece(SWORD, 31 << 20, 3);
    for missing_on_worn in [false, true] {
        let mut r = refs();
        let mut half = weapon(2, 50.0, 5.0, 2.0);
        half.fields.stats.as_mut().unwrap()[3] = f64::NAN;
        r.local.items.insert(7, half);
        let mut w = world();
        if missing_on_worn {
            w.bag.insert(6, piece(7, 0, 0));
            w.bag.insert(20, better.clone());
        } else {
            w.bag.insert(6, piece(SWORD, 0, 0));
            w.bag.insert(20, Slot { ref_id: 7, ..better.clone() });
        }
        assert_eq!(equip::tooltip(&r, &piece(7, 0, 0)), None);
        assert_eq!(equip::next_swap(&w, &r, &none), None, "missing on worn: {missing_on_worn}");
    }
    let r = refs();
    let set = |f: &dyn Fn(&mut ItemRef, &mut World, &mut Slot)| {
        let mut r = refs();
        let mut w = world();
        let mut s = piece(SWORD_2X, 0, 0);
        let mut i = r.local.items[&SWORD_2X].clone();
        f(&mut i, &mut w, &mut s);
        r.local.items.insert(SWORD_2X, i);
        w.bag.insert(6, piece(SWORD, 0, 0));
        w.bag.insert(20, s);
        equip::next_swap(&w, &r, &none)
    };
    assert_eq!(set(&|i, _, _| i.fields.country = Some(1)), None, "race");
    assert_eq!(set(&|i, _, _| i.fields.req_gender = Some(0)), None, "sex");
    assert_eq!(set(&|_, w, _| w.me.level = 9), None, "level");
    assert_eq!(set(&|i, _, _| i.fields.req_level_type = [0; 4]), None, "unknown level");
    assert_eq!(set(&|_, _, s| s.durability = Some(0)), None, "broken");
    // Left alone by the caller: neither put on nor taken off.
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 0, 0));
    w.bag.insert(20, piece(SWORD_2X, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &|_, s| s.ref_id == SWORD_2X), None);
    assert_eq!(equip::next_swap(&w, &r, &|_, s| s.ref_id == SWORD), None);
    assert_eq!(equip::next_swap(&w, &r, &|socket, _| socket == 6), None);
    // Another weapon type, however good; an empty socket stays empty; a bare worn piece stays.
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 0, 0));
    w.bag.insert(20, piece(BLADE, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
    let mut w = world();
    w.bag.insert(20, piece(SWORD_2X, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
    let mut r0 = refs();
    let mut bare = weapon(2, 0.0, 0.0, 0.0);
    for v in bare.fields.stats.as_mut().unwrap().iter_mut().take(10) {
        *v = 0.0;
    }
    r0.local.items.insert(3, bare);
    let mut w = world();
    w.bag.insert(6, piece(3, 0, 0));
    w.bag.insert(20, piece(SWORD_2X, 0, 0));
    assert_eq!(equip::next_swap(&w, &r0, &none), None);
    assert_eq!(equip::gain(&r0, &w.bag[&6], &w.bag[&20]), Some(f64::INFINITY));
}

/// The positive case of 45: all right, the better sword is worn.
#[test]
fn a_better_wearable_sword_is_swapped_in() {
    let r = refs();
    let mut w = world();
    w.bag.insert(6, piece(SWORD, 0, 0));
    w.bag.insert(20, piece(SWORD_2X, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), Some(Swap { from: 20, socket: 6 }));
}

/// 46. Two unequal rings worn, a better one carried: it replaces the weaker.
#[test]
fn a_better_ring_replaces_the_weaker() {
    let r = refs();
    for (a, b, weaker) in [(RING_A, RING_B, 11u8), (RING_B, RING_A, 12)] {
        let mut w = world();
        w.bag.insert(11, piece(a, 0, 0));
        w.bag.insert(12, piece(b, 0, 0));
        w.bag.insert(20, piece(RING_B, 31 | (31 << 5), 0));
        assert_eq!(equip::next_swap(&w, &r, &none), Some(Swap { from: 20, socket: weaker }));
    }
}

/// 47. Two upgrades, a sword twice as good and shoes a little better: the sword first.
#[test]
fn the_largest_gain_goes_first() {
    let r = refs();
    let mut w = world();
    w.bag.insert(5, piece(SHOES, 0, 0));
    w.bag.insert(6, piece(SWORD, 0, 0));
    w.bag.insert(20, piece(SHOES, 31 << 15 | 31 << 20, 0));
    w.bag.insert(21, piece(SWORD_2X, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), Some(Swap { from: 21, socket: 6 }));
    w.bag.insert(6, w.bag[&21].clone());
    w.bag.remove(&21);
    assert_eq!(equip::next_swap(&w, &r, &none), Some(Swap { from: 20, socket: 5 }));
}

const HP_OPT: u64 = 12;

fn chest_of(d: f64) -> ItemRef {
    let mut i = base(1, 3, 10);
    for (k, v) in [("varianceFloatMin1c8", d), ("varianceFloatMax1cc", d), ("varianceFloatPerPlus1d0", 1.0), ("varianceFloatMin1f4", d), ("varianceFloatMax1f8", d), ("varianceFloatPerPlus1fc", 1.0)] {
        i.fields.set_stat(k, v);
    }
    i
}

const MP_OPT: u64 = 13;
const CHEST_200: u32 = 1;
const CHEST_206: u32 = 2;
const CHEST_205: u32 = 3;
const CHEST_240: u32 = 4;
const CHEST_140: u32 = 5;
const RING_2: u32 = 6;
const RING_206: u32 = 7;
const RING_24: u32 = 8;

/// A ring whose two reinforcements are exactly `v` at any roll.
fn ring_of(v: f64) -> ItemRef {
    let mut i = base(5, 3, 10);
    for (k, x) in [("varianceFloatMin1e0", v), ("varianceFloatMax1e4", v), ("varianceFloatPerPlus1e8", 0.1), ("varianceFloatMin200", v), ("varianceFloatMax204", v), ("varianceFloatPerPlus208", 0.1)] {
        i.fields.set_stat(k, x);
    }
    i
}

fn blue_refs() -> RefView {
    let mut r = refs();
    r.local.magic.insert(HP_OPT as u32, "MATTR_HP".into());
    r.local.magic.insert(MP_OPT as u32, "MATTR_MP".into());
    for (id, d) in [(CHEST_200, 200.0), (CHEST_206, 206.0), (CHEST_205, 205.0), (CHEST_240, 240.0), (CHEST_140, 140.0)] {
        r.local.items.insert(id, chest_of(d));
    }
    r.local.items.insert(RING_2, ring_of(2.0));
    r.local.items.insert(RING_206, ring_of(2.06));
    r.local.items.insert(RING_24, ring_of(2.4));
    r
}

/// The review's example: worn 200+200 with STR 6 and HP 850.
fn good_blue(id: u32) -> Slot {
    with(id, &[opt(10, 6), opt(HP_OPT, 850)])
}

fn swaps_of(w: &World, r: &RefView) -> Option<Swap> {
    equip::next_swap(w, r, &none)
}

/// Finding 7: a worn blue piece is not lost to a plain one a little better (206+206 against 200+200
/// with STR 6 and HP 850); options on armour count whatever the fighting style (INT, MP too).
#[test]
fn a_blue_piece_is_not_lost_to_a_slightly_better_plain_one() {
    let r = blue_refs();
    assert!(equip::gain(&r, &good_blue(CHEST_200), &piece(CHEST_206, 0, 0)).unwrap() <= equip::SWAP_MIN);
    let mut w = world();
    w.bag.insert(1, good_blue(CHEST_200));
    w.bag.insert(20, piece(CHEST_206, 0, 0));
    assert_eq!(swaps_of(&w, &r), None);
    // INT and MP count as STR and HP do.
    let caster = with(CHEST_200, &[opt(11, 6), opt(MP_OPT, 850)]);
    assert!(equip::gain(&r, &caster, &piece(CHEST_206, 0, 0)).unwrap() <= equip::SWAP_MIN);
    // Each of the four counts on its own: STR 6, INT 6, HP 850 or MP 850 alone holds off 206+206.
    for o in [opt(10, 6), opt(11, 6), opt(HP_OPT, 850), opt(MP_OPT, 850)] {
        assert!(equip::gain(&r, &with(CHEST_200, &[o]), &piece(CHEST_206, 0, 0)).unwrap() <= equip::SWAP_MIN, "{o:#x}");
    }
    // Close pieces: the blue stays even against a plain one 5% better.
    let mut r5 = blue_refs();
    r5.local.items.insert(9, chest_of(210.0));
    assert!(equip::gain(&r5, &good_blue(CHEST_200), &piece(9, 0, 0)).unwrap() <= equip::SWAP_MIN);
}

/// Finding 7: a plain piece clearly better (20%) replaces a worn one with one small option (STR 2).
#[test]
fn a_clearly_better_plain_piece_replaces_a_small_blue() {
    let r = blue_refs();
    assert!(equip::gain(&r, &with(CHEST_200, &[opt(10, 2)]), &piece(CHEST_240, 0, 0)).unwrap() > equip::SWAP_MIN);
}

/// The swap itself (fits asks the loot rules).
#[test]
fn a_clearly_better_plain_piece_is_worn() {
    let r = blue_refs();
    let mut w = world();
    w.bag.insert(1, with(CHEST_200, &[opt(10, 2)]));
    w.bag.insert(20, piece(CHEST_240, 0, 0));
    assert_eq!(swaps_of(&w, &r), Some(Swap { from: 20, socket: 1 }));
    // Accessories likewise.
    let mut w = world();
    w.bag.insert(11, with(RING_2, &[opt(10, 2)]));
    w.bag.insert(20, piece(RING_24, 0, 0));
    assert_eq!(swaps_of(&w, &r), Some(Swap { from: 20, socket: 11 }));
}

/// Accessories: a blue ring stays against a plain one 3% better, goes against one 20% better.
#[test]
fn accessories_weigh_options_the_same_way() {
    let r = blue_refs();
    assert!(equip::gain(&r, &good_blue(RING_2), &piece(RING_206, 0, 0)).unwrap() <= equip::SWAP_MIN);
    assert!(equip::gain(&r, &with(RING_2, &[opt(10, 2)]), &piece(RING_24, 0, 0)).unwrap() > equip::SWAP_MIN);
    let mut w = world();
    w.bag.insert(11, good_blue(RING_2));
    w.bag.insert(20, piece(RING_206, 0, 0));
    assert_eq!(swaps_of(&w, &r), None);
}

/// No swapping back and forth: from either side of each pair, at most one swap is ever wanted, and
/// after it none.
#[test]
fn blue_and_plain_do_not_swap_back_and_forth() {
    let r = blue_refs();
    for (blue, plain) in [(good_blue(CHEST_200), piece(CHEST_206, 0, 0)), (with(CHEST_200, &[opt(10, 2)]), piece(CHEST_240, 0, 0)), (good_blue(RING_2), piece(RING_206, 0, 0))] {
        let there = equip::gain(&r, &blue, &plain).unwrap();
        let back = equip::gain(&r, &plain, &blue).unwrap();
        assert!(!(there > equip::SWAP_MIN && back > equip::SWAP_MIN), "{there} {back}");
    }
    // The states after a swap: none wanted from there (gain alone decides, no loot rule asked).
    let mut w = world();
    w.bag.insert(1, piece(CHEST_240, 0, 0));
    w.bag.insert(20, with(CHEST_200, &[opt(10, 2)]));
    assert_eq!(swaps_of(&w, &r), None);
    let mut w = world();
    w.bag.insert(1, good_blue(CHEST_200));
    w.bag.insert(20, piece(CHEST_206, 0, 0));
    assert_eq!(swaps_of(&w, &r), None);
}

/// The same, swapping as the game would: a few rounds of `next_swap`, applied, end after one swap.
#[test]
fn swapping_ends_after_one_swap() {
    let r = blue_refs();
    for (worn, carried) in [(piece(CHEST_206, 0, 0), good_blue(CHEST_200)), (with(CHEST_200, &[opt(10, 2)]), piece(CHEST_240, 0, 0))] {
        let mut w = world();
        w.bag.insert(1, worn);
        w.bag.insert(20, carried);
        let mut swaps = 0;
        while let Some(s) = swaps_of(&w, &r) {
            let a = w.bag.remove(&s.from).unwrap();
            let b = w.bag.remove(&s.socket).unwrap();
            w.bag.insert(s.socket, a);
            w.bag.insert(s.from, b);
            swaps += 1;
            assert!(swaps <= 1, "back and forth");
        }
        assert_eq!(swaps, 1);
    }
}

/// Options never make a piece many levels lower win: 140+140 with very large options does not hold
/// off (nor replace) a plain 200+200.
#[test]
fn options_do_not_lift_a_much_lower_piece() {
    let r = blue_refs();
    let maxed = with(CHEST_140, &[opt(10, 40), opt(11, 40), opt(HP_OPT, 5000), opt(MP_OPT, 5000)]);
    assert!(equip::gain(&r, &maxed, &piece(CHEST_200, 0, 0)).unwrap() > equip::SWAP_MIN);
    let mut w = world();
    w.bag.insert(1, piece(CHEST_200, 0, 0));
    w.bag.insert(20, maxed);
    assert_eq!(swaps_of(&w, &r), None);
}

/// Leveling buys against the worn piece with its options (the shop's: lowest roll, no options).
#[test]
fn leveling_counts_the_worn_options_against_the_shop() {
    let r = blue_refs();
    let mut w = world();
    // The review's blue piece is not replaced by the shop's 206+206 ...
    w.bag.insert(1, good_blue(CHEST_200));
    assert!(equip::beats_npc(&w, &r, 1, CHEST_206, 10, None));
    // ... but one small option does not hold off the shop's 240+240,
    w.bag.insert(1, with(CHEST_200, &[opt(10, 2)]));
    assert!(!equip::beats_npc(&w, &r, 1, CHEST_240, 10, None));
    // nor do very large ones on a much lower piece.
    w.bag.insert(1, with(CHEST_140, &[opt(10, 40), opt(HP_OPT, 5000)]));
    assert!(!equip::beats_npc(&w, &r, 1, CHEST_200, 10, None));
    // Plain 205 against the shop's 206: bought; equal: not (nothing is bought for nothing).
    w.bag.insert(1, piece(CHEST_205, 0, 0));
    assert!(!equip::beats_npc(&w, &r, 1, CHEST_206, 10, None));
    w.bag.insert(1, piece(CHEST_206, 0, 0));
    assert!(equip::beats_npc(&w, &r, 1, CHEST_206, 10, None));
}

/// Leveling: a carried piece that is to be left alone does not stand in for the shop's.
#[test]
fn kept_carried_pieces_do_not_count_for_leveling() {
    let r = blue_refs();
    let mut w = world();
    w.bag.insert(1, piece(1, 0, 0));
    w.bag.insert(20, piece(2, 0, 0));
    let keep_none: &dyn Fn(u32, &ItemRef) -> bool = &|_, _| false;
    let keep_it: &dyn Fn(u32, &ItemRef) -> bool = &|id, _| id == 2;
    assert!(equip::beats_npc(&w, &r, 1, 2, 10, Some(keep_none)));
    assert!(!equip::beats_npc(&w, &r, 1, 2, 10, Some(keep_it)));
}

/// s6: a weaker ring that is kept, bare, or in a socket leveling buys for does not block the other.
#[test]
fn a_ring_left_alone_does_not_block_the_other() {
    let mut r = refs();
    r.local.items.insert(5, ring(0.0));
    for (s11, alone) in [(RING_A, 11u8), (5, 0), (RING_A, 99)] {
        let mut w = world();
        let mut worn11 = piece(s11, 0, 0);
        if s11 == 5 {
            // Bare: all stats 0.
            let mut bare = ring(0.0);
            for v in bare.fields.stats.as_mut().unwrap().iter_mut() {
                if v.is_finite() {
                    *v = 0.0;
                }
            }
            r.local.items.insert(5, bare);
            worn11 = piece(5, 0, 0);
        }
        w.bag.insert(11, worn11);
        w.bag.insert(12, piece(RING_B, 0, 0));
        w.bag.insert(20, piece(RING_B, 31 | (31 << 5), 0));
        let leave = move |socket: u8, s: &Slot| (alone == 11 && socket == 11 && s.ref_id == RING_A) || (alone == 99 && socket == 11);
        assert_eq!(equip::next_swap(&w, &r, &leave), Some(Swap { from: 20, socket: 12 }), "{s11} {alone}");
    }
}

/// Shields of another type are not swapped.
#[test]
fn a_shield_of_another_type_does_not_fit() {
    let mut r = refs();
    r.local.items.insert(1, armour(4, 1, 20.0));
    r.local.items.insert(2, armour(4, 2, 60.0));
    let mut w = world();
    w.bag.insert(7, piece(1, 0, 0));
    w.bag.insert(20, piece(2, 0, 0));
    assert!(!equip::fits(&w, &r, &w.bag[&20], 7));
    assert_eq!(equip::next_swap(&w, &r, &none), None);
}

/// The options' cap: STR 100 does not beat a sword 6% better.
#[test]
fn the_option_cap_holds() {
    let mut r = refs();
    // SWORD's physical mean is 55; this one's 58.3 (6% more).
    r.local.items.insert(1, weapon(2, 53.3, 5.0, 2.0));
    let strong = with(SWORD, &[opt(10, 100)]);
    assert!(equip::gain(&r, &strong, &piece(1, 0, 0)).unwrap() > 0.0);
}

/// Gloves go to socket 3.
#[test]
fn gloves_go_to_their_socket() {
    let mut r = refs();
    r.local.items.insert(1, armour(1, 5, 20.0));
    r.local.items.insert(2, armour(1, 5, 30.0));
    let mut w = world();
    w.bag.insert(3, piece(1, 0, 0));
    w.bag.insert(20, piece(2, 0, 0));
    assert_eq!(equip::next_swap(&w, &r, &none), Some(Swap { from: 20, socket: 3 }));
}

/// 47, the measure: the sword's gain is larger than the shoes'.
#[test]
fn gains_of_different_sockets_compare() {
    let r = refs();
    let sword = equip::gain(&r, &piece(SWORD, 0, 0), &piece(SWORD_2X, 0, 0)).unwrap();
    let shoes = equip::gain(&r, &piece(SHOES, 0, 0), &piece(SHOES, 31 << 15 | 31 << 20, 0)).unwrap();
    assert!(sword > shoes && shoes > equip::SWAP_MIN, "{sword} {shoes}");
}
