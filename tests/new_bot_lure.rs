//! Lure (lure.rs): a tank pulls monsters to the party instead of hunting, through the bot's tick on
//! a built world (no collision map: straight steps; the clock is the test's own).

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd,
    lure::{LureSettings, Phase},
    profile::Profile,
    refs::{self, ObjRef, RefView, SkillRef},
    wire::Pos,
    world::{Entity, Kind, World},
};

const ME: u32 = 100_003;
const MOB_A: u32 = 400_001;
const MOB_B: u32 = 400_002;
const STRANGER: u32 = 500_001;
const STRIKE: u32 = 8769;
const TAUNT: u32 = 7143;
const TAUNT_GROUP: u32 = 409;
const AREA: u32 = 7154;
const AREA_GROUP: u32 = 410;

type Frame = (u16, Vec<u8>);

#[path = "common/test_data.rs"]
mod test_data;

fn temp_data() {
    test_data::own("new-lure");
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIX_NAVDATA", "0") };
}

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn monster(x: f32) -> Entity {
    Entity { ref_id: 1933, kind: Kind::Monster, pos: at(x), name: None, hp: Some(54), dead: false, rarity: 0, aux: 0, attack_flags: 0x10, immobile: false, gold: 0, owner: None, owner_gid: None }
}

/// The spot at 1000, pull point A 30 m east (1300), B 30 m west (700); a monster near A only.
fn setup() -> (World, RefView, Profile) {
    temp_data();
    let mut r = RefView::new(refs::empty());
    r.local.objs.insert(1933, ObjRef { kind: "monster".into(), tid_word: 198, name: "Mangyang".into(), level: 10, codename: "".into() });
    r.local.skills.insert(STRIKE, SkillRef { group: 527, level: 3, name: "Strike".into(), target_required: true, action_ms: 500, mp: 10, ..Default::default() });
    r.local.skills.insert(TAUNT, SkillRef { group: TAUNT_GROUP, level: 1, name: "Provoke".into(), target_required: true, action_ms: 300, mp: 10, ..Default::default() });
    r.local.skills.insert(AREA, SkillRef { group: AREA_GROUP, level: 1, name: "Roar".into(), action_ms: 300, mp: 10, ..Default::default() });
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "LureTest".into();
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 500;
    w.me.max_mp = 500;
    w.me.pos = at(1000.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.combat.learned = vec![STRIKE, TAUNT];
    w.ents.insert(MOB_A, monster(1350.0));
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.travel = false;
    p.normal_attack = false;
    p.radius = 800.0;
    p.rotations.insert("normal".into(), vec![(STRIKE, 527)]);
    p.lure = LureSettings {
        enabled: true,
        points: vec![at(1300.0), at(700.0)],
        taunt: Some((TAUNT, TAUNT_GROUP)),
        area: Some((AREA, AREA_GROUP)),
        hold_s: 5,
        radius_m: 15,
        return_hp_pct: 50,
        ..Default::default()
    };
    (w, r, p)
}

fn said(bot: &Bot, text: &str) -> bool {
    bot.events.iter().any(|e| e.contains(text))
}

fn moves(f: &[Frame]) -> bool {
    f.iter().any(|(op, _)| *op == 0x0009)
}

/// Ticks 400 ms apart (past the cast gap) from `t`, until `until` holds or `n` ticks; the frames of each.
fn run(bot: &mut Bot, w: &World, r: &RefView, t: &mut Instant, n: usize, until: impl Fn(&Bot, &[Frame]) -> bool) -> Vec<Frame> {
    for _ in 0..n {
        *t += Duration::from_millis(400);
        let f = bot.tick(w, r, None, *t);
        if until(bot, &f) {
            return f;
        }
    }
    panic!("not reached in {n} ticks; events: {:#?}", bot.events);
}

#[test]
fn the_browser_profile_is_read_as_it_is_saved() {
    let pr = serde_json::json!({
        "lure": {
            "area": { "group": 410, "id": 7154 },
            "enabled": true,
            "holdS": 5,
            "pauseEveryM": 0,
            "pauseS": 5,
            "points": [
                { "regionId": 21868, "x": 468, "y": 2931.3542700195317, "z": 1899 },
                { "regionId": 22124, "x": 655.0003051757812, "y": 2899.644525265718, "z": 240.0001678466797 },
                { "regionId": 22124, "x": 1005.9998779296876, "y": 2808.959547104994, "z": 335.0000915527344 }
            ],
            "radius": 15,
            "returnHpPct": 50,
            "stopAfter": 0,
            "stopAt": 0,
            "stopOnPlayers": 0,
            "taunt": { "group": 409, "id": 7143 }
        }
    });
    let l = LureSettings::from_profile(&pr);
    assert!(l.on());
    assert_eq!(l.points.len(), 3);
    assert_eq!(l.points[0], Pos { region: 21868, x: 468.0, y: 2931.3542700195317_f64 as f32, z: 1899.0 });
    assert_eq!((l.taunt, l.area), (Some((7143, 409)), Some((7154, 410))));
    assert_eq!((l.hold_s, l.pause_every_m, l.pause_s, l.radius_m, l.return_hp_pct), (5, 0, 5, 15, 50));
    assert_eq!((l.stop_at, l.stop_on_players, l.stop_after), (0, 0, 0));
    // The browser bot's fallbacks: off without points or the switch, a radius of 15 m.
    let none = LureSettings::from_profile(&serde_json::json!({ "lure": { "enabled": true, "points": [] } }));
    assert!(!none.on());
    assert_eq!(none.radius_m, 15);
    assert!(!LureSettings::from_profile(&serde_json::json!({})).on());
}

#[test]
fn with_the_lure_off_the_bot_fights_as_before() {
    let (w, r, mut p) = setup();
    p.lure.enabled = false;
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &r, None, Instant::now());
    assert_eq!(f, vec![cmd::select(MOB_A), cmd::skill(STRIKE, Some(MOB_A))]);
    assert!(!bot.events.iter().any(|e| e.contains("lure:")));
}

