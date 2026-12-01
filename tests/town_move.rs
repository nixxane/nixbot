//! Leveling's move to the next town (bot.rs town_move): at the new town's world statue, select it
//! and make it the return point (0x720D), confirmed only by 0xB20D [01]; a silent server is retried
//! from a fresh selection, then the move waits 10 minutes. Settings go to a temporary folder.

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, MovePhase, TownMove},
    cmd,
    profile::Profile,
    refs::{self, RefView},
    wire::Pos,
    world::{Entity, Kind, World},
};

const GATE: u32 = 900_001;

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("move-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
}

fn donwhang_gate() -> Pos {
    Pos { region: 26521, x: 962.0, y: -105.81, z: 8.0 }
}

fn setup() -> (World, RefView, Bot) {
    temp_data();
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.name = "MoveTest".into();
    w.me.level = 24;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.model_ref = 1907;
    w.me.pos = Pos { region: 26521, x: 900.0, y: -105.0, z: 200.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.ents.insert(GATE, Entity { ref_id: 2095, kind: Kind::Npc, pos: donwhang_gate(), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.leveling.on = true;
    p.leveling.skills = false;
    p.leveling.gear = false;
    let mut bot = Bot::new(p, w.me.pos);
    bot.town_move = Some(TownMove { target: "WC".into(), phase: MovePhase::Appoint { since: Instant::now(), selected: None, sent: None, tries: 0 } });
    (w, refs::RefView::new(refs::empty()), bot)
}

/// 0xB45A for a teleport gate: [1][gid][u32 caps], caps 0x40 return point + 0x80 teleport.
fn select_gate(w: &mut World, r: &RefView, caps: u32) {
    let mut g = vec![1];
    g.extend_from_slice(&GATE.to_le_bytes());
    g.extend_from_slice(&caps.to_le_bytes());
    let _ = w.apply(0xB45A, &g, r);
}

#[test]
fn the_statue_becomes_the_return_point_once_the_server_says_so() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(GATE)]);
    select_gate(&mut w, &r, 0xC0);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(500)), vec![cmd::appoint_return(GATE)]);
    // Nothing yet: the move waits for the answer.
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_secs(2)).iter().all(|f| f.0 != 0x720D));
    let _ = w.apply(0xB20D, &[1], &r);
    bot.tick(&w, &r, None, t0 + Duration::from_secs(3));
    assert!(bot.town_move.is_none());
    assert_eq!(bot.profile.home_town.as_deref(), Some("WC"));
    assert!(bot.events.iter().any(|e| e.contains("Donwhang is the return point now")), "{:?}", bot.events);
}

#[test]
fn a_silent_server_is_retried_then_the_move_waits() {
    let (mut w, r, mut bot) = setup();
    let mut t = Instant::now();
    let mut appoints = 0;
    for _ in 0..200 {
        t += Duration::from_millis(500);
        for f in bot.tick(&w, &r, None, t) {
            if f.0 == 0x745A {
                select_gate(&mut w, &r, 0xC0);
            }
            if f.0 == 0x720D {
                appoints += 1;
            }
        }
        if bot.town_move.is_none() {
            break;
        }
    }
    assert_eq!(appoints, 3, "{:?}", bot.events);
    assert!(bot.town_move.is_none());
    assert_eq!(bot.profile.home_town, None, "the return point is unchanged");
    assert!(bot.events.iter().any(|e| e.contains("did not set the return point") && e.contains("10 minutes")), "{:?}", bot.events);
}

#[test]
fn a_statue_without_a_return_point_stops_the_move() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(GATE)]);
    select_gate(&mut w, &r, 0x80);
    bot.tick(&w, &r, None, t0 + Duration::from_secs(3));
    assert!(bot.town_move.is_none());
    assert!(bot.events.iter().any(|e| e.contains("offers no return point")), "{:?}", bot.events);
}

#[test]
fn a_fortress_town_statue_answer_carries_its_flags_and_tax() {
    let (mut w, r, _) = setup();
    // The Jangan statue as the world spawns it (a teleport structure, not an NPC).
    w.ents.get_mut(&GATE).unwrap().kind = Kind::Teleport;
    // select.go: [1][gid][u32 caps 0xC0][u16 tax 10%], 11 bytes like an NPC grant.
    let mut g = vec![1];
    g.extend_from_slice(&GATE.to_le_bytes());
    g.extend_from_slice(&0xC0u32.to_le_bytes());
    g.extend_from_slice(&10u16.to_le_bytes());
    let _ = w.apply(0xB45A, &g, &r);
    assert_eq!((w.target, w.target_caps, w.target_tax), (Some(GATE), 0xC0, 10));
    // An NPC's 11-byte grant still reads as before.
    w.ents.get_mut(&GATE).unwrap().kind = Kind::Npc;
    let mut n = vec![1];
    n.extend_from_slice(&GATE.to_le_bytes());
    n.push(0);
    n.extend_from_slice(&0x41u32.to_le_bytes());
    n.push(0);
    let _ = w.apply(0xB45A, &n, &r);
    assert_eq!((w.target_caps, w.target_tax), (0x41, 0));
}

#[test]
fn landing_within_reach_of_the_statue_sets_the_return_point_from_there() {
    let (w, r, mut bot) = setup();
    // The teleport landed 200 from the Donwhang statue; the trip would still walk to it.
    bot.town_move = Some(TownMove { target: "WC".into(), phase: MovePhase::Travel });
    let f = bot.tick(&w, &r, None, Instant::now());
    assert!(matches!(bot.town_move.as_ref().map(|m| &m.phase), Some(MovePhase::Appoint { .. })), "{:?}", bot.town_move);
    assert_eq!(f, vec![cmd::select(GATE)]);
    assert!(bot.events.iter().any(|e| e.contains("landed by the world statue")), "{:?}", bot.events);
}

#[test]
fn a_statue_out_of_view_is_walked_toward_until_it_spawns() {
    let (mut w, r, mut bot) = setup();
    let e = w.ents.remove(&GATE).unwrap();
    let t0 = Instant::now();
    let f = bot.tick(&w, &r, None, t0);
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0].0, 0x0009, "a move toward the statue: {f:?}");
    assert!(bot.town_move.is_some());
    w.ents.insert(GATE, e);
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_secs(2)), vec![cmd::select(GATE)]);
}
