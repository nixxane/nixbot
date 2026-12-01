//! The town trip: triggers, a full vendor visit in Hotan, the sale/deposit rules.

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd,
    profile::Profile,
    refs::{self, ItemFields, ItemRef, ObjRef, RefView},
    town::{self, ItemRules, Supply, TownSettings},
    town_rules,
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const ME: u32 = 100_003;
const VENDOR: u32 = 600_001;
const HP: u32 = 8; // X-Large HP potion
const RETURN: u32 = 61;
const REVERSE: u32 = 3795;
const SUN_BLADE: u32 = 4000;
const PLAIN_BLADE: u32 = 4001;

fn hotan(x: f32, z: f32) -> Pos {
    Pos { region: 23687, x, y: 243.0, z }
}

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0, 1, 0, 0], fields: ItemFields { rarity: Some(0), can_sell: Some(1), max_stack: 1000, ..Default::default() } }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(HP, item(0x08EC, "HP potion (X-Large)", "ITEM_ETC_HP_POTION_05"));
    r.local.items.insert(RETURN, item(0x09EC, "Return Scroll", "ITEM_ETC_SCROLL_RETURN_01"));
    // Reverse return scroll: (tf & 0x7c) == 0x6c, group 3, sub 3 -> 0x19EC.
    r.local.items.insert(REVERSE, item(0x19EC, "Reverse Return Scroll", "ITEM_ETC_SCROLL_REVERSE_RETURN"));
    r.local.items.insert(SUN_BLADE, item(0x2C | (1 << 7), "Blade", "ITEM_CH_BLADE_10_C_RARE"));
    r.local.items.insert(PLAIN_BLADE, item(0x2C | (1 << 7), "Blade", "ITEM_CH_BLADE_10"));
    r.local.objs.insert(2074, ObjRef { kind: "npc".into(), tid_word: 0, name: "Potion merchant".into(), level: 1 });
    r
}

fn settings() -> TownSettings {
    TownSettings {
        enabled: true,
        revive: true,
        return_by: "reverse".into(),
        death_return: "recall".into(),
        store_sox: true,
        sell_star: true,
        pet_full: true,
        pet_free: 1,
        supplies: vec![Supply { kind: "hp", ref_id: HP, low: 20, target: 300 }],
        ..Default::default()
    }
}

fn world(at: Pos) -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 1000;
    w.me.max_mp = 1000;
    w.me.gold = 1_000_000;
    w.me.pos = at;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w
}

fn profile(center: Pos) -> Profile {
    let mut p = Profile::default();
    p.center = Some(center);
    p.town = settings();
    p
}

#[test]
fn detects_hotan() {
    assert_eq!(town::detect_town(&hotan(1138.0, 153.0)).map(|t| t.name.as_str()), Some("Hotan"));
    assert!(town::detect_town(&Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 }).is_none());
}

#[test]
fn low_potions_away_from_town_read_a_return_scroll() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    let t0 = Instant::now();
    // The trip starts, the character halts (a move to where it stands), then the scroll.
    assert_eq!(bot.tick(&w, &r, None, t0), vec![]);
    assert!(matches!(bot.mode, Mode::Recalling { .. }), "{:?}", bot.events);
    let halt = bot.tick(&w, &r, None, t0 + Duration::from_millis(200));
    assert!(matches!(halt.as_slice(), [(0x0009, _)]), "{halt:?}");
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(400)), vec![cmd::use_item(21, 0x09EC)]);
}

