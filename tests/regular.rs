//! Leveling's regular way back (leveling.regularFrom): below it a leveling character walks back
//! from town; at or above it, it goes back as the player's own characters do (a reverse return
//! scroll to the last recall point, after a death too, bought from the Item Mall when short), and a
//! newly reached hunting spot is made the recall point with one return scroll. Settings files live
//! in a temporary folder (NIXDECK_DATA_DIR), never the player's own.

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd::{self, Frame},
    mall::{MallState, Offer, REVERSE_REF},
    profile::Profile,
    refs::{self, ItemFields, ItemRef, RefView},
    town::{Supply, TownSettings},
    wire::Pos,
    world::{Slot, World},
};

const HP: u32 = 8;
const RETURN: u32 = 61;
const REVERSE_TF: u32 = 0x19EC;

fn temp_data() -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("regular-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same values.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        // No route data in a test: walks go by legs.
        std::env::set_var("NIX_NAVDATA", "0");
    }
    dir
}

fn hotan(x: f32, z: f32) -> Pos {
    Pos { region: 23687, x, y: 243.0, z }
}

fn spot() -> Pos {
    Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 }
}

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0, 1, 0, 0], fields: ItemFields { rarity: Some(0), can_sell: Some(1), max_stack: 1000, ..Default::default() } }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(HP, item(0x08EC, "HP potion (X-Large)", "ITEM_ETC_HP_POTION_05"));
    r.local.items.insert(RETURN, item(0x09EC, "Return Scroll", "ITEM_ETC_SCROLL_RETURN_01"));
    r.local.items.insert(REVERSE_REF, item(REVERSE_TF, "Reverse Return Scroll", "ITEM_ETC_SCROLL_REVERSE_RETURN"));
    r
}

fn world(at: Pos, level: u32) -> World {
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.level = level;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 1000;
    w.me.max_mp = 1000;
    w.me.gold = 1_000_000;
    w.me.pos = at;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    // Potions at the target: the round has nothing to buy.
    w.bag.insert(20, Slot { ref_id: HP, qty: 300, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    w
}

/// A zero-setup leveler as the deck creates them (leveling on, the pickup pet's 88 silk, no
/// reverse scrolls, walking back), the other leveling parts off so only the way back is tested.
fn leveler() -> Profile {
    let mut p = Profile::default();
    p.center = Some(spot());
    p.travel = false;
    p.town = TownSettings {
        enabled: true,
        revive: true,
        return_by: "reverse".into(),
        death_return: "recall".into(),
        supplies: vec![Supply { kind: "hp", ref_id: HP, low: 20, target: 300 }],
        ..Default::default()
    };
    p.leveling.on = true;
    p.leveling.spots = false;
    p.leveling.gear = false;
    p.leveling.move_town = false;
    p.leveling.skills = false;
    p.leveling.regular_from = 60;
    p.mall.walks_back = true;
    p.mall.budget = 88;
    p.mall.pet = false;
    p
}

/// Ticks (300 ms apart) with the server moving the character, until `stop` or 400 ticks.
fn run(bot: &mut Bot, w: &mut World, r: &RefView, t: &mut Instant, stop: impl Fn(&Bot, &[Frame]) -> bool) -> Vec<Frame> {
    let mut sent = vec![];
    for _ in 0..400 {
        *t += Duration::from_millis(300);
        let out = bot.tick(w, r, None, *t);
        for (op, p) in &out {
            if *op == 0x0009 {
                w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: w.me.pos.y, z: i16::from_le_bytes([p[12], p[13]]) as f32 };
            }
        }
        sent.extend(out);
        if stop(bot, &sent) {
            break;
        }
    }
    sent
}

/// The stale recall point a_new_spot_becomes_the_recall_point_with_one_return_scroll starts with.
fn p_old() -> Option<Pos> {
    Some(Pos { region: 23664, x: 1500.0, y: 0.0, z: 100.0 })
}

fn round_over(bot: &Bot, _: &[Frame]) -> bool {
    bot.events.iter().any(|e| e.ends_with("town: round done"))
}

#[test]
fn below_regular_from_the_leveler_walks_back() {
    temp_data();
    let r = refs();
    let mut w = world(hotan(1138.0, 153.0), 59);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    // Leveling still picks its spots (a hand-set spot is regular at any level).
    let mut p = leveler();
    p.leveling.spots = true;
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, round_over);
    assert!(round_over(&bot, &sent), "{:?}", bot.events);
    assert!(!sent.iter().any(|f| f.0 == 0x75BD && f.1.len() == 4), "no reverse scroll: {sent:?}");
    assert!(bot.walk.is_some() && bot.mode == Mode::Hunting, "{:?} {:?}", bot.mode, bot.events);
    assert!(bot.events.iter().any(|e| e.contains("walking to the hunting spot")), "{:?}", bot.events);
}

