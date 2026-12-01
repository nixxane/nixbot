//! Leveling's empty spot and the spot registry (bot.rs empty_spot, leveling.rs claim): at the spot
//! with nothing to hunt for EMPTY_SPOT, once SPOT_MIN_STAY has passed since arriving, the bot
//! moves to another spot; a target restarts the clock; a level-up out of the window moves at once.
//! Settings go to a temporary folder.

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    leveling::{self, Spots, EMPTY_SPOT},
    profile::Profile,
    refs::{self, RefView},
    town,
    wire::Pos,
    world::{Entity, Kind, World},
};

const MOB: u32 = 700_001;

/// The registry is process-wide and every test here uses the same spot: one test at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("spots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
}

/// A level 1 character standing at the level 1 spot leveling picks near Jangan.
fn setup(name: &str) -> (World, RefView, Bot, String) {
    temp_data();
    let jangan = town::towns().iter().find(|t| t.key == "CH").unwrap().arrival;
    let pick = Spots::default().spot(&leveling::data().spots, 1, &jangan, &jangan, &jangan).unwrap();
    let mut w = World::default();
    w.me.gid = 100_010;
    w.me.name = name.into();
    w.me.level = 1;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.model_ref = 1907;
    w.me.pos = pick.spot.pos;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    let mut p = Profile::default();
    p.center = Some(pick.spot.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.town.enabled = false;
    p.leveling.on = true;
    p.leveling.skills = false;
    p.leveling.gear = false;
    p.home_town = Some("CH".into());
    let bot = Bot::new(p, w.me.pos);
    (w, refs::RefView::new(refs::empty()), bot, pick.key)
}

fn monster(at: Pos) -> Entity {
    Entity { ref_id: 1933, kind: Kind::Monster, pos: Pos { x: at.x + 20.0, ..at }, name: None, hp: Some(50), dead: false, rarity: 0, aux: 0, attack_flags: 0x10, gold: 0, owner: None, owner_gid: None }
}

fn moved(bot: &Bot) -> bool {
    bot.events.iter().any(|e| e.contains("no monsters here for ") && e.contains(" minutes; moving to another spot"))
}

/// Ticks every 5 s from `from` to `to` (seconds after t0).
fn run(bot: &mut Bot, w: &World, r: &RefView, t0: Instant, from: u64, to: u64) {
    let mut s = from;
    while s <= to {
        bot.tick(w, r, None, t0 + Duration::from_secs(s));
        s += 5;
    }
}

/// SPOT_MIN_STAY in seconds (arrived on the first tick, at t0).
const STAY: u64 = leveling::SPOT_MIN_STAY.as_secs();

#[test]
fn an_empty_spot_moves_on_after_the_minimum_stay_and_skips_it() {
    let _one = serial();
    let (w, r, mut bot, key) = setup("EmptySpotA");
    let start = bot.center;
    let t0 = Instant::now();
    // Empty from the start: four minutes would do, but the minimum stay (15 minutes) holds it.
    run(&mut bot, &w, &r, t0, 0, STAY - 5);
    assert!(!moved(&bot), "{:?}", bot.events);
    assert_eq!(bot.center, start);
    // The character claims its spot in the registry while it hunts there.
    assert_eq!(leveling::others(&key, "SomeoneElse", t0 + Duration::from_secs(STAY - 5)), 1);
    run(&mut bot, &w, &r, t0, STAY, STAY + 10);
    assert!(moved(&bot), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("leveling: hunting moves to a level ") && e.contains("; empty for 15 minutes)")), "{:?}", bot.events);
    assert_ne!(bot.center, start);
    assert!(bot.spots.skipped.contains(&key));
    let new_key = bot.spots.current.as_ref().unwrap().key.clone();
    assert_ne!(new_key, key);
    // The claim moved with it, and the session's end frees it.
    let t = t0 + Duration::from_secs(STAY + 10);
    assert_eq!(leveling::others(&key, "SomeoneElse", t), 0);
    assert_eq!(leveling::others(&new_key, "SomeoneElse", t), 1);
    drop(bot);
    assert_eq!(leveling::others(&new_key, "SomeoneElse", t), 0);
}