/// A refused scroll is tried again (after a halt), three times at most; then
/// low potions stop the hunt and say why.
#[test]
fn a_refused_scroll_is_retried_then_the_trip_gives_up() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    // The world stamps replies with the real clock: the test's clock stays behind it.
    let mut t = Instant::now() - Duration::from_secs(5);
    let mut tick = |bot: &mut Bot, w: &World, ms: u64| {
        t += Duration::from_millis(ms);
        bot.tick(w, &r, None, t)
    };
    tick(&mut bot, &w, 0);
    tick(&mut bot, &w, 200); // halt
    assert_eq!(tick(&mut bot, &w, 200), vec![cmd::use_item(21, 0x09EC)], "try 1: {:?}", bot.events);
    for attempt in 2..=3 {
        // The server refuses it (0xB5BD [2][code]); the next try goes at once.
        w.apply(0xB5BD, &[2, 0x0F], &r);
        assert_eq!(tick(&mut bot, &w, 200), vec![cmd::use_item(21, 0x09EC)], "try {attempt}: {:?}", bot.events);
    }
    w.apply(0xB5BD, &[2, 0x0F], &r);
    tick(&mut bot, &w, 200);
    assert!(bot.events.iter().any(|e| e.contains("0x0f")), "{:?}", bot.events);
    assert!(matches!(&bot.mode, Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
    // A scroll that leaves the bag is on the way.
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    bot.tick(&w, &r, None, t0 + Duration::from_millis(200));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(400));
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 2, ..Default::default() });
    bot.tick(&w, &r, None, t0 + Duration::from_millis(600));
    assert!(matches!(bot.mode, Mode::Recalling { .. }), "{:?}", bot.events);
}

/// A death while the scroll works cancels the trip; once alive (a
/// resurrection from the party) the trigger starts a new one with fresh clocks, rather than the
/// old one running out its 30 s and parking.
#[test]
fn a_death_mid_scroll_cancels_the_trip_and_a_new_one_starts_once_alive() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    let mut t = Instant::now() - Duration::from_secs(60);
    let mut tick = |bot: &mut Bot, w: &World, ms: u64| {
        t += Duration::from_millis(ms);
        bot.tick(w, &r, None, t)
    };
    tick(&mut bot, &w, 0);
    tick(&mut bot, &w, 200); // halt
    assert_eq!(tick(&mut bot, &w, 200), vec![cmd::use_item(21, 0x09EC)], "{:?}", bot.events);
    // Killed before the scroll lands, dead for 20 s (no town revive: the profile waits).
    w.me.dead = true;
    w.me.hp = 0;
    tick(&mut bot, &w, 200);
    assert!(matches!(bot.mode, Mode::Hunting), "{:?}", bot.mode);
    assert!(bot.events.iter().any(|e| e.ends_with("dead: the return scroll trip is cancelled; revive in town for the potions")), "{:?}", bot.events);
    // Resurrected 40 s after the trip began: a new trip, with a fresh clock.
    w.me.dead = false;
    w.me.hp = 1000;
    let mut sent = vec![];
    for _ in 0..3 {
        sent.extend(tick(&mut bot, &w, 8_000));
    }
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
    assert!(sent.contains(&cmd::use_item(21, 0x09EC)), "{sent:?} {:?}", bot.events);
}