#[test]
fn at_regular_from_a_reverse_scroll_goes_to_the_last_recall_point() {
    temp_data();
    let r = refs();
    let mut w = world(hotan(1138.0, 153.0), 60);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    // The recall point is this spot's (way_back: a stale one walks instead).
    let mut p = leveler();
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, |b, _| matches!(b.mode, Mode::Reversing { .. }));
    assert!(sent.contains(&cmd::use_reverse(22, REVERSE_TF, 2)), "{sent:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("reverse return scroll to the last recall point")), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("leveling: level 60 (regular from 60)")), "{:?}", bot.events);
}

#[test]
fn regular_after_a_death_near_the_spot_reverses_to_the_death_point() {
    temp_data();
    let r = refs();
    let mut w = world(spot(), 61);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    w.me.dead = true;
    w.me.hp = 0;
    let mut p = leveler();
    p.town.death_return = "death".into();
    // Died at the spot: back to where it died (choice 3), recall point or not.
    p.recall = None;
    let mut bot = Bot::new(p, spot());
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    // Revived at the return point: Hotan.
    w.combat.resets += 1;
    w.me.dead = false;
    w.me.hp = 1000;
    w.me.pos = hotan(1138.0, 153.0);
    let mut t = t0 + Duration::from_secs(7);
    let sent = run(&mut bot, &mut w, &r, &mut t, |b, _| matches!(b.mode, Mode::Reversing { .. }));
    assert!(sent.contains(&cmd::use_reverse(22, REVERSE_TF, 3)), "{sent:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("reverse return scroll to the death point")), "{:?}", bot.events);
}

#[test]
fn regular_after_a_death_far_from_the_spot_uses_the_recall_point() {
    temp_data();
    let r = refs();
    // Died far from this hunt (another region): the recall point at the spot, not the death point.
    let mut w = world(hotan(600.0, 600.0), 61);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    w.me.dead = true;
    w.me.hp = 0;
    let mut p = leveler();
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let mut bot = Bot::new(p, spot());
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    w.combat.resets += 1;
    w.me.dead = false;
    w.me.hp = 1000;
    w.me.pos = hotan(1138.0, 153.0);
    let mut t = t0 + Duration::from_secs(7);
    let sent = run(&mut bot, &mut w, &r, &mut t, |b, _| matches!(b.mode, Mode::Reversing { .. }));
    assert!(sent.contains(&cmd::use_reverse(22, REVERSE_TF, 2)), "{sent:?} {:?}", bot.events);
}

fn mall(silk: u64) -> MallState {
    let offer = Offer { group: 1, shop: 2, tab: 3, slot: 4, package_id: 77, silk: 14, gift_silk: 0, purchase_limit: 99, item_ids: vec![REVERSE_REF] };
    MallState { offers: vec![offer], silk, revision: 1, ..Default::default() }
}

#[test]
fn regular_without_a_reverse_scroll_buys_one_or_walks_for_want_of_silk() {
    temp_data();
    let r = refs();
    // Silk in the wallet: the round ends with an order (the leveler's 88 silk budget is raised).
    let mut w = world(hotan(1138.0, 153.0), 60);
    w.mall = Some(mall(412));
    let mut p = leveler();
    p.mall.budget = 0;
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let mut bot = Bot::new(p.clone(), spot());
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, |_, s| s.iter().any(|f| f.0 == 0x706D));
    assert!(matches!(bot.mode, Mode::MallReverse { .. }), "{:?} {:?}", bot.mode, bot.events);
    assert!(sent.iter().any(|f| f.0 == 0x706D), "{sent:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.ends_with("item mall: 412 silk, 0 gift silk")), "{:?}", bot.events);
    // No silk: the walk, once, with the reason.
    let mut w = world(hotan(1138.0, 153.0), 60);
    w.mall = Some(mall(0));
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    run(&mut bot, &mut w, &r, &mut t, |b, _| b.walk.is_some());
    assert!(bot.events.iter().any(|e| e.contains("leaving town on foot: Not enough silk for Reverse Return Scroll.")), "{:?}", bot.events);
    assert!(bot.walk.is_some() && bot.mode == Mode::Hunting, "{:?} {:?}", bot.mode, bot.events);
    for _ in 0..20 {
        t += Duration::from_millis(300);
        bot.tick(&w, &r, None, t);
    }
    assert_eq!(bot.events.iter().filter(|e| e.contains("leaving town on foot")).count(), 1, "{:?}", bot.events);
}

/// From 1500 away: the walk to the spot, then the character stands at the spot.
fn walk_to_the_spot(bot: &mut Bot, w: &mut World, r: &RefView, t: &mut Instant) {
    w.me.pos = Pos { x: 1700.0, ..spot() };
    // The first free tick may open the Item Mall's catalogue (the regular budget); then the walk.
    for _ in 0..3 {
        *t += Duration::from_millis(300);
        bot.tick(w, r, None, *t);
    }
    assert!(bot.walk.is_some(), "{:?}", bot.events);
    w.me.pos = Pos { x: 205.0, ..spot() };
    *t += Duration::from_millis(300);
    bot.tick(w, r, None, *t);
    assert!(bot.events.iter().any(|e| e.ends_with("arrived at the hunting spot")), "{:?}", bot.events);
}

#[test]
fn a_new_spot_becomes_the_recall_point_by_use_and_cancel() {
    let dir = temp_data();
    let r = refs();
    let name = "RegularMark";
    let file = nix_native::profile::path_for(name).unwrap();
    assert!(file.starts_with(&dir));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"character":"RegularMark","profile":{"leveling":{"on":true}}}"#).unwrap();
    let mut w = world(spot(), 60);
    w.me.name = name.into();
    let mut p = leveler();
    p.recall = p_old();
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    walk_to_the_spot(&mut bot, &mut w, &r, &mut t);
    // Not at once: the spot settles first.
    t += Duration::from_secs(5);
    bot.tick(&w, &r, None, t);
    assert_eq!(bot.mode, Mode::Hunting);
    t += Duration::from_secs(25);
    let out = bot.tick(&w, &r, None, t);
    assert_eq!(out, vec![cmd::use_item(21, 0x09EC)], "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.ends_with("return scroll: marking this spot as the recall point")), "{:?}", bot.events);
    // No town trip: it stays hunting, and holds while the use is unanswered.
    assert_eq!(bot.mode, Mode::Hunting);
    t += Duration::from_millis(300);
    assert_eq!(bot.tick(&w, &r, None, t), vec![]);
    // The server starts the cast (channel 11, the use answered, the scroll spent): the cancel.
    w.combat.teleporting = true;
    w.combat.item_reply = Some((t, true, 0));
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 2, ..Default::default() });
    t += Duration::from_millis(300);
    assert_eq!(bot.tick(&w, &r, None, t), vec![cmd::return_cancel()], "{:?}", bot.events);
    let at = Pos { x: 205.0, ..spot() };
    assert_eq!(bot.profile.recall, Some(at), "{:?}", bot.events);
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["profile"]["leveling"]["recall"], serde_json::json!({ "regionId": 23664, "x": 205.0, "y": 0.0, "z": 900.0 }));
    assert_eq!(nix_native::profile::load(name).recall, Some(at), "loaded at start");
    assert!(bot.events.iter().any(|e| e.contains("the cast started; cancelled, this spot is the recall point now")), "{:?}", bot.events);
    // The cancel takes (channel 11 ends): hunting on at the spot, never a town trip, one mark.
    w.combat.teleporting = false;
    let mut sent = vec![];
    for _ in 0..40 {
        t += Duration::from_secs(2);
        sent.extend(bot.tick(&w, &r, None, t));
        assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
    }
    assert!(!sent.iter().any(|f| f.0 == 0x75BD || f.0 == 0x72DD), "{sent:?}");
    assert_eq!(bot.events.iter().filter(|e| e.contains("marking this spot")).count(), 1);
    assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.contains("town: starting the round")), "{:?}", bot.events);
}

