//! The resurrection scroll on death (bot.rs death branch): a
//! scroll in the bag is used when the town revive is due (after the party's wait), and the bot
//! hunts on where it got up; a refusal, no revival in 10 s, the trap breaker's death streak or no
//! scroll at all is the town revive.

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd,
    mall::RESURRECT_REF,
    profile::Profile,
    refs::{self, ItemRef, RefView},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

/// ITEM_MALL_RESURRECTION_100P_SCROLL's type flags (TID 3/3/13/6).
const SCROLL_TF: u32 = 0x36EC;
const SLOT: u8 = 20;
const HEALER: u32 = 100_011;

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("resurrect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
}

fn setup(scrolls: u32) -> (World, RefView, Bot) {
    temp_data();
    let mut w = World::default();
    w.me.gid = 100_009;
    w.me.name = "ResTest".into();
    w.me.level = 40;
    w.me.hp = 956;
    w.me.max_hp = 1142;
    w.me.pos = Pos { region: 24981, x: 900.0, y: -105.0, z: 200.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    if scrolls > 0 {
        w.bag.insert(SLOT, Slot { ref_id: RESURRECT_REF, qty: scrolls, ..Default::default() });
    }
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(
        RESURRECT_REF,
        ItemRef { type_flags: SCROLL_TF, name: "100% resurrection scroll".into(), codename: "ITEM_MALL_RESURRECTION_100P_SCROLL".into(), params: [0, 100, 100, 0], fields: Default::default() },
    );
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    let bot = Bot::new(p, w.me.pos);
    (w, r, bot)
}

fn die(w: &mut World) {
    w.me.dead = true;
    w.me.hp = 0;
}

fn up(w: &mut World) {
    w.me.dead = false;
    w.me.hp = w.me.max_hp;
}

fn scroll() -> (u16, Vec<u8>) {
    cmd::use_item(SLOT, SCROLL_TF)
}

/// Ticks once a second from `from` to `to` (inclusive); every frame sent.
fn run(bot: &mut Bot, w: &World, r: &RefView, t0: Instant, from: u64, to: u64) -> Vec<(u16, Vec<u8>)> {
    (from..=to).flat_map(|s| bot.tick(w, r, None, t0 + Duration::from_secs(s))).collect()
}

#[test]
fn a_death_with_a_scroll_uses_it_and_hunts_on_where_it_died() {
    let (mut w, r, mut bot) = setup(3);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    die(&mut w);
    let sent = run(&mut bot, &w, &r, t0, 1, 7);
    assert!(sent.contains(&scroll()), "{sent:?} {:?}", bot.events);
    assert!(!sent.contains(&cmd::revive(1)), "no town revive: {sent:?}");
    assert!(bot.events.iter().any(|e| e.ends_with("dead: resurrection scroll (back up where it died)")), "{:?}", bot.events);
    // Waiting for it to land: no town revive meanwhile, and the scroll only once.
    let wait = run(&mut bot, &w, &r, t0, 8, 12);
    assert!(!wait.contains(&cmd::revive(1)) && !wait.contains(&scroll()), "{wait:?}");
    // Up again where it died (the server's 0xB5BD success and the revival frames).
    w.combat.item_reply = Some((t0 + Duration::from_secs(12), true, 0));
    up(&mut w);
    let after = run(&mut bot, &w, &r, t0, 13, 20);
    assert!(!after.contains(&cmd::revive(1)), "{after:?}");
    assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
    assert!(bot.walk.is_none(), "no way back");
    assert!(bot.events.iter().any(|e| e.contains("up again where it died")), "{:?}", bot.events);
}

#[test]
fn a_party_member_near_is_waited_for_first_then_the_scroll() {
    let (mut w, r, mut bot) = setup(1);
    bot.profile.party.accept_res = true;
    bot.profile.party.revive_wait_s = 20;
    // A living party member in view (party.rs helper_near).
    let rows = [row(HEALER, "hollowfern", 55, 0xAA), row(w.me.gid, "ResTest", 40, 0xA0)];
    let mut info = vec![3];
    info.extend_from_slice(&HEALER.to_le_bytes());
    info.push(3);
    info.push(rows.len() as u8);
    for m in &rows {
        info.extend_from_slice(m);
    }
    w.apply(0x35D6, &info, &r);
    w.ents.insert(HEALER, Entity { ref_id: 1907, kind: Kind::Player, pos: w.me.pos, name: Some("hollowfern".into()), hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    assert!(nix_native::party::Party::helper_near(&w));
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    die(&mut w);
    let early = run(&mut bot, &w, &r, t0, 1, 19);
    assert!(!early.contains(&scroll()) && !early.contains(&cmd::revive(1)), "waits the party's 20 s: {early:?}");
    let late = run(&mut bot, &w, &r, t0, 20, 23);
    assert!(late.contains(&scroll()), "{late:?} {:?}", bot.events);
    assert!(!late.contains(&cmd::revive(1)), "{late:?}");
}

#[test]
fn a_refused_scroll_is_the_town_revive() {
    let (mut w, r, mut bot) = setup(2);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    die(&mut w);
    assert!(run(&mut bot, &w, &r, t0, 1, 7).contains(&scroll()));
    w.combat.item_reply = Some((t0 + Duration::from_secs(8), false, 0x87));
    let f = run(&mut bot, &w, &r, t0, 8, 9);
    assert!(f.contains(&cmd::revive(1)), "{f:?} {:?}", bot.events);
    assert!(!f.contains(&scroll()), "not again this death");
    assert!(bot.events.iter().any(|e| e.contains("resurrection scroll was refused (0x87); revive at return point")), "{:?}", bot.events);
}

#[test]
fn a_scroll_that_does_nothing_in_ten_seconds_is_the_town_revive() {
    let (mut w, r, mut bot) = setup(2);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    die(&mut w);
    let first = run(&mut bot, &w, &r, t0, 1, 7);
    assert!(first.contains(&scroll()));
    let quiet = run(&mut bot, &w, &r, t0, 8, 15);
    assert!(!quiet.contains(&cmd::revive(1)), "{quiet:?}");
    let f = run(&mut bot, &w, &r, t0, 16, 19);
    assert!(f.contains(&cmd::revive(1)), "{f:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("did nothing in 10 s")), "{:?}", bot.events);
}

#[test]
fn every_death_uses_a_scroll_while_there_are_scrolls() {
    // As a player would: no limit on deaths in a row.
    let (mut w, r, mut bot) = setup(5);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    for (a, b) in [(1u64, 7u64), (31, 37), (61, 67)] {
        die(&mut w);
        assert!(run(&mut bot, &w, &r, t0, a, b).contains(&scroll()), "{:?}", bot.events);
        w.combat.item_reply = Some((t0 + Duration::from_secs(b + 1), true, 0));
        up(&mut w);
        run(&mut bot, &w, &r, t0, b + 1, b + 23);
    }
    assert!(!bot.events.iter().any(|e| e.contains("no resurrection scroll")), "{:?}", bot.events);
}

#[test]
fn no_scroll_is_the_town_revive() {
    let (mut w, r, mut bot) = setup(0);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    die(&mut w);
    let f = run(&mut bot, &w, &r, t0, 1, 7);
    assert!(f.contains(&cmd::revive(1)), "{f:?}");
    assert!(!f.iter().any(|(op, _)| *op == 0x75BD), "{f:?}");
}

/// A full member row: mask 0x37 (id, name, level, status, position), as tests/party.rs.
fn row(id: u32, name: &str, level: u8, status: u8) -> Vec<u8> {
    let mut p = vec![0x37];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&(name.len() as u16).to_le_bytes());
    p.extend_from_slice(name.as_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(level);
    p.push(status);
    p.extend_from_slice(&24981u16.to_le_bytes());
    for v in [900i16, -105, 200] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}
