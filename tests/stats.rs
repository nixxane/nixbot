//! Session stats (stats.rs): deltas count only while hunting, in one world; a death counts on the
//! change; XP never goes down; gold is the net change; a reset zeroes through an offset.

use std::time::{Duration, Instant};

use nix_native::{stats::Counter, world::World};

#[test]
fn counts_only_while_hunting() {
    let mut w = World::default();
    w.me.gid = 7;
    w.me.gold = 1_000;
    let mut c = Counter::default();
    let t0 = Instant::now();
    c.sample(&w, true, 0, 0, t0);
    // Hunting: a kill, XP, gold from a sale, a potion, two items with a SoX among them.
    w.combat.kills = 1;
    w.combat.xp_gained = 5_000;
    w.me.gold = 1_600;
    w.combat.potions_used = 1;
    c.sample(&w, true, 2, 1, t0 + Duration::from_secs(10));
    // Gold spent in town counts too (net), and a death on the change.
    w.me.gold = 1_400;
    w.me.dead = true;
    c.sample(&w, true, 2, 1, t0 + Duration::from_secs(12));
    w.me.dead = false;
    // Parked: time and gains are not counted.
    w.combat.kills = 5;
    c.sample(&w, false, 2, 1, t0 + Duration::from_secs(20));
    c.sample(&w, false, 2, 1, t0 + Duration::from_secs(60));
    // Back hunting: a fresh baseline, so the parked kills never count.
    c.sample(&w, true, 2, 1, t0 + Duration::from_secs(61));
    w.combat.kills = 6;
    c.sample(&w, true, 2, 1, t0 + Duration::from_secs(62));
    let s = c.session;
    assert_eq!((s.kills, s.xp, s.gold, s.potions, s.items, s.sox, s.deaths), (2, 5_000, 400, 1, 2, 1, 1));
    assert_eq!(s.ms, 13_000, "10 s + 2 s + 1 s hunting");
    // Another character (a new gid) never adds the old one's counters.
    w.me.gid = 8;
    w.combat.kills = 100;
    c.sample(&w, true, 2, 1, t0 + Duration::from_secs(63));
    assert_eq!(c.session.kills, 2);
    // Reset: carried + session - offset is zero, and counting goes on from there.
    let offset = s.plus(Default::default());
    assert_eq!(s.minus(offset), Default::default());
}

#[test]
fn moon_and_sun_pickups_are_counted_apart() {
    let mut c = Counter::default();
    for tier in [1, 2, 3, 3] {
        c.found(tier);
    }
    let s = c.session;
    assert_eq!((s.moon, s.sun), (1, 2), "Stars count in sox only");
    let j = s.json();
    assert_eq!((j["moon"].as_i64(), j["sun"].as_i64()), (Some(1), Some(2)));
}

/// Gold handed to the storage character is not a loss for the hunter, nor farmed gold for the
/// storage character: both count it back, and keep it apart as `bank`.
#[test]
fn gold_handed_to_storage_is_neither_a_loss_nor_farmed() {
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut w = World::default();
    w.me.gid = 1;
    w.me.gold = 1_000;

    // The hunter: farms 500, hands 1,200 over.
    let mut hunter = Counter::default();
    hunter.sample(&w, true, 0, 0, at(0));
    w.me.gold = 1_500;
    hunter.sample(&w, true, 0, 0, at(10));
    w.me.gold = 300;
    hunter.sample(&w, true, 0, 0, at(20));
    hunter.handed(1_200);
    assert_eq!((hunter.session.gold, hunter.session.bank), (500, 1_200));

    // The storage character: receives the 1,200.
    let mut storage = Counter::default();
    w.me.gold = 5_000;
    storage.sample(&w, true, 0, 0, at(0));
    w.me.gold = 6_200;
    storage.sample(&w, true, 0, 0, at(10));
    storage.handed(-1_200);
    assert_eq!((storage.session.gold, storage.session.bank), (0, -1_200));

    // Not counting (parked, or not in the world): a hand-over changes nothing.
    let mut idle = Counter::default();
    idle.handed(900);
    assert_eq!((idle.session.gold, idle.session.bank), (0, 0));
}