#[test]
fn a_mark_never_accepted_gives_up_after_ten_seconds_without_a_town_trip() {
    temp_data();
    let r = refs();
    let mut w = world(spot(), 60);
    let mut p = leveler();
    p.recall = p_old();
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    walk_to_the_spot(&mut bot, &mut w, &r, &mut t);
    t += Duration::from_secs(30);
    let mut uses = 0;
    for attempt in 1..=3 {
        let out = bot.tick(&w, &r, None, t);
        assert_eq!(out, vec![cmd::use_item(21, 0x09EC)], "attempt {attempt}: {:?}", bot.events);
        uses += 1;
        // No answer: holds for 10 s, then gives up (no cancel, no town).
        for _ in 0..9 {
            t += Duration::from_secs(1);
            assert_eq!(bot.tick(&w, &r, None, t), vec![], "{:?}", bot.events);
        }
        t += Duration::from_millis(1100);
        let out = bot.tick(&w, &r, None, t);
        assert!(!out.iter().any(|f| f.0 == 0x72DD || f.0 == 0x75BD), "{out:?}");
        assert_eq!(bot.mode, Mode::Hunting);
        assert_eq!(bot.profile.recall, p_old(), "nothing saved");
        let want = if attempt < 3 { "was not accepted within 10 s; trying again later" } else { "was not accepted within 10 s; not trying this spot again" };
        assert!(bot.events.iter().any(|e| e.ends_with(want)), "attempt {attempt}: {:?}", bot.events);
        // Tried again after the spot settles again.
        t += Duration::from_secs(26);
    }
    // Three tries at this spot, then no more.
    let mut sent = vec![];
    for _ in 0..30 {
        t += Duration::from_secs(3);
        sent.extend(bot.tick(&w, &r, None, t));
    }
    assert_eq!(uses, 3);
    assert!(!sent.iter().any(|f| f.0 == 0x75BD), "{sent:?}");
    assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.contains("town: starting the round")), "{:?}", bot.events);
}