#[test]
fn a_round_walks_out_taunts_brings_back_holds_then_takes_the_next_point() {
    let (mut w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    // At the spot with nothing pulled: straight on to point A, never attacking.
    let f = bot.tick(&w, &r, None, t);
    assert!(said(&bot, "lure: luring instead of hunting (2 pull points)"), "{:#?}", bot.events);
    assert!(!f.contains(&cmd::skill(STRIKE, Some(MOB_A))));
    run(&mut bot, &w, &r, &mut t, 3, |b, f| b.lure.phase == Phase::Out && moves(f));
    assert!(said(&bot, "lure: walking to point A (1 of 2)"));
    assert_eq!(bot.lure.index, Some(0));
    // At A: the monster near it is selected and taunted.
    w.me.pos = at(1290.0);
    let f = run(&mut bot, &w, &r, &mut t, 4, |_, f| f.contains(&cmd::skill(TAUNT, Some(MOB_A))));
    assert!(f.contains(&cmd::select(MOB_A)));
    assert!(said(&bot, "lure: taunted Mangyang"));
    assert!(bot.lure.pulled);
    assert_eq!(bot.lure.phase, Phase::Back);
    // Back to the spot with it, then the hold: no move orders while holding.
    run(&mut bot, &w, &r, &mut t, 4, |_, f| moves(f));
    assert!(said(&bot, "lure: bringing monsters back to the party"));
    w.me.pos = at(1010.0);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Hold);
    assert!(said(&bot, "lure: holding 5 s while the party takes over"));
    let hold_from = t;
    while t < hold_from + Duration::from_millis(4500) {
        t += Duration::from_millis(400);
        let f = bot.tick(&w, &r, None, t);
        assert!(!moves(&f), "no move while holding");
        assert_eq!(bot.lure.phase, Phase::Hold);
    }
    // Then point B, the pull counted.
    run(&mut bot, &w, &r, &mut t, 4, |b, _| b.lure.phase == Phase::Out);
    assert_eq!(bot.lure.index, Some(1));
    assert_eq!(bot.lure.pulls, 1);
    assert!(said(&bot, "lure: pull 1 done"));
    assert!(said(&bot, "lure: walking to point B (2 of 2)"));
}