#[test]
fn the_empty_timer_is_four_minutes_and_a_target_restarts_it() {
    let _one = serial();
    assert_eq!(EMPTY_SPOT, Duration::from_secs(240));
    let (mut w, r, mut bot, _) = setup("EmptySpotB");
    let start = bot.center;
    let t0 = Instant::now();
    run(&mut bot, &w, &r, t0, 0, STAY - 100);
    // A monster comes and is targeted, then dies, before the minimum stay is over.
    w.ents.insert(MOB, monster(start));
    run(&mut bot, &w, &r, t0, STAY - 95, STAY - 80);
    assert_eq!(bot.target, Some(MOB));
    w.ents.remove(&MOB);
    // The minimum stay is over at STAY; the four minutes run from the last target.
    let last = STAY - 75 + EMPTY_SPOT.as_secs();
    run(&mut bot, &w, &r, t0, STAY - 75, last - 10);
    assert!(!moved(&bot), "{:?}", bot.events);
    assert_eq!(bot.center, start);
    run(&mut bot, &w, &r, t0, last - 5, last + 5);
    assert!(moved(&bot), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("no monsters here for 4 minutes; moving to another spot")), "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("; empty for 4 minutes)")), "{:?}", bot.events);
    assert_ne!(bot.center, start);
}

#[test]
fn a_fresh_arrival_restarts_the_clock() {
    let _one = serial();
    let (mut w, r, mut bot, _) = setup("EmptySpotC");
    let start = bot.center;
    let t0 = Instant::now();
    run(&mut bot, &w, &r, t0, 0, STAY - 10);
    // Away from the spot (beyond the hunt radius) for a while, then back: a fresh clock (the
    // minimum stay counts from the first arrival and is over).
    let home = w.me.pos;
    w.me.pos = Pos { x: home.x + bot.profile.radius + 50.0, ..home };
    bot.tick(&w, &r, None, t0 + Duration::from_secs(STAY - 5));
    w.me.pos = home;
    bot.walk = None;
    run(&mut bot, &w, &r, t0, STAY, STAY + EMPTY_SPOT.as_secs() - 10);
    assert!(!moved(&bot), "{:?}", bot.events);
    assert_eq!(bot.center, start);
}

#[test]
fn a_level_up_out_of_the_window_moves_within_the_minimum_stay() {
    let _one = serial();
    let (mut w, r, mut bot, key) = setup("EmptySpotD");
    let start = bot.center;
    let t0 = Instant::now();
    run(&mut bot, &w, &r, t0, 0, 60);
    assert_eq!(bot.center, start);
    // Level 10 (the window 6 to 10): the level 1 spot is out of it, minimum stay or not.
    w.me.level = 10;
    run(&mut bot, &w, &r, t0, 65, 80);
    assert_ne!(bot.center, start, "{:?}", bot.events);
    assert_ne!(bot.spots.current.as_ref().unwrap().key, key);
    assert!(bot.events.iter().any(|e| e.contains("level 10: hunting moves to a level ") && e.contains("; level window)")), "{:?}", bot.events);
}

// ───────────────────────────── the fleet's blocklist and unreachable spots ─────────────────────────────

fn hotan() -> Pos {
    town::towns().iter().find(|t| t.key == "KT").unwrap().arrival
}

/// Absolute world x, z (region low byte × 1920 + x, (region >> 8 & 0x7F) × 1920 + z).
fn abs(p: &Pos) -> (f32, f32) {
    ((p.region & 0xFF) as f32 * 1920.0 + p.x, ((p.region >> 8) & 0x7F) as f32 * 1920.0 + p.z)
}

#[test]
fn every_blocked_entry_matches_a_spot_and_none_is_picked() {
    let data = &leveling::data().spots;
    for (r, x, z, why) in leveling::BLOCKED {
        assert!(data.iter().any(|s| s.pos.region == *r && (s.pos.x - x).abs() <= 30.0 && (s.pos.z - z).abs() <= 30.0), "{r:04x}:{x},{z} ({why}) is no leveling.json row");
    }
    // The rim spots stay.
    for (r, x, z) in [(0x6881u16, 755.0f32, 827.0f32), (0x6781, 874.0, 1439.0), (0x6680, 923.0, 1367.0), (0x667e, 1900.0, 299.0)] {
        let s = data.iter().find(|s| s.pos.region == r && s.pos.x == x && s.pos.z == z).expect("rim spot");
        assert!(leveling::blocked(s).is_none(), "{s:?}");
    }
    // From Hotan, standing anywhere near Niya, at every level 70-90: never a blocked spot.
    let niya = data.iter().find(|s| s.pos.region == 0x6780 && s.pos.x == 864.0).unwrap().pos;
    for level in 70..=90u8 {
        for here in [hotan(), niya] {
            let mut spots = Spots::default();
            let pick = spots.spot(data, level, &hotan(), &here, &here).unwrap_or_else(|| panic!("level {level}: no spot"));
            assert!(leveling::blocked(&pick.spot).is_none(), "level {level}: {pick:?}");
            // Nothing within 300 of the Niya Remains centre.
            let (ax, az) = abs(&pick.spot.pos);
            assert!(((ax - 246200.0).powi(2) + (az - 199450.0).powi(2)).sqrt() > 300.0, "level {level}: {pick:?}");
            // advance keeps finding spots too.
            for _ in 0..5 {
                let Some(next) = spots.advance(data, level, &hotan(), &here, &here) else { break };
                assert!(leveling::blocked(&next.spot).is_none(), "level {level} advance: {next:?}");
            }
        }
    }
}