#[test]
fn a_mark_that_lands_in_town_anyway_is_a_town_trip() {
    temp_data();
    let r = refs();
    let mut w = world(spot(), 60);
    let mut p = leveler();
    p.recall = p_old();
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    walk_to_the_spot(&mut bot, &mut w, &r, &mut t);
    t += Duration::from_secs(30);
    assert_eq!(bot.tick(&w, &r, None, t), vec![cmd::use_item(21, 0x09EC)], "{:?}", bot.events);
    w.combat.teleporting = true;
    t += Duration::from_millis(300);
    assert_eq!(bot.tick(&w, &r, None, t), vec![cmd::return_cancel()]);
    // The cast still shows: the cancel again 2 s later.
    t += Duration::from_millis(2100);
    assert_eq!(bot.tick(&w, &r, None, t), vec![cmd::return_cancel()]);
    t += Duration::from_millis(300);
    assert_eq!(bot.tick(&w, &r, None, t), vec![]);
    // Landed in Hotan all the same: the round, as after any return scroll.
    w.combat.teleporting = false;
    w.combat.resets += 1;
    w.me.pos = hotan(1138.0, 153.0);
    t += Duration::from_millis(300);
    bot.tick(&w, &r, None, t);
    assert_eq!(bot.mode, Mode::Town, "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("the mark's cast was not cancelled in time; in town, so the round")), "{:?}", bot.events);
    assert_eq!(bot.profile.recall, Some(Pos { x: 205.0, ..spot() }), "the point was saved at the cast's start");
}

#[test]
fn a_recall_point_at_the_spot_needs_no_return_scroll() {
    temp_data();
    let r = refs();
    let mut w = world(spot(), 60);
    let mut p = leveler();
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    walk_to_the_spot(&mut bot, &mut w, &r, &mut t);
    let mut sent = vec![];
    for _ in 0..12 {
        t += Duration::from_secs(5);
        sent.extend(bot.tick(&w, &r, None, t));
    }
    assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
    assert!(!sent.iter().any(|f| f.0 == 0x75BD), "{sent:?}");
    assert!(!bot.events.iter().any(|e| e.contains("marking this spot")), "{:?}", bot.events);
    // Below regularFrom, picking its own spots, a leveler is not regular (nothing to mark); with
    // its spot set by hand it is, at any level (regular_from_reads_from_the_profile).
    let mut p = leveler();
    p.leveling.spots = true;
    assert!(!p.leveling.regular_at(59) && p.leveling.regular_at(60));
}

#[test]
fn regular_from_reads_from_the_profile() {
    let pr = serde_json::json!({ "leveling": { "on": true, "regularFrom": 45 } });
    let l = nix_native::leveling::LevelingSettings::from_profile(&pr);
    assert_eq!(l.regular_from, 45);
    assert!(l.regular_at(45) && !l.regular_at(44));
    let d = nix_native::leveling::LevelingSettings::from_profile(&serde_json::json!({ "leveling": { "on": true } }));
    assert_eq!(d.regular_from, 60, "the default");
    let never = nix_native::leveling::LevelingSettings::from_profile(&serde_json::json!({ "leveling": { "on": true, "regularFrom": 0 } }));
    assert!(!never.regular_at(90), "0: never");
    let off = nix_native::leveling::LevelingSettings::from_profile(&serde_json::json!({ "leveling": { "on": false } }));
    assert!(!off.regular_at(90), "not a leveler");
    // A spot set by hand (leveling's spot moves off): regular at any level, even with 0.
    let hand = nix_native::leveling::LevelingSettings::from_profile(&serde_json::json!({ "leveling": { "on": true, "spots": false, "regularFrom": 0 } }));
    assert!(hand.regular_at(12));
}


#[test]
fn a_stale_recall_point_walks_from_town_instead_of_reversing() {
    temp_data();
    let r = refs();
    let mut w = world(hotan(1138.0, 153.0), 62);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    // The recall point is the previous spot's, 1 300 units off this one (radius 1.5 is the limit).
    let mut p = leveler();
    p.recall = Some(Pos { x: 1500.0, ..spot() });
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, round_over);
    assert!(round_over(&bot, &sent), "{:?}", bot.events);
    assert!(!sent.iter().any(|f| f.0 == 0x75BD && f.1.len() == 4), "no reverse scroll: {sent:?}");
    assert!(bot.walk.is_some() && bot.mode == Mode::Hunting, "{:?} {:?}", bot.mode, bot.events);
    assert!(bot.events.iter().any(|e| e.contains("regular way back: the recall point is 1300 from this hunting spot; walking from town")), "{:?}", bot.events);
    // No recall point at all: the walk too.
    let mut w = world(hotan(1138.0, 153.0), 62);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    let mut bot = Bot::new(leveler(), spot());
    let sent = run(&mut bot, &mut w, &r, &mut t, round_over);
    assert!(!sent.iter().any(|f| f.0 == 0x75BD && f.1.len() == 4), "{sent:?}");
    assert!(bot.events.iter().any(|e| e.contains("no recall point at this hunting spot yet")), "{:?}", bot.events);
}

