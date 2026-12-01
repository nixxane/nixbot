//! SPEC 3 through the public API: the test switch's trip by return scroll, the revive, the landings
//! and the way back to the spot. (Trips for a chosen reason are tested in src/trips.rs: the kept
//! triggers are another piece's.)

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd,
    profile::Profile,
    refs::{self, ItemRef, RefView},
    wire::Pos,
    world::{Slot, World},
};

const RETURN: u32 = 61;
const TF_RETURN: u32 = 0x09EC;
const SLOT: u8 = 21;

type Frame = (u16, Vec<u8>);

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("new-trips-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same values.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        std::env::set_var("LOCALAPPDATA", &dir);
        std::env::set_var("NIX_NAVDATA", "0");
    }
}

fn spot() -> Pos {
    Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 }
}

fn hotan() -> Pos {
    Pos { region: 23687, x: 1138.0, y: 250.0, z: 153.0 }
}

fn setup(at: Pos) -> (World, RefView, Bot) {
    temp_data();
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(RETURN, ItemRef { type_flags: TF_RETURN, name: "Return scroll".into(), codename: "".into(), params: [5000, 1, 0, 0], fields: Default::default() });
    let mut w = World::default();
    w.me.gid = 100_030;
    w.me.name = "TripTest".into();
    w.me.level = 30;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.pos = at;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(SLOT, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    let mut p = Profile::default();
    p.center = Some(spot());
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.travel = false;
    let bot = Bot::new(p, spot());
    (w, r, bot)
}

fn run(bot: &mut Bot, w: &World, r: &RefView, t: &mut Instant, ms: u64, n: usize) -> Vec<Frame> {
    let mut out = vec![];
    for _ in 0..n {
        *t += Duration::from_millis(ms);
        out.extend(bot.tick(w, r, None, *t));
    }
    out
}

#[test]
fn the_test_switch_goes_to_town_by_scroll_and_lands() {
    let (mut w, r, mut bot) = setup(spot());
    bot.town_now = true;
    let t0 = Instant::now();
    assert!(bot.tick(&w, &r, None, t0).is_empty(), "nothing sent yet");
    assert!(matches!(bot.mode, Mode::Recalling { revived: false, .. }), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("--town-now test switch")), "{:?}", bot.events);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(200)), vec![cmd::move_to(1, w.me.pos)]);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(400)), vec![cmd::use_item(SLOT, TF_RETURN)]);
    // The cast: only waiting.
    w.combat.teleporting = true;
    let mut t = t0 + Duration::from_millis(400);
    assert!(run(&mut bot, &w, &r, &mut t, 500, 20).is_empty());
    // Landed in the wild: parked, and said so.
    w.combat.teleporting = false;
    w.combat.resets += 1;
    w.me.pos = Pos { x: 900.0, ..spot() };
    run(&mut bot, &w, &r, &mut t, 200, 1);
    assert!(matches!(bot.mode, Mode::Parked(_)), "{:?}", bot.events);
    assert!(bot.status(&w, &r).starts_with("parked ("));
}

#[test]
fn a_dead_character_revives_and_sends_again_when_nothing_comes_of_it() {
    let (mut w, r, mut bot) = setup(spot());
    w.me.dead = true;
    w.me.hp = 0;
    let t0 = Instant::now();
    assert!(bot.tick(&w, &r, None, t0).is_empty());
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    assert!(matches!(bot.mode, Mode::Recalling { revived: true, .. }));
    assert!(!bot.tick(&w, &r, None, t0 + Duration::from_secs(11)).contains(&cmd::revive(1)), "5 s later: none");
    let mut t = t0 + Duration::from_secs(11);
    let again = run(&mut bot, &w, &r, &mut t, 1000, 26);
    assert_eq!(again.iter().filter(|f| **f == cmd::revive(1)).count(), 1, "{:?}", bot.events);
}

#[test]
fn a_revive_landing_walks_back_or_does_the_round() {
    // Round off, landed far off: hunting and walking back.
    let (mut w, r, mut bot) = setup(spot());
    w.me.dead = true;
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    w.me.dead = false;
    w.me.hp = 1000;
    w.combat.resets += 1;
    w.me.pos = hotan();
    bot.tick(&w, &r, None, t0 + Duration::from_secs(8));
    assert_eq!(bot.mode, Mode::Hunting);
    assert!(bot.walk.is_some(), "{:?}", bot.events);
    // Round on, landed in Hotan: the round.
    let (mut w, r, mut bot) = setup(spot());
    bot.profile.town.enabled = true;
    w.me.dead = true;
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    w.me.dead = false;
    w.me.hp = 1000;
    w.combat.resets += 1;
    w.me.pos = hotan();
    bot.tick(&w, &r, None, t0 + Duration::from_secs(8));
    assert_eq!(bot.mode, Mode::Town, "{:?}", bot.events);
}

