//! Party support heals (support.rs) on a built world.

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    cmd,
    party::Member,
    profile::Profile,
    profile_edit::apply_edits,
    refs::{self, ItemRef, RefView, SkillRef},
    support::{HealEntry, SupportSettings},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};
use serde_json::json;

const ME: u32 = 100_003;
const ALLY: u32 = 100_010;
const FAR: u32 = 100_011;
const HEAL: u32 = 10_200;
const GROUP_HEAL: u32 = 10_235;
const MP_HEAL: u32 = 10_300;

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn player(name: &str, x: f32) -> Entity {
    Entity {
        ref_id: 1907,
        kind: Kind::Player,
        pos: at(x),
        name: Some(name.into()),
        hp: None,
        dead: false,
        rarity: 0,
        aux: 0,
        attack_flags: 0,
        gold: 0,
        owner: None,
        owner_gid: None,
    }
}

fn member(id: u32, name: &str, hp_tenths: u8, mp_tenths: u8) -> Member {
    Member { id, name: name.into(), level: 90, status: hp_tenths | (mp_tenths << 4), pos: None }
}

fn setup() -> (World, RefView, Profile) {
    let mut refs = RefView::new(refs::empty());
    refs.local.skills.insert(HEAL, SkillRef { group: 690, level: 8, name: "Healing Touch".into(), target_required: true, targets: 1 | 16 | 32, action_ms: 600, mp: 50, ..Default::default() });
    refs.local.skills.insert(GROUP_HEAL, SkillRef { group: 692, level: 8, name: "Group Recovery".into(), action_ms: 600, mp: 80, ..Default::default() });
    refs.local.skills.insert(MP_HEAL, SkillRef { group: 695, level: 2, name: "Mana Gift".into(), target_required: true, targets: 16 | 32, action_ms: 600, mp: 10, ..Default::default() });
    refs.local.items.insert(8, ItemRef { type_flags: 0x08EC, name: "HP potion".into(), codename: "".into(), params: [300, 0, 0, 0], fields: Default::default() });

    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "hollowfern".into();
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 1000;
    w.me.max_mp = 1000;
    w.me.pos = at(1000.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.combat.learned = vec![HEAL, GROUP_HEAL, MP_HEAL];
    w.social.self_id = Some(ME);
    w.social.members = vec![member(ME, "hollowfern", 10, 10), member(ALLY, "quietbrook", 10, 10), member(FAR, "tallgrass", 10, 10)];
    w.ents.insert(ALLY, player("quietbrook", 1050.0));
    // 120 m away: outside a 30 m support range.
    w.ents.insert(FAR, player("tallgrass", 2200.0));

    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.support = SupportSettings {
        enabled: true,
        range: 30.0,
        heal: HealEntry { id: HEAL, group: 690, pct: 60, self_too: false, count: 2 },
        ..Default::default()
    };
    (w, refs, p)
}

#[test]
fn heals_the_lowest_member_in_range_and_not_the_one_out_of_range() {
    let (mut w, refs, p) = setup();
    w.social.members[1].status = 4 | (10 << 4); // quietbrook at 40%
    w.social.members[2].status = 1 | (10 << 4); // tallgrass at 10%, but too far
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &refs, None, Instant::now());
    assert_eq!(f, vec![cmd::select(ALLY), cmd::skill(HEAL, Some(ALLY))]);
    assert!(bot.events.iter().any(|e| e.contains("party support: heal quietbrook (40%)")), "{:?}", bot.events);
}

#[test]
fn heals_itself_only_with_heal_myself_too() {
    let (mut w, refs, mut p) = setup();
    w.me.hp = 300;
    let t0 = Instant::now();
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert!(bot.tick(&w, &refs, None, t0).is_empty());
    p.support.heal.self_too = true;
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::skill(HEAL, Some(ME))]);
    assert!(bot.events.iter().any(|e| e.contains("heal myself (30%)")), "{:?}", bot.events);
}

#[test]
fn alone_without_heal_myself_too_it_waits_for_a_party() {
    let (mut w, refs, p) = setup();
    w.social.members.clear();
    w.social.self_id = None;
    w.me.hp = 100;
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &refs, None, Instant::now()).is_empty());
    assert!(bot.events.iter().any(|e| e == "0s party support: not in a party"), "{:?}", bot.events);
}