#[test]
fn a_recall_point_at_the_center_means_a_reverse() {
    temp_data();
    let r = refs();
    let mut w = world(hotan(1138.0, 153.0), 62);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    let mut p = leveler();
    p.recall = Some(spot());
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, |b, _| matches!(b.mode, Mode::Reversing { .. }));
    assert!(sent.contains(&cmd::use_reverse(22, REVERSE_TF, 2)), "{sent:?} {:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.contains("walking from town")), "{:?}", bot.events);
}

const MOB: u32 = 900_001;

fn mob(at: Pos) -> nix_native::world::Entity {
    nix_native::world::Entity {
        ref_id: 1933,
        kind: nix_native::world::Kind::Monster,
        pos: Pos { x: at.x + 30.0, ..at },
        name: None,
        hp: Some(500),
        dead: false,
        rarity: 0,
        aux: 0,
        attack_flags: 0x10,
        gold: 0,
        owner: None,
        owner_gid: None,
    }
}

#[test]
fn no_recall_mark_while_attacked() {
    // Only when quiet: no skill can be cast during the scroll's cast, and marking mid-fight kills.
    temp_data();
    let r = refs();
    let mut w = world(spot(), 60);
    let mut p = leveler();
    p.recall = p_old();
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    walk_to_the_spot(&mut bot, &mut w, &r, &mut t);
    w.ents.insert(MOB, mob(w.me.pos));
    for _ in 0..20 {
        t += Duration::from_secs(2);
        w.combat.attackers.insert(MOB, t);
        bot.tick(&w, &r, None, t);
        assert!(!bot.events.iter().any(|e| e.contains("marking this spot")), "{:?}", bot.events);
    }
    w.ents.remove(&MOB);
    bot.target = None;
    t += Duration::from_secs(7);
    bot.tick(&w, &r, None, t);
    assert!(bot.events.iter().any(|e| e.ends_with("return scroll: marking this spot as the recall point")), "{:?}", bot.events);
}