/// The whole vendor visit, the server's answers simulated: walk, select, open, buy, close, leave,
/// then the reverse scroll back to the spot.
#[test]
fn vendor_visit_in_hotan_then_reverse_to_the_spot() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(hotan(1138.0, 153.0));
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    w.bag.insert(22, Slot { ref_id: REVERSE, qty: 3, ..Default::default() });
    w.ents.insert(
        VENDOR,
        Entity { ref_id: 2074, kind: Kind::Npc, pos: hotan(832.16, 1093.64), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None },
    );
    let mut bot = Bot::new(profile(spot), spot);
    let mut t = Instant::now();
    let mut log = vec![];
    for _ in 0..400 {
        t += Duration::from_millis(300);
        for (op, p) in bot.tick(&w, &r, None, t) {
            log.push(format!("{op:#06x}"));
            match op {
                // The server moves the character (straight; no collision in this test).
                0x0009 => w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: 243.0, z: i16::from_le_bytes([p[12], p[13]]) as f32 },
                // Select: the NPC grant with capability 1 (shop).
                0x745A => {
                    let mut g = vec![1];
                    g.extend_from_slice(&VENDOR.to_le_bytes());
                    g.push(0);
                    g.extend_from_slice(&1u32.to_le_bytes());
                    g.push(0);
                    let _ = w.apply(0xB45A, &g, &r);
                }
                // Open: the catalogue (frame 11).
                0x7338 => {
                    let cat = format!(
                        r#"{{"version":1,"npc":{VENDOR},"name":"Potions","tabs":[],"offers":[{{"tab":0,"slot":3,"refObjId":{HP},"name":"HP potion (X-Large)","price":"100","currency":1,"maxStack":1000,"purchaseLimit":1000,"contents":[],"previews":[{{"slot":0,"refObjId":{HP},"typeFlags":{},"name":"x","body":[]}}]}}]}}"#,
                        0x08EC
                    );
                    let _ = w.apply(11, cat.as_bytes(), &r);
                }
                // Buy: the new bag rows (frame 12), then the B06D answer.
                0x706D if p[0] == 8 => {
                    let q = u16::from_le_bytes([p[3], p[4]]) as u32;
                    let have = w.bag[&20].qty;
                    let body: Vec<u8> = HP.to_le_bytes().iter().copied().chain(((have + q) as u16).to_le_bytes()).collect();
                    let rows = format!(r#"{{"version":1,"items":[{{"slot":20,"refObjId":{HP},"typeFlags":2284,"name":"x","body":{body:?}}}]}}"#);
                    let _ = w.apply(12, rows.as_bytes(), &r);
                }
                0x74B3 => {
                    w.apply(0xB4B3, &[1], &r);
                }
                0x75BD => {}
                _ => {}
            }
        }
        if matches!(bot.mode, Mode::Reversing { .. }) {
            break;
        }
    }
    assert_eq!(w.bag[&20].qty, 300, "bought up to the target: {:?}", bot.events);
    assert!(log.contains(&"0x7338".to_string()) && log.contains(&"0x74b3".to_string()), "{log:?}");
    assert!(matches!(bot.mode, Mode::Reversing { .. }), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("reverse return scroll")), "{:?}", bot.events);
}

#[test]
fn rules_store_sealed_gear_and_sell_only_plain_loot() {
    let r = refs();
    let s = settings();
    let acts = Default::default();
    let rules = ItemRules { settings: &s, by_item: &acts };
    let sun = r.item(SUN_BLADE).unwrap();
    let plain = r.item(PLAIN_BLADE).unwrap();
    let potion = r.item(HP).unwrap();
    assert!(town_rules::to_storage(&rules, SUN_BLADE, sun, true), "a Sun-sealed blade goes to storage");
    assert!(!rules.sellable(SUN_BLADE, sun), "and is never sold");
    assert!(rules.sellable(PLAIN_BLADE, plain), "plain pet loot sells");
    assert!(rules.sellable_bag(PLAIN_BLADE, plain), "plain gear qualifies for bag selling (the round still asks for sellBag)");
    assert!(!rules.sellable_bag(SUN_BLADE, sun), "sealed gear never does");
    assert!(!rules.sellable_bag(HP, potion) && !rules.sellable(HP, potion), "potions stay");
}

#[test]
fn town_now_starts_a_trip_at_once() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    // In Hotan: the round starts on the first tick, potions full.
    let mut w = world(hotan(1138.0, 153.0));
    w.bag.insert(20, Slot { ref_id: HP, qty: 300, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    bot.town_now = true;
    bot.tick(&w, &r, None, Instant::now());
    assert!(matches!(bot.mode, Mode::Town), "{:?}", bot.events);
    // In the field: the return scroll first.
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 300, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    bot.town_now = true;
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    bot.tick(&w, &r, None, t0 + Duration::from_millis(200)); // halt
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(400)), vec![cmd::use_item(21, 0x09EC)]);
}

