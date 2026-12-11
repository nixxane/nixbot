//! The buff weapon cycle, step by step, with the bag updated as the server's 0xB06D would.

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    cmd,
    profile::Profile,
    gear::{self, Need},
    refs::{self, ItemRef, Refs, Reqi, RefView, SkillRef},
    wire::Pos,
    world::{Slot, World},
};

const BUFF: u32 = 10376;
const COMBAT_WEAPON: u32 = 100; // a bow (kind 6, two-handed)
const BUFF_WEAPON: u32 = 200; // a staff (kind 11, two-handed)
const ONE_HAND_BUFF_WEAPON: u32 = 300; // a dark staff (kind 10, one-handed)
const SHIELD: u32 = 400;

fn weapon(kind: u32) -> u32 {
    0x2C | (6 << 7) | (kind << 11)
}

fn setup(buff_kind: u8) -> (World, RefView, Profile) {
    let mut refs = RefView::new(refs::empty());
    refs.local.items.insert(COMBAT_WEAPON, ItemRef { type_flags: weapon(6), name: "Bow".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    refs.local.items.insert(BUFF_WEAPON, ItemRef { type_flags: weapon(11), name: "Staff".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    refs.local.items.insert(ONE_HAND_BUFF_WEAPON, ItemRef { type_flags: weapon(10), name: "Dark staff".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    refs.local.items.insert(8, ItemRef { type_flags: 0x08EC, name: "HP potion".into(), codename: "".into(), params: [300, 0, 0, 0], fields: Default::default() });
    refs.local.items.insert(SHIELD, ItemRef { type_flags: 0x0C | (4 << 7), name: "Shield".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    refs.local.skills.insert(
        BUFF,
        SkillRef { group: 672, level: 1, name: "Guard".into(), duration_ms: 60_000, action_ms: 500, weapon_kinds: [buff_kind, 255], ..Default::default() },
    );
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 500;
    w.me.max_mp = 500;
    w.me.pos = Pos { region: 25256, x: 1000.0, y: 0.0, z: 450.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.combat.learned = vec![BUFF];
    w.bag.insert(6, Slot { ref_id: COMBAT_WEAPON, qty: 1, ..Default::default() });
    w.bag.insert(20, Slot { ref_id: BUFF_WEAPON, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: ONE_HAND_BUFF_WEAPON, qty: 1, ..Default::default() });
    w.bag.insert(30, Slot { ref_id: 8, qty: 50, ..Default::default() }); // HP potions
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.buffs = vec![(BUFF, 672, 3)];
    p.buff_swap = true;
    (w, refs, p)
}

/// What the server does on 0x706D: the two slots trade contents.
fn server_move(w: &mut World, (op, p): &(u16, Vec<u8>)) {
    assert_eq!(*op, 0x706D);
    let (src, dst) = (p[1], p[2]);
    let a = w.bag.remove(&src);
    let b = w.bag.remove(&dst);
    if let Some(a) = a {
        w.bag.insert(dst, a);
    }
    if let Some(b) = b {
        w.bag.insert(src, b);
    }
}

#[test]
fn wears_the_buff_weapon_casts_and_wears_the_combat_weapon_again() {
    let (mut w, refs, p) = setup(11);
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut step = |bot: &mut Bot, w: &World| {
        t += Duration::from_millis(400);
        (bot.tick(w, &refs, None, t), t)
    };
    // Stand still and start the cycle.
    let (f, _) = step(&mut bot, &w);
    assert_eq!(f, vec![cmd::move_to(1, w.me.pos)]);
    // Wear the staff from slot 20.
    let (f, _) = step(&mut bot, &w);
    assert_eq!(f, vec![cmd::move_item(20, 6)]);
    server_move(&mut w, &f[0]);
    // Confirmed: equip step done, then the buff is cast on self.
    let (f, _) = step(&mut bot, &w);
    assert!(f.is_empty());
    let (f, at) = step(&mut bot, &w);
    assert_eq!(f, vec![cmd::skill(BUFF, None)]);
    w.combat.last_cast_accept = Some((at, BUFF));
    // Wait out the cast, then wear the bow again (it now sits in slot 20).
    let mut back = vec![];
    for _ in 0..6 {
        let (f, _) = step(&mut bot, &w);
        if !f.is_empty() {
            back = f;
            break;
        }
    }
    assert_eq!(back, vec![cmd::move_item(20, 6)]);
    server_move(&mut w, &back[0]);
    let (_, _) = step(&mut bot, &w);
    assert_eq!(w.bag[&6].ref_id, COMBAT_WEAPON);
    assert!(bot.events.iter().any(|e| e.contains("combat weapon back in slot 6")), "{:?}", bot.events);
}

#[test]
fn two_handed_buff_weapon_takes_the_shield_off_first_and_puts_it_back() {
    let (mut w, refs, p) = setup(11);
    // Combat gear: a one-handed dark staff (kind 10) with a shield.
    w.bag.insert(6, Slot { ref_id: ONE_HAND_BUFF_WEAPON, qty: 1, ..Default::default() });
    w.bag.remove(&21);
    w.bag.insert(22, Slot { ref_id: COMBAT_WEAPON, qty: 1, ..Default::default() });
    w.bag.insert(7, Slot { ref_id: SHIELD, qty: 1, ..Default::default() });
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut sent = vec![];
    for i in 0..40 {
        t += Duration::from_millis(400);
        let f = bot.tick(&w, &refs, None, t);
        for fr in &f {
            if fr.0 == 0x706D {
                server_move(&mut w, fr);
                sent.push((fr.1[1], fr.1[2]));
            } else if fr.0 == 0x72CD {
                w.combat.last_cast_accept = Some((t, BUFF));
            }
        }
        if i > 3 && bot.events.iter().any(|e| e.contains("weapon cycle:")) {
            break;
        }
    }
    // Shield off to the first free bag slot (13), staff on, then dark staff and shield back.
    assert_eq!(sent, vec![(7, 13), (20, 6), (20, 6), (13, 7)], "{:?}", bot.events);
    assert_eq!(w.bag[&6].ref_id, ONE_HAND_BUFF_WEAPON);
    assert_eq!(w.bag[&7].ref_id, SHIELD);
}

#[test]
fn no_fitting_weapon_skips_the_cycle_without_casting() {
    let (mut w, refs, p) = setup(12); // needs a crossbow; none carried
    w.bag.remove(&20);
    w.bag.remove(&21);
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &refs, None, Instant::now());
    assert!(f.iter().all(|fr| fr.0 != 0x72CD), "must not cast a buff the worn weapon cannot");
    assert!(bot.events.iter().any(|e| e.contains("weapon cycle skipped")), "{:?}", bot.events);
}

#[test]
fn no_swap_while_attacked() {
    let (mut w, refs, p) = setup(11);
    let now = Instant::now();
    w.combat.attackers.insert(400_001, now);
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &refs, None, now);
    assert!(f.iter().all(|fr| fr.0 != 0x706D && fr.0 != 0x0009));
}

#[test]
fn an_unconfirmed_restore_move_is_sent_again_not_claimed_done() {
    let (mut w, refs, p) = setup(11);
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut restores = 0;
    let mut done_at_restore = None;
    for i in 0..80 {
        t += Duration::from_millis(400);
        let f = bot.tick(&w, &refs, None, t);
        for fr in &f {
            if fr.0 == 0x72CD {
                w.combat.last_cast_accept = Some((t, BUFF));
            } else if fr.0 == 0x706D {
                let staff_on = w.bag.get(&6).map(|s| s.ref_id) == Some(BUFF_WEAPON);
                if staff_on && fr.1[2] == 6 {
                    restores += 1;
                    // The first restore move is never answered; the second one is.
                    if restores >= 2 {
                        server_move(&mut w, fr);
                    }
                } else {
                    server_move(&mut w, fr);
                }
            }
        }
        if restores == 1 && done_at_restore.is_none() {
            done_at_restore = Some(i);
            assert!(!bot.events.iter().any(|e| e.contains("back in slot 6")), "{:?}", bot.events);
        }
        if bot.events.iter().any(|e| e.starts_with("weapon cycle:")) {
            break;
        }
    }
    assert_eq!(restores, 2, "the restore move goes out again: {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("restore move 20→6 not confirmed") && e.contains("combat weapon back in slot 6")), "{:?}", bot.events);
    assert_eq!(w.bag[&6].ref_id, COMBAT_WEAPON);
}

#[test]
fn a_restore_never_confirmed_ends_saying_the_weapon_is_not_worn() {
    let (mut w, refs, p) = setup(11);
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut restores = 0;
    for _ in 0..200 {
        t += Duration::from_millis(400);
        let f = bot.tick(&w, &refs, None, t);
        for fr in &f {
            if fr.0 == 0x72CD {
                w.combat.last_cast_accept = Some((t, BUFF));
            } else if fr.0 == 0x706D {
                if w.bag.get(&6).map(|s| s.ref_id) == Some(BUFF_WEAPON) {
                    restores += 1; // never answered
                } else {
                    server_move(&mut w, fr);
                }
            }
        }
        if bot.events.iter().any(|e| e.starts_with("weapon cycle:")) {
            break;
        }
    }
    assert_eq!(restores, 3, "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("combat weapon still not worn: move 20→6 not confirmed 3 times")), "{:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.contains("back in slot 6") || e.contains("back on")), "{:?}", bot.events);
}

const ATTACK: u32 = 8769;

/// A wizard: the attack rotation needs a two-handed staff (kind 11); no buffs.
fn wizard() -> (World, RefView, Profile) {
    let (mut w, mut refs, mut p) = setup(11);
    refs.local.skills.insert(
        ATTACK,
        SkillRef { group: 900, level: 1, name: "Fire".into(), action_ms: 500, target_required: true, weapon_kinds: [11, 255], ..Default::default() },
    );
    w.combat.learned = vec![ATTACK];
    p.buffs = vec![];
    p.rotations.insert("normal".into(), vec![(ATTACK, 0)]);
    w.bag.remove(&6);
    (w, refs, p)
}

#[test]
fn guard_wears_a_fitting_staff_when_the_weapon_slot_is_empty() {
    let (mut w, refs, p) = wizard();
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut moves = vec![];
    for _ in 0..20 {
        t += Duration::from_millis(400);
        for fr in bot.tick(&w, &refs, None, t) {
            if fr.0 == 0x706D {
                moves.push((fr.1[1], fr.1[2]));
                server_move(&mut w, &fr);
            }
        }
        if bot.events.iter().any(|e| e.starts_with("weapon guard: combat weapon back")) {
            break;
        }
    }
    assert_eq!(moves, vec![(20, 6)], "{:?}", bot.events);
    assert_eq!(w.bag[&6].ref_id, BUFF_WEAPON);
    assert!(bot.events.iter().any(|e| e.contains("weapon guard: no weapon worn; wearing Staff from slot 20")), "{:?}", bot.events);
}

#[test]
fn guard_swaps_out_a_weapon_the_rotation_cannot_use() {
    let (mut w, refs, p) = wizard();
    w.bag.insert(6, Slot { ref_id: COMBAT_WEAPON, qty: 1, ..Default::default() }); // a bow
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut moves = vec![];
    for _ in 0..20 {
        t += Duration::from_millis(400);
        for fr in bot.tick(&w, &refs, None, t) {
            if fr.0 == 0x706D {
                moves.push((fr.1[1], fr.1[2]));
                server_move(&mut w, &fr);
            }
        }
    }
    assert_eq!(moves, vec![(20, 6)], "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("Bow cannot cast the attack skills")), "{:?}", bot.events);
}

#[test]
fn guard_waits_while_attacked() {
    let (w0, refs, p) = wizard();
    let mut w = w0;
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    for _ in 0..20 {
        t += Duration::from_millis(400);
        w.combat.attackers.insert(400_001, t);
        let f = bot.tick(&w, &refs, None, t);
        assert!(f.iter().all(|fr| fr.0 != 0x706D), "{f:?}");
    }
    assert!(!bot.events.iter().any(|e| e.contains("weapon guard")), "{:?}", bot.events);
}

#[test]
fn guard_does_nothing_when_the_right_weapon_is_worn() {
    let (mut w, refs, p) = wizard();
    w.bag.remove(&20);
    w.bag.insert(6, Slot { ref_id: BUFF_WEAPON, qty: 1, ..Default::default() });
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    for _ in 0..20 {
        t += Duration::from_millis(400);
        let f = bot.tick(&w, &refs, None, t);
        assert!(f.iter().all(|fr| fr.0 != 0x706D && fr.0 != 0x0009), "{f:?}");
    }
    assert!(!bot.events.iter().any(|e| e.contains("weapon guard")), "{:?}", bot.events);
}

// ---- Cleric buffs: the server judges the skill's required items (reqi), not its weapon kinds ----

const REQI_BUFF: u32 = 10400;
const RING_BUFF: u32 = 10401; // needs armour only
const HARP: u32 = 500; // kind 14, worn
const ROD: u32 = 501; // the Cleric rod, kind 15
const SWORD: u32 = 502; // kind 7

/// A Cleric: a harp worn, a rod in the bag, a buff whose reqi names the rod.
fn cleric() -> (World, RefView, Profile) {
    let (mut w, mut refs, mut p) = setup(11);
    for (id, kind, name) in [(HARP, 14, "Harp"), (ROD, 15, "Rod"), (SWORD, 7, "Sword")] {
        refs.local.items.insert(id, ItemRef { type_flags: weapon(kind), name: name.into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    }
    let skill = |name: &str, pairs: Vec<(u32, u32)>| SkillRef {
        group: 700,
        level: 1,
        name: name.into(),
        duration_ms: 60_000,
        action_ms: 500,
        weapon_kinds: [255, 255],
        required_items: Some(Reqi { all: false, pairs }),
        ..Default::default()
    };
    refs.local.skills.insert(REQI_BUFF, SkillRef { group: 673, ..skill("Bless", vec![(6, 15)]) });
    refs.local.skills.insert(RING_BUFF, SkillRef { group: 674, ..skill("Plate", vec![(1, 0)]) });
    w.bag.clear();
    w.bag.insert(6, Slot { ref_id: HARP, qty: 1, ..Default::default() });
    w.bag.insert(22, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    w.combat.learned = vec![REQI_BUFF, RING_BUFF];
    p.buffs = vec![(REQI_BUFF, 673, 3)];
    (w, refs, p)
}

#[test]
fn a_skill_with_a_required_weapon_needs_that_kind_and_mismatches_a_harp() {
    let (w, refs, _) = cleric();
    let sk = refs.skill(REQI_BUFF).unwrap();
    assert_eq!(gear::needs(sk), Some(vec![15]));
    assert!(gear::mismatch(&w, &refs, sk));
    assert_eq!(gear::mismatch_text(&w, &refs, sk).unwrap(), "needs a Cleric rod (kind 15), the worn weapon is a harp (kind 14)");
    // With the rod worn it no longer mismatches.
    let mut w = w;
    w.bag.insert(6, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    assert!(!gear::mismatch(&w, &refs, sk));
    assert!(gear::mismatch_text(&w, &refs, sk).is_none());
}

#[test]
fn required_items_a_weapon_cannot_meet_keep_the_old_behaviour() {
    let (w, refs, _) = cleric();
    let armour = refs.skill(RING_BUFF).unwrap();
    assert_eq!(gear::need(armour), Need::Other);
    assert_eq!(gear::needs(armour), None);
    assert!(!gear::mismatch(&w, &refs, armour));
    // A weapon pair beside an armour pair could be met by the armour: no swap either.
    let mixed = SkillRef { required_items: Some(Reqi { all: false, pairs: vec![(6, 15), (1, 0)] }), ..Default::default() };
    assert_eq!(gear::need(&mixed), Need::Other);
    // Under "all" two weapon kinds can never both be worn; one kind can.
    let two = SkillRef { required_items: Some(Reqi { all: true, pairs: vec![(6, 15), (6, 14)] }), ..Default::default() };
    assert_eq!(gear::need(&two), Need::Other);
    let any_of = SkillRef { required_items: Some(Reqi { all: false, pairs: vec![(6, 15), (6, 14)] }), ..Default::default() };
    assert_eq!(gear::needs(&any_of), Some(vec![15, 14]));
    // Required items we cannot read count as items the weapon cycle cannot wear.
    let unreadable = SkillRef { required_items: Some(Reqi::default()), ..Default::default() };
    assert_eq!(gear::need(&unreadable), Need::Other);
    assert_eq!(gear::need(&SkillRef { weapon_kinds: [255, 255], ..Default::default() }), Need::Any);
}

#[test]
fn reqi_is_read_from_the_references_rows() {
    let mut r = Refs::default();
    r.add(&serde_json::json!({"refSkillSnapshot": [
        {"id": 1, "ui": {"admit": {"weaponKinds": [255, 255], "reqi": {"all": true, "pairs": [[6, 15]]}}}},
        {"id": 2, "ui": {"admit": {"weaponKinds": [11, 255]}}},
    ]}));
    assert_eq!(r.skills[&1].required_items, Some(Reqi { all: true, pairs: vec![(6, 15)] }));
    assert_eq!(gear::needs(&r.skills[&1]), Some(vec![15]));
    assert_eq!(r.skills[&2].required_items, None);
    assert_eq!(gear::needs(&r.skills[&2]), Some(vec![11]));
}

#[test]
fn pick_finds_the_rod_in_the_bag() {
    let (w, refs, _) = cleric();
    assert_eq!(gear::pick(&w, &refs, &[15]), Some(22));
    assert_eq!(gear::pick(&w, &refs, &[11]), None);
}

#[test]
fn a_required_weapon_buff_is_cast_through_the_weapon_cycle() {
    let (mut w, refs, p) = cleric();
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut moves = vec![];
    let mut cast = false;
    for _ in 0..30 {
        t += Duration::from_millis(400);
        for fr in bot.tick(&w, &refs, None, t) {
            if fr.0 == 0x706D {
                moves.push((fr.1[1], fr.1[2]));
                server_move(&mut w, &fr);
            } else if fr == cmd::skill(REQI_BUFF, None) {
                assert_eq!(w.bag[&6].ref_id, ROD, "cast with the rod worn");
                cast = true;
                w.combat.last_cast_accept = Some((t, REQI_BUFF));
            }
        }
    }
    assert!(cast, "{:?}", bot.events);
    assert_eq!(moves, vec![(22, 6), (22, 6)], "{:?}", bot.events);
    assert_eq!(w.bag[&6].ref_id, HARP);
}

#[test]
fn a_skipped_cycle_says_what_the_bag_holds() {
    let (mut w, refs, p) = cleric();
    w.bag.remove(&22);
    w.bag.insert(23, Slot { ref_id: SWORD, qty: 1, ..Default::default() });
    w.bag.insert(24, Slot { ref_id: 9999, qty: 1, ..Default::default() }); // no reference row
    w.unread_slots.insert(25);
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &refs, None, Instant::now());
    assert!(f.iter().all(|fr| fr.0 != 0x72CD), "{f:?}");
    let line = bot.events.iter().find(|e| e.contains("weapon cycle skipped")).unwrap_or_else(|| panic!("{:?}", bot.events));
    assert!(line.contains("worn weapon: harp (kind 14)"), "{line}");
    assert!(line.contains("bag weapons: slot 23 one-handed sword (kind 7)"), "{line}");
    assert!(line.contains("unknown reference: slot 24 ref 9999"), "{line}");
    assert!(line.contains("not readable: 25"), "{line}");
}

#[test]
fn the_wrong_weapon_answer_is_named() {
    let (w, refs, _) = cleric();
    let text = gear::wrong_weapon_text(&w, &refs, refs.skill(REQI_BUFF));
    assert_eq!(text, "wrong weapon (0x0d): needs Cleric rod (kind 15); worn: harp (kind 14)");
    assert_eq!(gear::WRONG_WEAPON, 0x0d);
}

#[test]
fn a_cast_refused_inside_the_cycle_holds_the_next_cycle_off() {
    let (mut w, refs, p) = cleric();
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let mut casts = 0;
    // 200 ticks of 400 ms: 80 s, inside the 120 s hold.
    for _ in 0..200 {
        t += Duration::from_millis(400);
        for fr in bot.tick(&w, &refs, None, t) {
            if fr.0 == 0x706D {
                server_move(&mut w, &fr);
            } else if fr == cmd::skill(REQI_BUFF, None) {
                casts += 1;
                w.combat.last_cast_refusal = Some((t, gear::WRONG_WEAPON));
            }
        }
    }
    assert_eq!(casts, 1, "{:?}", bot.events);
    assert_eq!(bot.events.iter().filter(|e| e.contains("weapon cycle for")).count(), 1, "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("refused: wrong weapon (0x0d)")), "{:?}", bot.events);
    assert_eq!(w.bag[&6].ref_id, HARP);
}

#[test]
fn five_matching_weapon_pairs_under_all_are_not_swapped_for() {
    let five = SkillRef { required_items: Some(Reqi { all: true, pairs: vec![(6, 15); 5] }), ..Default::default() };
    assert_eq!(gear::need(&five), Need::Other);
    let four = SkillRef { required_items: Some(Reqi { all: true, pairs: vec![(6, 15); 4] }), ..Default::default() };
    assert_eq!(gear::needs(&four), Some(vec![15]));
}

#[test]
fn a_combat_shield_that_left_the_bag_holds_the_next_cycle_off() {
    let (mut w, refs, p) = setup(11);
    w.bag.insert(6, Slot { ref_id: ONE_HAND_BUFF_WEAPON, qty: 1, ..Default::default() });
    w.bag.remove(&21);
    w.bag.insert(22, Slot { ref_id: COMBAT_WEAPON, qty: 1, ..Default::default() });
    w.bag.insert(7, Slot { ref_id: SHIELD, qty: 1, ..Default::default() });
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    for _ in 0..200 {
        t += Duration::from_millis(400);
        for fr in bot.tick(&w, &refs, None, t) {
            if fr.0 == 0x706D {
                server_move(&mut w, &fr);
                // The shield, taken off to slot 13, is gone before it can be worn again.
                if fr.1[1] == 7 {
                    w.bag.remove(&13);
                }
            } else if fr.0 == 0x72CD {
                w.combat.last_cast_accept = Some((t, BUFF));
            }
        }
    }
    assert!(bot.events.iter().any(|e| e.contains("its shield is not in the bag")), "{:?}", bot.events);
    assert_eq!(bot.events.iter().filter(|e| e.contains("weapon cycle for")).count(), 1, "{:?}", bot.events);
}

/// The town round keeps the weapon the cycle would wear: the bot works out the kinds its buffs need from its own list
/// (town_rules.rs `buff_kept`), only with buff swapping on (`town_rules::buff_slots` leaves out a kind the worn weapon already fits).
#[test]
fn the_bot_tells_the_town_round_which_weapon_kinds_its_buffs_need() {
    let (w, refs, p) = setup(11);
    let mut bot = Bot::new(p.clone(), w.me.pos);
    bot.tick(&w, &refs, None, Instant::now());
    assert_eq!(bot.profile.town.buff_weapons, vec![vec![11]]);
    let mut off = p;
    off.buff_swap = false;
    let mut bot = Bot::new(off, w.me.pos);
    bot.tick(&w, &refs, None, Instant::now());
    assert!(bot.profile.town.buff_weapons.is_empty());
}