#[test]
fn recall_death_return_goes_to_the_recall_point_after_a_death() {
    // town.deathReturn "recall" (the player's own characters' setting): never the death point.
    temp_data();
    let r = refs();
    let mut w = world(spot(), 61);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    w.me.dead = true;
    w.me.hp = 0;
    let mut p = leveler();
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let mut bot = Bot::new(p, spot());
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    w.combat.resets += 1;
    w.me.dead = false;
    w.me.hp = 1000;
    w.me.pos = hotan(1138.0, 153.0);
    let mut t = t0 + Duration::from_secs(7);
    let sent = run(&mut bot, &mut w, &r, &mut t, |b, _| matches!(b.mode, Mode::Reversing { .. }));
    assert!(sent.contains(&cmd::use_reverse(22, REVERSE_TF, 2)), "{sent:?} {:?}", bot.events);
}


// ───────────────────────────── arriving means fighting ─────────────────────────────

const MOB2: u32 = 900_002;
const CARRIER: u32 = 900_100;

/// A walk to the hunting spot under way from 1500 away (the recall point is this spot's: no mark).
fn walking(at_level: u32) -> (Bot, World, RefView, Instant) {
    temp_data();
    let r = refs();
    let mut w = world(Pos { x: 1700.0, ..spot() }, at_level);
    let mut p = leveler();
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let mut bot = Bot::new(p, spot());
    let mut t = Instant::now();
    for _ in 0..3 {
        t += Duration::from_millis(300);
        bot.tick(&w, &r, None, t);
    }
    assert!(bot.walk.is_some(), "{:?}", bot.events);
    w.ents.clear();
    (bot, w, r, t)
}

#[test]
fn attacked_near_the_spot_ends_the_walk_and_fights() {
    let (mut bot, mut w, r, mut t) = walking(60);
    // 400 from the center (radius 300, 1.5 radii 450), a monster hits: the walk ends, the fight starts.
    w.me.pos = Pos { x: 600.0, ..spot() };
    w.ents.insert(MOB, mob(w.me.pos));
    t += Duration::from_millis(300);
    w.combat.attackers.insert(MOB, t);
    bot.tick(&w, &r, None, t);
    assert!(bot.walk.is_none(), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.ends_with("attacked near the hunting spot; fighting")), "{:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.ends_with("arrived at the hunting spot")), "{:?}", bot.events);
    let mut sent = vec![];
    for _ in 0..5 {
        t += Duration::from_millis(300);
        w.combat.attackers.insert(MOB, t);
        sent.extend(bot.tick(&w, &r, None, t));
    }
    assert!(sent.contains(&cmd::select(MOB)) && sent.contains(&cmd::attack(MOB)), "{sent:?} {:?}", bot.events);
    assert_eq!(bot.target, Some(MOB));
    // Inside the radius, unattacked: the walk ends there too ("arrived").
    let (mut bot, mut w, r, mut t) = walking(60);
    w.me.pos = Pos { x: 450.0, ..spot() };
    t += Duration::from_millis(300);
    bot.tick(&w, &r, None, t);
    assert!(bot.walk.is_none() && bot.events.iter().any(|e| e.ends_with("arrived at the hunting spot")), "{:?}", bot.events);
}

#[test]
fn attacked_far_from_the_spot_keeps_walking() {
    let (mut bot, mut w, r, mut t) = walking(60);
    // 1000 from the center (beyond 1.5 radii): the walk goes on, hit or not.
    w.me.pos = Pos { x: 1200.0, ..spot() };
    w.ents.insert(MOB, mob(w.me.pos));
    let mut sent = vec![];
    for _ in 0..10 {
        t += Duration::from_millis(300);
        w.combat.attackers.insert(MOB, t);
        sent.extend(bot.tick(&w, &r, None, t));
    }
    assert!(bot.walk.is_some(), "{:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.contains("attacked near the hunting spot")), "{:?}", bot.events);
    assert!(!sent.contains(&cmd::attack(MOB)), "{sent:?}");
}

#[test]
fn a_carried_member_does_not_charge_in() {
    let (mut bot, mut w, r, mut t) = walking(80);
    bot.group = Some(nix_native::groups::View { leader: "Car".into(), members: vec!["Car".into(), "Bee".into()], lead: false, min: 80, max: 88, leader_spot: None, carry: true, away: vec![] });
    // The carrier fights at the center among the spawns; one monster hits the member on its way in.
    let mut car = mob(spot());
    car.kind = nix_native::world::Kind::Player;
    car.name = Some("Car".into());
    car.pos = spot();
    car.attack_flags = 0;
    w.ents.insert(CARRIER, car);
    w.ents.insert(MOB2, mob(Pos { x: 170.0, ..spot() }));
    w.me.pos = Pos { x: 600.0, ..spot() };
    w.ents.insert(MOB, mob(w.me.pos));
    t += Duration::from_millis(300);
    w.combat.attackers.insert(MOB, t);
    bot.tick(&w, &r, None, t);
    assert!(bot.walk.is_none(), "{:?}", bot.events);
    let mut sent = vec![];
    for _ in 0..4 {
        t += Duration::from_millis(300);
        w.combat.attackers.insert(MOB, t);
        sent.extend(bot.tick(&w, &r, None, t));
    }
    assert!(bot.events.iter().any(|e| e.ends_with("carry: attacked; fighting back")), "{:?}", bot.events);
    // The attacker dies: the member stands off from the carrier and never takes on the spawns.
    w.ents.get_mut(&MOB).unwrap().dead = true;
    for _ in 0..30 {
        t += Duration::from_millis(300);
        let out = bot.tick(&w, &r, None, t);
        for (op, p) in &out {
            if *op == 0x0009 {
                w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: w.me.pos.y, z: i16::from_le_bytes([p[12], p[13]]) as f32 };
            }
        }
        sent.extend(out);
    }
    assert!(!sent.contains(&cmd::select(MOB2)) && !sent.contains(&cmd::attack(MOB2)), "{sent:?} {:?}", bot.events);
    assert_ne!(bot.target, Some(MOB2));
    let d = w.me.pos.dist(&spot()).unwrap();
    assert!(d >= nix_native::groups::STANDOFF_MIN - 50.0, "stood off from the carrier: {d} {:?}", bot.events);
}