#[test]
fn starting_in_town_does_the_round_first() {
    let r = refs();
    let w = world(hotan(1138.0, 153.0));
    let spot = Pos { region: 0x5c70, x: 200.0, y: 0.0, z: 901.0 };
    let mut bot = Bot::new(profile(spot), w.me.pos);
    bot.tick(&w, &r, None, Instant::now());
    assert_eq!(bot.mode, Mode::Town, "{:?}", bot.events);
    // Outside a town: no round first.
    let w = world(spot);
    let mut bot = Bot::new(profile(spot), w.me.pos);
    bot.tick(&w, &r, None, Instant::now());
    assert_ne!(bot.mode, Mode::Town);
}

#[test]
fn starting_outside_the_town_walls_walks_in_before_the_round() {
    // No route data in a test: the legs walk.
    // SAFETY: the only reader of this variable in the test binary.
    unsafe { std::env::set_var("NIX_NAVDATA", "0") };
    let r = refs();
    // The moat north-east of Jangan, 4000 from its arrival point.
    let outside = Pos { region: 0x63A9, x: 1830.0, y: 0.0, z: 450.0 };
    let w = world(outside);
    let mut bot = Bot::new(profile(outside), outside);
    bot.tick(&w, &r, None, Instant::now());
    assert!(bot.events.iter().any(|e| e.contains("walking into Jangan first")), "{:?}", bot.events);
    assert!(bot.walk.is_some() && bot.mode == Mode::Hunting, "{:?}", bot.mode);
}

/// The server stops every move short of the merchant, but the pose it reports jitters by 4 units:
/// no gain on the stand is no progress, so the merchant is left undone, long before the 2-minute cap.
#[test]
fn a_jittering_town_walk_without_gain_moves_on_in_a_minute() {
    let r = refs();
    let mut w = world(hotan(1138.0, 153.0));
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 10, ..Default::default() });
    w.ents.insert(
        VENDOR,
        Entity { ref_id: 2074, kind: Kind::Npc, pos: hotan(832.16, 1093.64), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None },
    );
    let s = settings();
    let acts = Default::default();
    let mut round = nix_native::town_round::Round::default();
    let t0 = Instant::now();
    let mut log = vec![];
    let mut undone = None;
    for i in 0..600u32 {
        let t = t0 + Duration::from_millis(300) * i;
        w.me.pos = hotan(1138.0 + if i % 4 < 2 { 0.0 } else { 4.0 }, 153.0);
        let c = town::Ctx { w: &w, refs: &r, nav: None, s: &s, rules: ItemRules { settings: &s, by_item: &acts }, now: t };
        let _ = round.tick(&c, &mut log);
        if round.left_undone().contains(&"vendor") {
            undone = Some(t.duration_since(t0).as_secs_f32());
            break;
        }
    }
    let seconds = undone.unwrap_or_else(|| panic!("never left undone: {log:?}"));
    assert!((45.0..=95.0).contains(&seconds), "{seconds}s");
}

/// Parked for want of potions with no return scroll, then killed: the town revive is the way to town it lacked: sent, no resurrection scroll.
#[test]
fn dead_while_parked_without_potions_revives_in_town() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    let mut bot = Bot::new(profile(spot), spot);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert!(matches!(&bot.mode, Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
    w.me.hp = 0;
    w.me.dead = true;
    let mut sent = vec![];
    for s in 1..=8 {
        sent.extend(bot.tick(&w, &r, None, t0 + Duration::from_secs(s)));
    }
    assert!(sent.contains(&cmd::revive(1)), "{sent:?} {:?}", bot.events);
    assert!(matches!(bot.mode, Mode::Recalling { revived: true, .. }), "{:?}", bot.mode);
}

const HEALER: u32 = 100_011;

/// A party with a living member in view (party.rs helper_near) who offers a resurrection.
fn party_offer(w: &mut World, r: &RefView) {
    w.me.name = "TownTest".into();
    let row = |id: u32, name: &str, status: u8| {
        let mut p = vec![0x37];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&(name.len() as u16).to_le_bytes());
        p.extend_from_slice(name.as_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&[60, status]);
        p.extend_from_slice(&23664u16.to_le_bytes());
        p.extend_from_slice(&[0; 10]);
        p
    };
    let mut info = vec![3];
    info.extend_from_slice(&HEALER.to_le_bytes());
    info.extend_from_slice(&[3, 2]);
    info.extend(row(HEALER, "hollowfern", 0xAA));
    info.extend(row(ME, "TownTest", 0xA0));
    w.apply(0x35D6, &info, r);
    w.ents.insert(
        HEALER,
        Entity { ref_id: 1907, kind: Kind::Player, pos: w.me.pos, name: Some("hollowfern".into()), hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None },
    );
    let mut res = vec![4];
    res.extend_from_slice(&HEALER.to_le_bytes());
    w.apply(0x3393, &res, r);
    assert!(nix_native::party::Party::helper_near(w));
}