#[test]
fn group_heal_first_when_enough_are_low() {
    let (mut w, refs, mut p) = setup();
    p.support.heal.self_too = true;
    p.support.group = HealEntry { id: GROUP_HEAL, group: 692, pct: 60, self_too: false, count: 2 };
    w.me.hp = 500;
    w.social.members[1].status = 5 | (10 << 4);
    let mut bot = Bot::new(p, w.me.pos);
    // No target: the group heal is simply cast.
    assert_eq!(bot.tick(&w, &refs, None, Instant::now()), vec![cmd::skill(GROUP_HEAL, None)]);
    assert!(bot.events.iter().any(|e| e.contains("group heal (2 below 60%)")), "{:?}", bot.events);
}

#[test]
fn mp_heal_after_the_hp_heals() {
    let (mut w, refs, mut p) = setup();
    p.support.mp_heal = HealEntry { id: MP_HEAL, group: 695, pct: 50, self_too: false, count: 2 };
    w.social.members[1].status = 10 | (2 << 4); // quietbrook: full HP, 20% MP
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, Instant::now()), vec![cmd::select(ALLY), cmd::skill(MP_HEAL, Some(ALLY))]);
}

#[test]
fn potions_come_first_then_the_heal_waits_out_the_cast() {
    let (mut w, refs, mut p) = setup();
    p.hp_pct = Some(70);
    p.support.heal.self_too = true;
    w.me.hp = 400;
    w.bag.insert(14, Slot { ref_id: 8, qty: 50, ..Default::default() });
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &refs, None, t0);
    assert!(matches!(f.as_slice(), [(0x75BD, _)]), "{f:?}");
    // The potion answer arrives; the heal goes next.
    w.combat.item_reply = Some((t0 + Duration::from_millis(50), true, 0));
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(200));
    assert_eq!(f, vec![cmd::skill(HEAL, Some(ME))]);
    // Held for the cast (600 ms action: 900 ms in all).
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_millis(700)).is_empty());
}

#[test]
fn a_refused_heal_is_set_aside_for_that_member_only() {
    let (mut w, refs, mut p) = setup();
    p.support.heal.self_too = true;
    w.social.members[1].status = 3 | (10 << 4);
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(ALLY), cmd::skill(HEAL, Some(ALLY))]);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x20));
    w.me.hp = 500;
    // quietbrook is set aside; the character itself is next.
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(1600));
    assert_eq!(f, vec![cmd::skill(HEAL, Some(ME))]);
}

#[test]
fn settings_parse_and_edit_with_bot_lean_limits() {
    let pr = json!({ "party": { "support": { "enabled": true, "range": 25, "heal": { "id": HEAL, "group": 690, "pct": 55, "self": true },
        "group": { "id": 0, "group": 0, "pct": 60, "count": 3 }, "buffs": [{ "id": 1, "group": 2 }] } } });
    let s = SupportSettings::from_profile(&pr);
    assert!(s.enabled);
    assert_eq!(s.range, 25.0);
    assert_eq!(s.heal, HealEntry { id: HEAL, group: 690, pct: 55, self_too: true, count: 2 });
    assert_eq!(s.group.count, 3);
    assert_eq!(s.buffs, 1);
    // Off by default.
    assert!(!SupportSettings::from_profile(&json!({})).enabled);

    let mut p = json!({});
    apply_edits(&mut p, &[
        ("party.support.enabled".into(), json!(true)),
        ("party.support.heal.id".into(), json!(HEAL)),
        ("party.support.heal.group".into(), json!(690)),
        ("party.support.heal.pct".into(), json!(70)),
        ("party.support.heal.self".into(), json!(true)),
        ("party.support.mpGroup.count".into(), json!(4)),
        ("party.support.range".into(), json!(40)),
    ])
    .unwrap();
    assert_eq!(p["party"]["support"]["heal"], json!({ "id": HEAL, "group": 690, "pct": 70, "self": true }));
    for bad in [("party.support.heal.pct", json!(5)), ("party.support.range", json!(100)), ("party.support.group.count", json!(1)), ("party.support.heal.self", json!(1))] {
        assert!(apply_edits(&mut p.clone(), &[(bad.0.into(), bad.1.clone())]).is_err(), "{bad:?}");
    }
}