// ───────────────────────────── the way back after a death ─────────────────────────────

/// Dies at `at`, revives to Hotan, and runs the round to the way back (a reverse, or the walk).
fn die_and_come_back(bot: &mut Bot, w: &mut World, r: &RefView, t: &mut Instant, at: Pos) -> Vec<Frame> {
    w.me.pos = at;
    w.me.dead = true;
    w.me.hp = 0;
    *t += Duration::from_millis(300);
    bot.tick(w, r, None, *t);
    *t += Duration::from_secs(6);
    assert_eq!(bot.tick(w, r, None, *t), vec![cmd::revive(1)], "{:?}", bot.events);
    w.combat.resets += 1;
    w.me.dead = false;
    w.me.hp = 1000;
    w.me.pos = hotan(1138.0, 153.0);
    let n = bot.events.len();
    let sent = run(bot, w, r, t, move |b, _| matches!(b.mode, Mode::Reversing { .. }) || b.events[n..].iter().any(|e| e.contains("walking to the hunting spot")));
    assert!(matches!(bot.mode, Mode::Reversing { .. }) || bot.walk.is_some(), "{:?} {:?}", bot.mode, bot.events);
    sent
}

/// The reverse scroll lands at `at`; the character stays there alive for `secs`.
fn land_and_stay(bot: &mut Bot, w: &mut World, r: &RefView, t: &mut Instant, at: Pos, secs: u64) {
    w.combat.resets += 1;
    w.me.pos = at;
    *t += Duration::from_millis(300);
    bot.tick(w, r, None, *t);
    assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
    let end = *t + Duration::from_secs(secs);
    while *t < end {
        *t += Duration::from_secs(2);
        bot.tick(w, r, None, *t);
    }
}

fn death_setup() -> (Bot, World, RefView, Instant) {
    temp_data();
    let r = refs();
    let mut w = world(spot(), 85);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    let mut p = leveler();
    p.town.death_return = "death".into();
    p.recall = Some(Pos { x: 230.0, ..spot() });
    let bot = Bot::new(p, spot());
    (bot, w, r, Instant::now())
}

fn reversed(sent: &[Frame], choice: u8) -> bool {
    sent.contains(&cmd::use_reverse(22, REVERSE_TF, choice))
}

#[test]
fn two_deaths_at_the_same_point_reverse_to_the_recall_point() {
    let (mut bot, mut w, r, mut t) = death_setup();
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() });
    assert!(reversed(&sent, 3), "{sent:?} {:?}", bot.events);
    // Two minutes alive at the spot, then dead again at the same point: the recall point.
    land_and_stay(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() }, 120);
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { x: 270.0, ..spot() });
    assert!(reversed(&sent, 2) && !reversed(&sent, 3), "{sent:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.ends_with("regular way back: not to the death point (death streak 2)")), "{:?}", bot.events);
}