fn party_profile(center: Pos) -> Profile {
    let mut p = profile(center);
    p.party.accept_res = true;
    p.party.revive_wait_s = 20;
    p
}

/// Parked without potions and killed next to the party: with a member's resurrection it would still be
/// parked and die again. The town revive goes at 5 s, not after the party's 20 s, and the offer is declined.
#[test]
fn dead_while_parked_without_potions_declines_the_party_resurrection() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    let mut bot = Bot::new(party_profile(spot), spot);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert!(matches!(&bot.mode, Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
    party_offer(&mut w, &r);
    w.me.hp = 0;
    w.me.dead = true;
    let mut sent = vec![];
    for s in 1..=8 {
        sent.extend(bot.tick(&w, &r, None, t0 + Duration::from_secs(s)));
    }
    assert!(!sent.contains(&nix_native::party::consent()), "{sent:?} {:?}", bot.events);
    assert!(sent.contains(&cmd::revive(1)), "{sent:?} {:?}", bot.events);
    assert!(matches!(bot.mode, Mode::Recalling { revived: true, .. }), "{:?}", bot.mode);
}

/// Killed while the return scroll for potions was cast: raised by the party it would cast again and
/// often die again. The town revive is where the scroll was going: no party resurrection, no 20 s wait, then the round.
#[test]
fn dead_on_a_potions_trip_revives_in_town_for_the_round() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    party_offer(&mut w, &r);
    let mut bot = Bot::new(party_profile(spot), spot);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    bot.tick(&w, &r, None, t0 + Duration::from_millis(200)); // halt
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(400)), vec![cmd::use_item(21, 0x09EC)], "{:?}", bot.events);
    w.me.hp = 0;
    w.me.dead = true;
    let mut sent = vec![];
    for s in 1..=8 {
        sent.extend(bot.tick(&w, &r, None, t0 + Duration::from_secs(s)));
    }
    assert!(bot.events.iter().any(|e| e.ends_with("revive in town for the potions")), "{:?}", bot.events);
    assert!(!sent.contains(&nix_native::party::consent()), "{sent:?} {:?}", bot.events);
    assert!(sent.contains(&cmd::revive(1)), "{sent:?} {:?}", bot.events);
    // Up in Hotan (a reset): the round restocks.
    w.me.dead = false;
    w.me.hp = 1000;
    w.me.pos = hotan(1138.0, 153.0);
    w.combat.resets += 1;
    bot.tick(&w, &r, None, t0 + Duration::from_secs(10));
    assert_eq!(bot.mode, Mode::Town, "{:?}", bot.events);
}

