//! SPEC 1.7: looting around the fight, through the bot's tick. The loot rules (`loot_rules`) are
//! another piece's; until they are in, no drop is ever offered and these tests cannot run.

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    cmd,
    groups::View,
    loot::Pickup,
    profile::Profile,
    refs::{self, ItemRef, ObjRef, RefView, SkillRef},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const ME: u32 = 100_003;
const MOB: u32 = 400_001;
const DROP: u32 = 600_001;
const SWORD: u32 = 3000;
const STRIKE: u32 = 8769;

type Frame = (u16, Vec<u8>);

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("new-loot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same values.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        std::env::set_var("LOCALAPPDATA", &dir);
        std::env::set_var("NIX_NAVDATA", "0");
    }
}

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn ent(kind: Kind, ref_id: u32, x: f32) -> Entity {
    Entity { ref_id, kind, pos: at(x), name: None, hp: Some(50), dead: false, rarity: 0, aux: 0, attack_flags: 0x10, gold: 0, owner: None, owner_gid: None }
}

fn setup() -> (World, RefView, Profile) {
    temp_data();
    let mut r = RefView::new(refs::empty());
    r.local.objs.insert(1933, ObjRef { kind: "monster".into(), tid_word: 198, name: "Mangyang".into(), level: 10 });
    r.local.items.insert(SWORD, ItemRef { type_flags: 0x2C | (1 << 7), name: "Blade".into(), codename: "ITEM_CH_SWORD_08_A_RARE".into(), params: [0; 4], fields: Default::default() });
    r.local.skills.insert(STRIKE, SkillRef { group: 527, level: 1, name: "Strike".into(), target_required: true, action_ms: 500, ..Default::default() });
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "LootTest".into();
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.pos = at(1000.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.combat.learned = vec![STRIKE];
    // A drop at the feet.
    w.ents.insert(DROP, { let mut d = ent(Kind::Item, SWORD, 1003.0); d.attack_flags = 0; d.hp = None; d });
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.travel = false;
    p.rotations.insert("normal".into(), vec![(STRIKE, 527)]);
    let mut pickup = Pickup { enabled: true, radius: 300.0, after_kill_only: true, retries: 2, ..Default::default() };
    pickup.kinds.insert("equipment".into(), true);
    p.pickup = pickup;
    (w, r, p)
}

fn picks(f: &[Frame]) -> bool {
    f.contains(&cmd::pickup(DROP))
}

fn fights(f: &[Frame]) -> bool {
    f.iter().any(|x| x.0 == 0x72CD && matches!(x.1.get(1), Some(1) | Some(4))) || f.iter().any(|x| x.0 == 0x745A)
}

#[test]
fn a_drop_at_the_feet_without_a_target_is_picked_up() {
    let (w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, Instant::now()), vec![cmd::pickup(DROP)]);
}

#[test]
fn no_pickup_begins_while_hit() {
    let (mut w, r, p) = setup();
    let t0 = Instant::now();
    w.ents.insert(MOB, ent(Kind::Monster, 1933, 1050.0));
    w.combat.attackers.insert(MOB, t0 - Duration::from_secs(2));
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &r, None, t0);
    assert!(!picks(&f), "{f:?}");
    assert_eq!(bot.target, Some(MOB));
    // Five quiet seconds later: the pickup.
    w.combat.attackers.clear();
    w.ents.get_mut(&MOB).unwrap().dead = true;
    assert!(picks(&bot.tick(&w, &r, None, t0 + Duration::from_secs(4))));
}

#[test]
fn after_kill_only_keeps_the_target_and_without_it_the_pickup_drops_it() {
    let (mut w, r, mut p) = setup();
    let t0 = Instant::now();
    let drop = w.ents.remove(&DROP).unwrap();
    w.ents.insert(MOB, ent(Kind::Monster, 1933, 1050.0));
    for after_kill_only in [true, false] {
        p.pickup.after_kill_only = after_kill_only;
        let mut bot = Bot::new(p.clone(), w.me.pos);
        w.ents.remove(&DROP);
        bot.tick(&w, &r, None, t0);
        assert_eq!(bot.target, Some(MOB));
        w.ents.insert(DROP, drop.clone());
        w.combat.last_cast_accept = Some((t0 + Duration::from_millis(50), STRIKE));
        let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(600));
        if after_kill_only {
            assert!(!picks(&f), "{f:?}");
            assert_eq!(bot.target, Some(MOB), "the target is kept");
        } else {
            assert_eq!(f, vec![cmd::pickup(DROP)]);
            assert_eq!(bot.target, None, "beginning a pickup drops the target");
        }
        w.combat.last_cast_accept = None;
    }
}

#[test]
fn a_carried_member_loots_nothing() {
    let (mut w, r, p) = setup();
    let t0 = Instant::now();
    // Hit, so the carried member fights back (the hunt's targeting), but it never loots.
    w.ents.insert(MOB, ent(Kind::Monster, 1933, 1050.0));
    w.combat.attackers.insert(MOB, t0);
    w.ents.insert(1, { let mut c = ent(Kind::Player, 1907, 1100.0); c.name = Some("Carrier".into()); c });
    let mut bot = Bot::new(p, w.me.pos);
    bot.group = Some(View { leader: "Carrier".into(), members: vec!["Carrier".into(), "LootTest".into()], lead: false, min: 10, max: 80, leader_spot: None, carry: true, away: vec![] });
    let mut t = t0;
    for _ in 0..10 {
        t += Duration::from_millis(300);
        w.combat.attackers.insert(MOB, t);
        assert!(!picks(&bot.tick(&w, &r, None, t)));
    }
    // The monster dies: still no pickup (the carried member's ticks are the standoff's).
    w.ents.get_mut(&MOB).unwrap().dead = true;
    for _ in 0..10 {
        t += Duration::from_millis(300);
        assert!(!picks(&bot.tick(&w, &r, None, t)));
    }
}

#[test]
fn a_pickup_under_way_finishes_when_a_monster_hits_and_its_frames_go_out() {
    let (mut w, r, p) = setup();
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::pickup(DROP)]);
    // A monster comes and hits; the character does not reach the drop (nothing moves).
    w.ents.insert(MOB, ent(Kind::Monster, 1933, 1050.0));
    let mut t = t0;
    let mut pickups = 1;
    let mut fought_while_looting = false;
    for _ in 0..200 {
        t += Duration::from_millis(200);
        w.combat.attackers.insert(MOB, t);
        let f = bot.tick(&w, &r, None, t);
        if picks(&f) {
            pickups += 1;
        }
        if bot.looter.looting() && fights(&f) {
            fought_while_looting = true;
        }
        if !bot.looter.looting() {
            break;
        }
    }
    assert!(!fought_while_looting);
    assert!(pickups >= 2, "the pickup's retries are sent while hit: {pickups}");
    // It ended; the fight starts within a second.
    let mut fought = false;
    for _ in 0..5 {
        t += Duration::from_millis(200);
        w.combat.attackers.insert(MOB, t);
        if fights(&bot.tick(&w, &r, None, t)) {
            fought = true;
            break;
        }
    }
    assert!(fought, "{:?}", bot.events);
    // A pickup that completes (the item in the bag) is over at once.
    let (mut w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::pickup(DROP)]);
    w.bag.insert(13, Slot { ref_id: SWORD, qty: 1, ..Default::default() });
    w.ents.remove(&DROP);
    bot.tick(&w, &r, None, t0 + Duration::from_millis(200));
    assert!(!bot.looter.looting());
    assert_eq!(bot.looter.pickups, 1);
}
