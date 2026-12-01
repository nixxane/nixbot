//! A potion or scroll answered 0x89 ("dead", itemuse.go) while the bot saw no death: it revives
//! at the return point, as after a death it saw; not again within 30 s of a revive.

use std::time::{Duration, Instant};

use nix_native::{bot::Bot, cmd, profile::Profile, refs, wire::Pos, world::World};

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("dead-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
}

fn setup() -> (World, refs::RefView, Bot) {
    temp_data();
    let mut w = World::default();
    w.me.gid = 100_009;
    w.me.name = "DeadTest".into();
    w.me.level = 30;
    w.me.hp = 956;
    w.me.max_hp = 1142;
    w.me.pos = Pos { region: 24981, x: 900.0, y: -105.0, z: 200.0 };
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    let bot = Bot::new(p, w.me.pos);
    (w, refs::RefView::new(refs::empty()), bot)
}

#[test]
fn a_dead_answer_revives_once() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    w.combat.item_reply = Some((Instant::now(), false, 0x89));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_secs(1));
    assert!(f.contains(&cmd::revive(1)), "{f:?}");
    assert!(bot.events.iter().any(|e| e.contains("the server says this character is dead")), "{:?}", bot.events);
    // The same answer is not acted on twice, and a new one right after the revive is lag.
    assert!(!bot.tick(&w, &r, None, t0 + Duration::from_secs(2)).contains(&cmd::revive(1)));
    w.combat.item_reply = Some((Instant::now() + Duration::from_millis(1), false, 0x89));
    assert!(!bot.tick(&w, &r, None, t0 + Duration::from_secs(5)).contains(&cmd::revive(1)));
}

#[test]
fn other_refusals_do_not_revive() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    w.combat.item_reply = Some((Instant::now(), false, 0x5d));
    assert!(!bot.tick(&w, &r, None, t0).contains(&cmd::revive(1)));
}

#[test]
fn a_move_refused_as_dead_revives() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    w.combat.move_receipt = Some((317, false, "characterDead".into()));
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_secs(1)).contains(&cmd::revive(1)));
    // Read once: the same receipt is not acted on again.
    assert!(!bot.tick(&w, &r, None, t0 + Duration::from_secs(40)).contains(&cmd::revive(1)));
}

#[test]
fn a_party_resurrection_is_no_new_death_and_never_parks() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    // Dies, a member raises it within seconds; a "dead" answer to a use sent while dead arrives late.
    w.me.dead = true;
    w.me.hp = 0;
    bot.tick(&w, &r, None, t0 + Duration::from_secs(1));
    w.me.dead = false;
    w.me.hp = 300;
    w.combat.item_reply = Some((Instant::now(), false, 0x89));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_secs(6));
    assert!(!f.contains(&cmd::revive(1)), "{f:?} {:?}", bot.events);
    // Long after, a revive whose answer never comes (the character is alive): hunting on, not parked.
    w.combat.item_reply = Some((Instant::now() + Duration::from_millis(1), false, 0x89));
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_secs(40)).contains(&cmd::revive(1)));
    bot.tick(&w, &r, None, t0 + Duration::from_secs(105));
    assert!(!matches!(bot.mode, nix_native::bot::Mode::Parked(_)), "{:?} {:?}", bot.mode, bot.events);
}