/// A death on another trip (a gold deposit, a full bag) still waits for the party's resurrection.
#[test]
fn dead_on_another_trip_still_waits_for_the_party() {
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = world(spot);
    w.bag.insert(20, Slot { ref_id: HP, qty: 500, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    party_offer(&mut w, &r);
    let mut bot = Bot::new(party_profile(spot), spot);
    bot.town_now = true;
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert!(matches!(bot.mode, Mode::Recalling { revived: false, .. }), "{:?} {:?}", bot.mode, bot.events);
    w.me.hp = 0;
    w.me.dead = true;
    let mut sent = vec![];
    for s in 1..=8 {
        sent.extend(bot.tick(&w, &r, None, t0 + Duration::from_secs(s)));
    }
    assert!(bot.events.iter().any(|e| e.ends_with("dead: the return scroll trip is cancelled")), "{:?}", bot.events);
    assert!(sent.contains(&nix_native::party::consent()), "{sent:?} {:?}", bot.events);
    assert!(!sent.contains(&cmd::revive(1)), "waits the party's 20 s: {sent:?}");
}

/// Hotan's potion merchant sells no return scroll; the grocer (accessory merchant,
/// refshopgoods STORE_KT_ACCESSORY_TAB2) does. The round buys them there, up to ten.
#[test]
fn return_scrolls_come_from_the_hotan_grocer() {
    const GROCER: u32 = 600_002;
    let r = refs();
    let spot = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let grocer_at = Pos { region: 23431, x: 859.33, y: 243.81, z: 1874.06 };
    let mut w = world(Pos { region: 23431, x: 850.0, y: 243.0, z: 1860.0 });
    w.bag.insert(20, Slot { ref_id: HP, qty: 300, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 1, ..Default::default() });
    w.bag.insert(22, Slot { ref_id: REVERSE, qty: 3, ..Default::default() });
    w.ents.insert(GROCER, Entity { ref_id: 2075, kind: Kind::Npc, pos: grocer_at, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    let mut r = r;
    r.local.objs.insert(2075, ObjRef { kind: "npc".into(), tid_word: 0, name: "Grocer".into(), level: 1 });
    let mut bot = Bot::new(profile(spot), spot);
    bot.town_now = true;
    let mut t = Instant::now();
    let mut bought = vec![];
    for _ in 0..400 {
        t += Duration::from_millis(300);
        for (op, p) in bot.tick(&w, &r, None, t) {
            match op {
                0x0009 => w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: 243.0, z: i16::from_le_bytes([p[12], p[13]]) as f32 },
                0x745A => {
                    let mut g = vec![1];
                    g.extend_from_slice(&GROCER.to_le_bytes());
                    g.push(0);
                    g.extend_from_slice(&1u32.to_le_bytes());
                    g.push(0);
                    let _ = w.apply(0xB45A, &g, &r);
                }
                0x7338 => {
                    let cat = format!(
                        r#"{{"version":1,"npc":{GROCER},"name":"Grocer","tabs":[],"offers":[{{"tab":1,"slot":0,"refObjId":{RETURN},"name":"Return Scroll","price":"5000","currency":1,"maxStack":50,"purchaseLimit":50,"contents":[],"previews":[{{"slot":0,"refObjId":{RETURN},"typeFlags":{},"name":"x","body":[]}}]}}]}}"#,
                        0x09EC
                    );
                    let _ = w.apply(11, cat.as_bytes(), &r);
                }
                0x706D if p[0] == 8 => {
                    let q = u16::from_le_bytes([p[3], p[4]]) as u32;
                    bought.push((p[1], p[2], q));
                    let have = w.bag[&21].qty;
                    let body: Vec<u8> = RETURN.to_le_bytes().iter().copied().chain(((have + q) as u16).to_le_bytes()).collect();
                    let rows = format!(r#"{{"version":1,"items":[{{"slot":21,"refObjId":{RETURN},"typeFlags":{},"name":"x","body":{body:?}}}]}}"#, 0x09EC);
                    let _ = w.apply(12, rows.as_bytes(), &r);
                }
                0x74B3 => {
                    w.apply(0xB4B3, &[1], &r);
                }
                _ => {}
            }
        }
        if w.bag[&21].qty >= 10 {
            break;
        }
    }
    assert_eq!(w.bag[&21].qty, 10, "bought: {bought:?} {:?}", bot.events);
    assert_eq!(bought, vec![(1, 0, 9)], "{:?}", bot.events);
}