#[test]
fn a_point_with_no_monster_goes_back_without_a_hold() {
    let (mut w, r, p) = setup();
    w.ents.clear();
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    bot.tick(&w, &r, None, t);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Out);
    w.me.pos = at(1300.0);
    run(&mut bot, &w, &r, &mut t, 4, |b, _| b.lure.phase == Phase::Back);
    assert!(said(&bot, "lure: no monster at point A; back to the spot"));
    assert!(!bot.lure.pulled);
    // At the spot: no hold, the next point at once.
    w.me.pos = at(1000.0);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Out && b.lure.index == Some(1));
    assert_eq!(bot.lure.pulls, 0);
    assert!(!said(&bot, "holding"));
}

#[test]
fn a_monster_out_of_the_taunts_range_is_walked_up_to_first() {
    let (mut w, r, p) = setup();
    let mut r = r;
    r.local.skills.insert(TAUNT, SkillRef { group: TAUNT_GROUP, level: 1, name: "Provoke".into(), target_required: true, action_ms: 300, mp: 10, range: 60, ..Default::default() });
    w.ents.insert(MOB_A, monster(1420.0));
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    bot.tick(&w, &r, None, t);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Out);
    w.me.pos = at(1300.0);
    let f = run(&mut bot, &w, &r, &mut t, 6, |_, f| moves(f) || f.contains(&cmd::skill(TAUNT, Some(MOB_A))));
    assert!(moves(&f) && !f.contains(&cmd::skill(TAUNT, Some(MOB_A))), "120 away, the range is 55: a step first");
    assert!(said(&bot, "lure: at point A: walking up to Mangyang"));
    w.me.pos = at(1380.0);
    run(&mut bot, &w, &r, &mut t, 4, |_, f| f.contains(&cmd::skill(TAUNT, Some(MOB_A))));
}

#[test]
fn the_area_taunt_goes_when_ready_with_a_monster_near_but_never_while_holding() {
    let (mut w, r, p) = setup();
    w.combat.learned.push(AREA);
    w.me.pos = at(1250.0);
    w.ents.insert(MOB_A, monster(1300.0));
    let mut bot = Bot::new(p, w.me.pos);
    let t = Instant::now();
    let f = bot.tick(&w, &r, None, t);
    assert_eq!(f, vec![cmd::skill(AREA, None)]);
    assert!(said(&bot, "lure: area taunt Roar (1 monsters within 15 m)"));
    // On cooldown: no second one.
    w.combat.ready_at.insert(AREA, t + Duration::from_secs(30));
    let f = bot.tick(&w, &r, None, t + Duration::from_millis(400));
    assert!(!f.contains(&cmd::skill(AREA, None)));
    // Holding at the spot: never, even when ready.
    w.combat.ready_at.clear();
    bot.lure.phase = Phase::Hold;
    let f = bot.tick(&w, &r, None, t + Duration::from_millis(1200));
    assert!(!f.contains(&cmd::skill(AREA, None)));
}

#[test]
fn low_hp_on_the_way_out_turns_back_without_pauses() {
    let (mut w, r, mut p) = setup();
    p.lure.pause_every_m = 5;
    p.lure.pause_s = 5;
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    bot.tick(&w, &r, None, t);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Out);
    w.me.pos = at(1150.0);
    w.me.hp = 400;
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Back);
    assert!(bot.lure.hurry);
    assert!(said(&bot, "lure: HP 40% below 50%: back to the party"));
    assert!(said(&bot, "lure: low HP: back to the party"));
    assert!(!said(&bot, "waiting"));
}

