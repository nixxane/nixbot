//! The short walk back to the hunt center: a refusal counts once, however many ticks it
//! stays the last receipt, and attackLocked (a cast or buff under way) never counts.

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    profile::Profile,
    refs,
    wire::Pos,
    world::World,
};

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("home-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
}

/// The id of the last move frame sent, if any.
fn last_move(frames: &[nix_native::cmd::Frame]) -> Option<u32> {
    frames.iter().rev().find(|f| f.0 == 9 && f.1.len() == 14 && f.1[0] == 1 && f.1[5] == 1).map(|f| u32::from_le_bytes([f.1[1], f.1[2], f.1[3], f.1[4]]))
}

fn run(refusal: &str) -> Bot {
    temp_data();
    let r = refs::RefView::new(refs::empty());
    let mut w = World::default();
    w.me.gid = 100_010;
    w.me.name = "HomeTest".into();
    w.me.level = 40;
    w.me.hp = 900;
    w.me.max_hp = 900;
    let center = Pos { region: 24981, x: 900.0, y: 0.0, z: 200.0 };
    w.me.pos = Pos { x: 600.0, ..center };
    let mut p = Profile::default();
    p.center = Some(center);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    for _ in 0..60 {
        t += Duration::from_millis(200);
        let f = bot.tick(&w, &r, None, t);
        if let Some(id) = last_move(&f) {
            w.combat.move_receipt = Some((id, false, refusal.into()));
        }
    }
    bot
}

#[test]
fn an_attack_lock_never_parks_the_walk_home() {
    let bot = run("attackLocked");
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
    assert!(bot.events.iter().any(|e| e.contains("attackLocked")), "{:?}", bot.events);
}

#[test]
fn a_refusal_counts_once_and_three_park() {
    let bot = run("collision");
    let refused = bot.events.iter().filter(|e| e.contains("collision")).count();
    assert!(matches!(bot.mode, Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
    assert!(refused >= 3, "one line per refused move: {:?}", bot.events);
}