#[test]
fn a_death_soon_after_a_reverse_reverses_to_the_recall_point_next() {
    let (mut bot, mut w, r, mut t) = death_setup();
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() });
    assert!(reversed(&sent, 3), "{sent:?} {:?}", bot.events);
    // Dead 30 s after the landing, 1000 off the first death point: no death point reverse.
    land_and_stay(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() }, 30);
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { x: 1260.0, ..spot() });
    assert!(reversed(&sent, 2) && !reversed(&sent, 3), "{sent:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("regular way back: not to the death point")), "{:?}", bot.events);
}

#[test]
fn ten_minutes_alive_at_the_spot_clears_the_death_streak() {
    let (mut bot, mut w, r, mut t) = death_setup();
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() });
    assert!(reversed(&sent, 3), "{sent:?}");
    land_and_stay(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() }, 610);
    assert!(bot.events.iter().any(|e| e.ends_with("10 minutes alive at the spot; the death streak is cleared")), "{:?}", bot.events);
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { x: 260.0, ..spot() });
    assert!(reversed(&sent, 3), "{sent:?} {:?}", bot.events);
}

#[test]
fn a_death_in_a_blocked_area_never_reverses_to_the_death_point() {
    temp_data();
    let r = refs();
    // A hunt 170 off a blocked Niya Remains spot; it dies in the blocked spot.
    let center = Pos { region: 0x677f, x: 900.0, y: 0.0, z: 456.0 };
    let mut w = world(center, 85);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    let mut p = leveler();
    p.town.death_return = "death".into();
    p.center = Some(center);
    p.recall = Some(center);
    let mut bot = Bot::new(p, center);
    let mut t = Instant::now();
    let sent = die_and_come_back(&mut bot, &mut w, &r, &mut t, Pos { region: 0x677f, x: 730.0, y: 0.0, z: 456.0 });
    assert!(reversed(&sent, 2) && !reversed(&sent, 3), "{sent:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.ends_with("regular way back: not to the death point (it is in a blocked area)")), "{:?}", bot.events);
}

#[test]
fn no_recall_point_and_no_death_walks() {
    temp_data();
    let r = refs();
    let mut w = world(hotan(1138.0, 153.0), 85);
    w.bag.insert(22, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    let mut bot = Bot::new(leveler(), spot());
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, |b, _| b.walk.is_some() || matches!(b.mode, Mode::Reversing { .. }));
    assert!(!sent.iter().any(|f| f.0 == 0x75BD && f.1.len() == 4), "no reverse scroll: {sent:?}");
    assert!(bot.walk.is_some() && bot.mode == Mode::Hunting, "{:?} {:?}", bot.mode, bot.events);
    assert!(bot.events.iter().any(|e| e.contains("no recall point at this hunting spot yet")), "{:?}", bot.events);
}

#[test]
fn a_third_death_at_a_spot_within_fifteen_minutes_skips_it() {
    temp_data();
    let r = refs();
    // A real level 85 spot by Hotan, picked as leveling picks it.
    let home = hotan(1138.0, 153.0);
    let data = &nix_native::leveling::data().spots;
    let pick = nix_native::leveling::Spots::default().spot(data, 85, &home, &home, &home).unwrap();
    let at = pick.spot.pos;
    let mut w = world(at, 85);
    let mut p = leveler();
    p.leveling.spots = true;
    p.center = Some(at);
    p.recall = Some(at);
    let mut bot = Bot::new(p, at);
    bot.spots.current = Some(pick.clone());
    let mut t = Instant::now();
    // Three deaths at the spot, 50 s apart (alive in between, no revive yet).
    for n in 1..=3 {
        w.me.dead = true;
        w.me.hp = 0;
        t += Duration::from_millis(300);
        bot.tick(&w, &r, None, t);
        w.me.dead = false;
        w.me.hp = 1000;
        for _ in 0..3 {
            t += Duration::from_millis(300);
            bot.tick(&w, &r, None, t);
        }
        let skipped = bot.events.iter().any(|e| e.contains("died 3 times at the level"));
        assert_eq!(skipped, n == 3, "death {n}: {:?}", bot.events);
        t += Duration::from_secs(50);
    }
    assert!(bot.spots.skipped.contains(&pick.key), "{:?}", bot.events);
    assert!(bot.spots.current.as_ref().is_none_or(|c| c.key != pick.key), "{:?}", bot.spots.current);
    // Within the minimum stay all the same, and the move says why.
    assert!(bot.events.iter().any(|e| e.contains("leveling: hunting moves to a level ") && e.contains("; died 3 times)")), "{:?}", bot.events);
}