#[test]
fn raised_by_a_member_hunts_on_after_a_minute() {
    let (mut w, r, mut bot) = setup(spot());
    w.me.dead = true;
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    // Raised where it lies: no reset.
    w.me.dead = false;
    w.me.hp = 500;
    bot.tick(&w, &r, None, t0 + Duration::from_secs(30));
    assert!(matches!(bot.mode, Mode::Recalling { revived: true, .. }));
    bot.tick(&w, &r, None, t0 + Duration::from_secs(67));
    assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
}

#[test]
fn a_reverse_scroll_dead_on_arrival_follows_the_death_rules() {
    let (mut w, r, mut bot) = setup(spot());
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    bot.mode = Mode::Reversing { since: t0, resets: w.combat.resets };
    w.me.dead = true;
    w.me.hp = 0;
    bot.tick(&w, &r, None, t0 + Duration::from_secs(1));
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(7)), vec![cmd::revive(1)]);
}

#[test]
fn the_way_back_by_the_tick() {
    // 300 from the center with radius 300: a move toward it.
    let (mut w, r, mut bot) = setup(Pos { x: 500.0, ..spot() });
    w.bag.clear();
    let t0 = Instant::now();
    let f = bot.tick(&w, &r, None, t0);
    assert!(matches!(f.as_slice(), [(0x0009, _)]), "{f:?}");
    // 20 away: none.
    w.me.pos = Pos { x: 220.0, ..spot() };
    let mut bot2 = Bot::new(bot.profile.clone(), spot());
    assert!(bot2.tick(&w, &r, None, t0).is_empty());
    // Ten radii away: the whole walk, no straight move.
    w.me.pos = Pos { x: 3200.0, ..spot() };
    let mut bot3 = Bot::new(bot.profile.clone(), spot());
    let f = bot3.tick(&w, &r, None, t0);
    assert!(f.iter().all(|x| x.0 != 0x0009), "{f:?}");
    assert!(bot3.walk.is_some(), "{:?}", bot3.events);
}

#[test]
fn refused_steps_back_park_after_three_attack_locks_never() {
    for (why, park) in [("collision", true), ("attackLocked", false)] {
        let (mut w, r, mut bot) = setup(Pos { x: 500.0, ..spot() });
        w.bag.clear();
        let mut t = Instant::now();
        let start = t;
        let mut parked_at = None;
        for _ in 0..60 {
            t += Duration::from_millis(200);
            let f = bot.tick(&w, &r, None, t);
            if let Some((_, p)) = f.iter().rev().find(|f| f.0 == 0x0009) {
                w.combat.move_receipt = Some((u32::from_le_bytes([p[1], p[2], p[3], p[4]]), false, why.into()));
            }
            if parked_at.is_none() && matches!(bot.mode, Mode::Parked(_)) {
                parked_at = Some(t.duration_since(start));
            }
        }
        assert_eq!(parked_at.is_some(), park, "{why}: {:?}", bot.events);
        if park {
            assert!(parked_at.unwrap() <= Duration::from_secs(12));
            assert_eq!(bot.events.iter().filter(|e| e.contains("refused: collision")).count(), 3, "{:?}", bot.events);
        }
    }
}

/// A full bag with no return scroll and no walk into town: the reason is held ten minutes, so in
/// half an hour the trip is tried at 0, 600 and 1200 s, and the character hunts on meanwhile.
/// Needs the town-return piece (`TripReasons::due`, `hold`, `TripReason::text`).
#[test]
fn a_reason_without_a_way_to_town_is_held_ten_minutes() {
    let (mut w, r, mut bot) = setup(spot());
    w.bag.clear();
    for s in 13..45 {
        w.bag.insert(s, Slot { ref_id: 999, qty: 1, ..Default::default() });
    }
    bot.profile.town.enabled = true;
    let t0 = Instant::now();
    let mut tries = vec![];
    let mut t = t0;
    while t < t0 + Duration::from_secs(1800) {
        let n = bot.events.iter().filter(|e| e.contains("going to town")).count();
        bot.tick(&w, &r, None, t);
        if bot.events.iter().filter(|e| e.contains("going to town")).count() > n {
            tries.push(t.duration_since(t0).as_secs());
        }
        assert_eq!(bot.mode, Mode::Hunting, "{:?}", bot.events);
        t += Duration::from_secs(10);
    }
    assert_eq!(tries.len(), 3, "{tries:?}");
    // One 10 s tick of slack per try: the hold may start at the tick after it is set.
    for (i, (got, want)) in tries.iter().zip([0u64, 600, 1200]).enumerate() {
        assert!(got.abs_diff(want) <= 10 * (i as u64 + 1), "{tries:?}");
    }
}