#[test]
fn bringing_monsters_back_pauses_every_few_metres() {
    let (mut w, r, mut p) = setup();
    p.lure.pause_every_m = 10;
    p.lure.pause_s = 3;
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    bot.tick(&w, &r, None, t);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Out);
    w.me.pos = at(1300.0);
    run(&mut bot, &w, &r, &mut t, 4, |b, _| b.lure.phase == Phase::Back);
    // The stretch starts here; 10 m on, a stop where it stands.
    run(&mut bot, &w, &r, &mut t, 3, |_, f| moves(f));
    w.me.pos = at(1190.0);
    let f = run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.message.starts_with("waiting"));
    // The stop is a move to where it stands.
    let here = cmd::move_to(0, w.me.pos).1;
    assert!(f.iter().any(|(op, b)| *op == 0x0009 && b[5..] == here[5..]), "halted where it stands");
    assert!(said(&bot, "lure: waiting 3 s for the monsters to follow"));
    let paused = t;
    while t + Duration::from_millis(400) < paused + Duration::from_secs(3) {
        t += Duration::from_millis(400);
        assert!(!moves(&bot.tick(&w, &r, None, t)), "standing still while they catch up");
    }
    run(&mut bot, &w, &r, &mut t, 3, |_, f| moves(f));
}

#[test]
fn strangers_near_stop_the_lure() {
    let (mut w, r, mut p) = setup();
    p.lure.stop_on_players = 1;
    w.ents.insert(STRANGER, Entity { ref_id: 1907, kind: Kind::Player, pos: at(1100.0), name: Some("Stranger".into()), hp: Some(100), dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None });
    let mut bot = Bot::new(p, w.me.pos);
    bot.tick(&w, &r, None, Instant::now());
    assert!(matches!(&bot.mode, Mode::Parked(why) if why.contains("1 players within 30 m; lure stopped")), "{:?}", bot.mode);
}

#[test]
fn a_set_number_of_pulls_stops_the_lure() {
    let (w, r, mut p) = setup();
    p.lure.stop_after = 2;
    let mut bot = Bot::new(p, w.me.pos);
    let t = Instant::now();
    bot.tick(&w, &r, None, t);
    bot.lure.pulls = 2;
    bot.tick(&w, &r, None, t + Duration::from_millis(400));
    assert!(matches!(&bot.mode, Mode::Parked(why) if why.contains("2 pulls done; lure stopped")), "{:?}", bot.mode);
}

#[test]
fn enough_monsters_at_the_spot_hold_the_next_pull() {
    let (mut w, r, mut p) = setup();
    p.lure.stop_at = 2;
    w.ents.insert(MOB_B, monster(1050.0));
    w.ents.insert(MOB_B + 1, monster(950.0));
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    bot.tick(&w, &r, None, t);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.message.contains("monsters at the spot"));
    assert!(said(&bot, "lure: 3 monsters at the spot (stop at 2); waiting before the next pull"));
    for _ in 0..3 {
        t += Duration::from_millis(400);
        assert!(!moves(&bot.tick(&w, &r, None, t)), "one stop, then standing");
    }
    // The party cleared them: on to A.
    w.ents.remove(&MOB_B);
    w.ents.remove(&(MOB_B + 1));
    run(&mut bot, &w, &r, &mut t, 3, |_, f| moves(f));
    assert!(said(&bot, "lure: walking to point A (1 of 2)"));
}

#[test]
fn held_up_for_a_while_it_starts_again_from_the_spot() {
    let (mut w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    bot.tick(&w, &r, None, t);
    run(&mut bot, &w, &r, &mut t, 3, |b, _| b.lure.phase == Phase::Out);
    w.me.pos = at(1300.0);
    run(&mut bot, &w, &r, &mut t, 4, |b, _| b.lure.pulled);
    // Twenty seconds without a lure tick (a death, a town trip): back to the spot, nothing pulled.
    t += Duration::from_secs(20);
    bot.tick(&w, &r, None, t);
    assert!(said(&bot, "lure: starting again from the hunting spot (2 pull points)"));
    assert_eq!((bot.lure.index, bot.lure.pulled, bot.lure.pulls), (None, false, 0));
}