#[test]
fn a_level_80_character_still_gets_a_spot() {
    let data = &leveling::data().spots;
    for level in 78..=84u8 {
        let pick = Spots::default().spot(data, level, &hotan(), &hotan(), &hotan()).unwrap_or_else(|| panic!("level {level}: no spot"));
        assert!(pick.spot.level <= level, "level {level}: {pick:?}");
    }
    // The level 78 spot 0x657f:402,674 (6 spawns), not the 3-spawn rim spot 0x6881:755,827
    // (SPOT_MIN_SPAWNS); neither is blocked.
    let p80 = Spots::default().spot(data, 80, &hotan(), &hotan(), &hotan()).unwrap();
    assert_eq!((p80.spot.pos.region, p80.spot.pos.x, p80.spot.pos.z), (0x657f, 402.0, 674.0), "{p80:?}");
    assert!(p80.spot.spawns >= leveling::SPOT_MIN_SPAWNS && leveling::blocked(&p80.spot).is_none(), "{p80:?}");
    // A spot in use that is blocked is not kept.
    let inner = *data.iter().find(|s| s.pos.region == 0x6880 && s.pos.x == 1365.0).unwrap();
    let mut spots = Spots { current: Some(leveling::Pick { spot: inner, key: format!("{}:{}:{}", inner.pos.region, inner.pos.x, inner.pos.z), score: 0.0 }), ..Default::default() };
    let again = spots.spot(data, 80, &hotan(), &inner.pos, &inner.pos).unwrap();
    assert!(leveling::blocked(&again.spot).is_none(), "{again:?}");
}

#[test]
fn two_characters_failing_a_spot_skip_it_for_the_fleet() {
    let t0 = Instant::now();
    let key = "test-unreachable:1:2";
    assert!(!leveling::walk_failed("UnreachA", key, t0));
    // The same character again is still one character.
    assert!(!leveling::walk_failed("UnreachA", key, t0 + Duration::from_secs(60)));
    assert!(!leveling::unreachable(t0).contains(key));
    // A second character more than an hour after the first: the first no longer counts.
    let other = "test-unreachable:3:4";
    assert!(!leveling::walk_failed("UnreachA", other, t0));
    assert!(!leveling::walk_failed("UnreachB", other, t0 + Duration::from_secs(3700)));
    assert!(!leveling::unreachable(t0 + Duration::from_secs(3700)).contains(other));
    // A second character within the hour: every character skips it for 24 h.
    assert!(leveling::walk_failed("UnreachB", key, t0 + Duration::from_secs(120)));
    assert!(leveling::unreachable(t0 + Duration::from_secs(130)).contains(key));
    assert!(!leveling::walk_failed("UnreachC", key, t0 + Duration::from_secs(140)), "said once");
    assert!(leveling::unreachable(t0 + Duration::from_secs(23 * 3600)).contains(key));
    assert!(!leveling::unreachable(t0 + Duration::from_secs(120 + 24 * 3600)).contains(key), "gone after a day");
    // Spots::avoid (set from it by the bot) passes over a real spot.
    let data = &leveling::data().spots;
    let first = Spots::default().spot(data, 80, &hotan(), &hotan(), &hotan()).unwrap();
    let mut spots = Spots::default();
    spots.avoid.insert(first.key.clone());
    let next = spots.spot(data, 80, &hotan(), &hotan(), &hotan()).unwrap();
    assert_ne!(next.key, first.key);
}

#[test]
fn level_85_spots_are_open_again() {
    // STRONG_SPOT_FROM is 0.
    assert_eq!(leveling::STRONG_SPOT_FROM, 0);
    let data = &leveling::data().spots;
    let p87 = Spots::default().spot(data, 87, &hotan(), &hotan(), &hotan()).unwrap();
    assert!(p87.spot.level >= leveling::STRONG_SPOT, "level 87 may hunt a Wing spot: {p87:?}");
}
