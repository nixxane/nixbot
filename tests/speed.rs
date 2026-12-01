//! The beginner's speed scroll (bot.rs speed_tick): used from the bag without a speed
//! buff, confirmed by the buff, retried later when it does not show, given up after three tries.

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    cmd,
    profile::Profile,
    refs::{self, ItemFields, ItemRef, RefView},
    wire::Pos,
    world::{Slot, World},
};

const SCROLL: u32 = 24198;

fn setup() -> (World, RefView, Bot) {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(SCROLL, ItemRef { type_flags: 0x29EC, name: "Speed scroll".into(), codename: "ITEM_ETC_SPEED_UP_BASIC".into(), params: [0; 4], fields: ItemFields { max_stack: 10, ..Default::default() } });
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.pos = Pos { region: 25000, x: 100.0, y: 0.0, z: 100.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(20, Slot { ref_id: SCROLL, qty: 3, ..Default::default() });
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.speed_scroll = true;
    let bot = Bot::new(p, w.me.pos);
    (w, r, bot)
}

#[test]
fn used_until_the_buff_shows() {
    let (mut w, r, mut bot) = setup();
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::use_item(20, 0x29EC)]);
    w.combat.item_reply = Some((t0 + Duration::from_millis(100), true, 0));
    // The buff shows: nothing more while it lasts.
    w.combat.buffs.insert(7, (31107, Some(t0 + Duration::from_secs(3600))));
    for k in 1..20 {
        assert!(!bot.tick(&w, &r, None, t0 + Duration::from_secs(k)).contains(&cmd::use_item(20, 0x29EC)));
    }
    assert!(bot.events.iter().any(|e| e.contains("+100% movement speed on")), "{:?}", bot.events);
}

#[test]
fn no_buff_three_times_and_it_stops() {
    let (mut w, r, mut bot) = setup();
    let mut t = Instant::now();
    let mut uses = 0;
    for _ in 0..400 {
        t += Duration::from_millis(500);
        for f in bot.tick(&w, &r, None, t) {
            if f == cmd::use_item(20, 0x29EC) {
                uses += 1;
                w.combat.item_reply = Some((t, true, 0));
            }
        }
    }
    assert_eq!(uses, 3, "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("not confirmed after 3 tries")), "{:?}", bot.events);
}

// ───────────── the pickup pet ─────────────

const CAT: u32 = 23311;
const PET: u32 = 555_001;

fn pet_setup(level: u32, state: u8) -> (World, RefView, Bot) {
    let (mut w, mut r, _) = setup();
    w.bag.remove(&20);
    w.me.level = level;
    r.local.items.insert(CAT, ItemRef { type_flags: 0xCC | (2 << 11), name: "Cat".into(), codename: "ITEM_COS_P_CAT_SCROLL".into(), params: [0; 4], fields: Default::default() });
    w.bag.insert(21, Slot { ref_id: CAT, qty: 1, cos: Some((state, 2_000_000)), ..Default::default() });
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.mall.pet = true;
    let here = w.me.pos;
    (w, r, Bot::new(p, here))
}

fn pet_out(w: &mut World) {
    w.pets.insert(PET, nix_native::world::Pet { ref_id: 7000, band: 4, hp: 100, capacity: 28, ..Default::default() });
    w.ents.insert(PET, nix_native::world::Entity { ref_id: 7000, kind: nix_native::world::Kind::Cos, pos: w.me.pos, name: None, hp: Some(100), dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: Some(w.me.gid) });
}

#[test]
fn the_pet_is_summoned_from_level_5_and_kept() {
    let tf = 0xCC | (2 << 11);
    // Level 4: not yet.
    let (w, r, mut bot) = pet_setup(4, 1);
    assert!(!bot.tick(&w, &r, None, Instant::now()).contains(&cmd::use_item(21, tf)));
    let (mut w, r, mut bot) = pet_setup(5, 1);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::use_item(21, tf)]);
    w.combat.item_reply = Some((t0 + Duration::from_millis(50), true, 0));
    pet_out(&mut w);
    w.bag.get_mut(&21).unwrap().cos = Some((2, 2_000_000));
    for k in 1..30 {
        assert!(!bot.tick(&w, &r, None, t0 + Duration::from_secs(k)).contains(&cmd::use_item(21, tf)), "never toggled off");
    }
    assert!(bot.events.iter().any(|e| e.contains("pickup pet out")), "{:?}", bot.events);
}

#[test]
fn an_out_summoner_is_never_used_and_an_expired_one_waits() {
    let tf = 0xCC | (2 << 11);
    // The summoner says out (the pet not in view yet): a use would dismiss it.
    let (w, r, mut bot) = pet_setup(10, 2);
    for k in 0..30 {
        assert!(!bot.tick(&w, &r, None, Instant::now() + Duration::from_secs(k)).contains(&cmd::use_item(21, tf)));
    }
    // Dormant with no time left: an extension is needed, not a summon.
    let (mut w, r, mut bot) = pet_setup(10, 3);
    w.bag.get_mut(&21).unwrap().cos = Some((3, 0));
    assert!(!bot.tick(&w, &r, None, Instant::now()).contains(&cmd::use_item(21, tf)));
    assert!(bot.events.iter().any(|e| e.contains("time is up")), "{:?}", bot.events);
}
