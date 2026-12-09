//! Party support heals (support.rs) on a built world.

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    cmd,
    party::Member,
    profile::Profile,
    profile_edit::apply_edits,
    refs::{self, ItemRef, ObjRef, RefView, SkillRef},
    support::{BuffEntry, HealEntry, SupportSettings},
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
    assert_eq!(s.buffs, vec![BuffEntry { id: 1, group: 2, only: vec![] }]);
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

// ── party buffs ────────────────────────────────────────────────────────────

const BLESS: u32 = 10_400;
const BLESS_L2: u32 = 10_401;
const BLESS_GROUP: u32 = 700;
const STAFF_BUFF: u32 = 10_500;
const STAFF_BUFF_GROUP: u32 = 710;
const BOW: u32 = 900;
const PLAYER_REF: u32 = 1907;

fn buff_setup(only: &[&str]) -> (World, RefView, Profile) {
    let (mut w, mut refs, mut p) = setup();
    refs.local.skills.insert(BLESS, SkillRef { group: BLESS_GROUP, level: 1, name: "Bless".into(), target_required: true, targets: 16 | 32, action_ms: 600, mp: 20, duration_ms: 60_000, weapon_kinds: [255, 255], ..Default::default() });
    refs.local.skills.insert(BLESS_L2, SkillRef { group: BLESS_GROUP, level: 2, name: "Bless".into(), target_required: true, targets: 16 | 32, action_ms: 600, mp: 30, duration_ms: 60_000, ..Default::default() });
    refs.local.skills.insert(STAFF_BUFF, SkillRef { group: STAFF_BUFF_GROUP, level: 1, name: "Staff Ward".into(), target_required: true, targets: 16 | 32, action_ms: 600, mp: 20, weapon_kinds: [11, 255], ..Default::default() });
    refs.local.items.insert(BOW, ItemRef { type_flags: 0x2C | (6 << 7) | (6 << 11), name: "Bow".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    w.combat.learned.push(BLESS);
    p.support.buffs = vec![BuffEntry { id: BLESS, group: BLESS_GROUP, only: only.iter().map(|n| n.to_lowercase()).collect() }];
    (w, refs, p)
}

fn on(w: &mut World, gid: u32, token: u32, skill: u32, until: Instant) {
    if gid == ME {
        w.combat.buffs.insert(token, (skill, Some(until)));
    } else {
        w.combat.peer_buffs.entry(gid).or_default().insert(token, (skill, Some(until)));
    }
}

#[test]
fn a_party_buff_goes_to_a_member_without_it_and_not_to_one_out_of_range() {
    let (w, refs, p) = buff_setup(&[]);
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &refs, None, Instant::now());
    assert_eq!(f, vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))]);
    assert!(bot.events.iter().any(|e| e.contains("party buff: Bless on quietbrook")), "{:?}", bot.events);
    assert!(!bot.events.iter().any(|e| e.contains("not cast")), "{:?}", bot.events);
}

#[test]
fn a_member_who_shows_the_buff_is_skipped_at_any_level_of_its_group() {
    let (mut w, refs, p) = buff_setup(&[]);
    let t0 = Instant::now();
    // quietbrook wears level 2 of the group; the character itself has none and comes next.
    on(&mut w, ALLY, 5, BLESS_L2, t0 + Duration::from_secs(50));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::skill(BLESS, Some(ME))]);
    assert!(bot.events.iter().any(|e| e.contains("party buff: Bless on myself")), "{:?}", bot.events);
    // Everyone shows it: nothing to cast.
    on(&mut w, ME, 6, BLESS, t0 + Duration::from_secs(50));
    let mut bot = Bot::new(bot.profile.clone(), w.me.pos);
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(1)).is_empty());
}

#[test]
fn an_unrelated_effect_whose_skill_id_is_the_buffs_group_number_is_not_the_buff() {
    let (mut w, mut refs, p) = buff_setup(&["quietbrook"]);
    let t0 = Instant::now();
    // Another skill (group 31) whose id happens to be Bless's group number.
    refs.local.skills.insert(BLESS_GROUP, SkillRef { group: 31, level: 1, name: "Other".into(), duration_ms: 60_000, ..Default::default() });
    on(&mut w, ALLY, 5, BLESS_GROUP, t0 + Duration::from_secs(50));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))]);
}

#[test]
fn only_names_limit_the_buff_and_the_character_goes_last() {
    // Names are matched exactly, ignoring case; the character is not on the list.
    let (mut w, refs, p) = buff_setup(&["QuietBrook"]);
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))]);
    on(&mut w, ALLY, 5, BLESS, t0 + Duration::from_secs(60));
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(2)).is_empty(), "the character is not listed");
    // A part of a name is not a name.
    let (w, refs, p) = buff_setup(&["quiet"]);
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &refs, None, t0).is_empty());
}

#[test]
fn everyone_gets_it_with_the_character_last() {
    let (mut w, refs, p) = buff_setup(&[]);
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))]);
    // The cast has not shown yet, but it is not repeated at once: the next one is the character.
    assert_eq!(bot.tick(&w, &refs, None, t0 + Duration::from_millis(1600)), vec![cmd::skill(BLESS, Some(ME))]);
    on(&mut w, ALLY, 5, BLESS, t0 + Duration::from_secs(60));
    on(&mut w, ME, 6, BLESS, t0 + Duration::from_secs(60));
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(4)).is_empty());
}

#[test]
fn heals_come_before_buffs() {
    let (mut w, refs, mut p) = buff_setup(&[]);
    p.support.heal.self_too = true;
    w.social.members[1].status = 3 | (10 << 4);
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, Instant::now()), vec![cmd::select(ALLY), cmd::skill(HEAL, Some(ALLY))]);
}

#[test]
fn two_misses_in_a_row_make_the_buff_wait_a_minute_on_that_member_only() {
    let (mut w, refs, p) = buff_setup(&[]);
    let t0 = Instant::now();
    let secs = |s: u64| t0 + Duration::from_secs(s);
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))]);
    // Not shown after 6 s: one miss, tried again.
    assert_eq!(bot.tick(&w, &refs, None, secs(7)).last(), Some(&cmd::skill(BLESS, Some(ALLY))));
    // A second miss: quietbrook waits, the character is next.
    assert_eq!(bot.tick(&w, &refs, None, secs(14)), vec![cmd::skill(BLESS, Some(ME))]);
    on(&mut w, ME, 6, BLESS, secs(5000));
    assert!(bot.tick(&w, &refs, None, secs(30)).is_empty(), "still waiting");
    assert!(bot.tick(&w, &refs, None, secs(60)).is_empty(), "still waiting");
    // After the minute it is tried again.
    assert_eq!(bot.tick(&w, &refs, None, secs(76)).last(), Some(&cmd::skill(BLESS, Some(ALLY))));
}

#[test]
fn a_cast_that_shows_is_no_miss() {
    let (mut w, refs, p) = buff_setup(&["quietbrook"]);
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    for round in 0..4u64 {
        let t = t0 + Duration::from_secs(round * 20);
        assert_eq!(bot.tick(&w, &refs, None, t), vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))], "round {round}");
        // It shows, then wears off.
        on(&mut w, ALLY, 5, BLESS, t + Duration::from_secs(10));
        assert!(bot.tick(&w, &refs, None, t + Duration::from_secs(3)).is_empty());
        w.combat.peer_buffs.clear();
    }
}

#[test]
fn a_buff_that_does_not_stack_leaves_that_member_alone_until_their_buffs_change() {
    let (mut w, refs, p) = buff_setup(&[]);
    let t0 = Instant::now();
    let secs = |s: u64| t0 + Duration::from_secs(s);
    on(&mut w, ALLY, 5, 31_000, secs(9000)); // some other buff on quietbrook
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(ALLY), cmd::skill(BLESS, Some(ALLY))]);
    // The game refuses: 0x0c.
    w.combat.last_cast_refusal = Some((secs(0) + Duration::from_millis(100), 0x0C));
    // The refusal is not held against the others: the character is next, and the skill as a whole is not held back.
    assert_eq!(bot.tick(&w, &refs, None, secs(2)), vec![cmd::skill(BLESS, Some(ME))]);
    on(&mut w, ME, 6, BLESS, secs(9000));
    assert!(bot.tick(&w, &refs, None, secs(600)).is_empty(), "quietbrook is left alone: {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("do not stack")), "{:?}", bot.events);
    // Their buffs change: tried again.
    on(&mut w, ALLY, 8, 31_001, secs(9000));
    assert_eq!(bot.tick(&w, &refs, None, secs(601)).last(), Some(&cmd::skill(BLESS, Some(ALLY))));
}

#[test]
fn a_buff_that_needs_another_weapon_is_not_cast_and_said_once() {
    let (mut w, refs, mut p) = buff_setup(&[]);
    w.combat.learned.push(STAFF_BUFF);
    p.support.buffs = vec![BuffEntry { id: STAFF_BUFF, group: STAFF_BUFF_GROUP, only: vec![] }];
    // A bow is worn; the buff needs a staff (kind 11).
    w.bag.insert(6, Slot { ref_id: BOW, qty: 1, ..Default::default() });
    let t0 = Instant::now();
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &refs, None, t0).is_empty());
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(5)).is_empty());
    let told = bot.events.iter().filter(|e| e.contains("party buff: Staff Ward needs a") && e.contains("not cast")).count();
    assert_eq!(told, 1, "{:?}", bot.events);
    // A buff that does not care about the weapon still goes.
    bot.profile.support.buffs.push(BuffEntry { id: BLESS, group: BLESS_GROUP, only: vec![] });
    assert_eq!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(10)).last(), Some(&cmd::skill(BLESS, Some(ALLY))));
}

#[test]
fn buffs_alone_do_not_stop_the_party_note_for_a_character_without_a_party() {
    let (mut w, refs, p) = buff_setup(&[]);
    w.social.members.clear();
    w.social.self_id = None;
    let mut bot = Bot::new(p, w.me.pos);
    // The character itself is the only one: it is buffed.
    assert_eq!(bot.tick(&w, &refs, None, Instant::now()), vec![cmd::skill(BLESS, Some(ME))]);
}

// ── what the world knows of other players' buffs ───────────────────────────

fn le(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn buff_add(gid: u32, skill: u32, token: u32) -> Vec<u8> {
    [le(gid), le(skill), le(token)].concat()
}

fn buff_end(tokens: &[u32]) -> Vec<u8> {
    let mut v = vec![tokens.len() as u8];
    v.extend(tokens.iter().flat_map(|t| le(*t)));
    v
}

#[test]
fn the_world_follows_buffs_added_to_and_ended_on_another_player() {
    let (mut w, refs, _) = buff_setup(&[]);
    // A death told by 0x3122 (channel 0, value 2) clears them too.
    w.apply(0xB419, &buff_add(ALLY, BLESS, 70), &refs);
    assert!(w.buffs_of(ALLY).is_some());
    w.apply(0x3122, &[le(ALLY).to_vec(), vec![0, 2]].concat(), &refs);
    assert!(w.buffs_of(ALLY).is_none(), "a dead player shows nothing");
    w.ents.insert(ALLY, player("quietbrook", 1050.0));
    w.apply(0xB419, &buff_add(ALLY, BLESS, 77), &refs);
    w.apply(0xB419, &buff_add(ALLY, 31_000, 78), &refs);
    w.apply(0xB419, &buff_add(ME, BLESS, 79), &refs);
    // Someone not in view is not followed.
    w.apply(0xB419, &buff_add(999_999, BLESS, 80), &refs);
    let ally = w.buffs_of(ALLY).expect("quietbrook's buffs");
    assert_eq!(ally.len(), 2);
    let (skill, until) = ally[&77];
    assert_eq!(skill, BLESS);
    assert!(until.is_some(), "the end comes from the skill's duration");
    assert!(w.buffs_of(999_999).is_none());
    assert!(w.combat.buffs.contains_key(&79), "the character's own buffs are kept as before");
    assert!(!w.buffs_of(ALLY).unwrap().contains_key(&79));
    // One ends, by token.
    w.apply(0xB6A0, &buff_end(&[77]), &refs);
    let ally = w.buffs_of(ALLY).unwrap();
    assert_eq!(ally.keys().copied().collect::<Vec<_>>(), vec![78]);
    // The player leaves view: nothing is kept.
    w.apply(0x36AB, &le(ALLY), &refs);
    assert!(w.buffs_of(ALLY).is_none());
    // Back in view (the row says nothing of buffs here): assumed unbuffed. Death clears too.
    w.ents.insert(ALLY, player("quietbrook", 1050.0));
    w.apply(0xB419, &buff_add(ALLY, BLESS, 81), &refs);
    assert!(w.buffs_of(ALLY).is_some());
    // VITALS: gid, flags, mask (hp only), hp 0.
    let v = [le(ALLY).to_vec(), 0u16.to_le_bytes().to_vec(), vec![1], le(0).to_vec()].concat();
    w.apply(0x33A6, &v, &refs);
    assert!(w.buffs_of(ALLY).is_none(), "a dead player shows nothing");
}

/// A player's spawn row (0x30D7) with these (skill, token) effects.
fn player_row(gid: u32, name: &str, skills: &[(u32, u32)]) -> Vec<u8> {
    let mut v = vec![];
    v.extend(le(PLAYER_REF));
    v.extend([0, 0]); // body shape, visual flags
    v.extend([0, 0, 0, 0]); // no worn items, no avatar items
    v.push(0); // no skin
    v.extend(le(gid));
    v.extend(0u16.to_le_bytes());
    v.extend([1000f32, 0.0, 450.0].iter().flat_map(|f| f.to_le_bytes()));
    v.extend(0u16.to_le_bytes()); // heading
    v.extend([0, 0, 0, 0, 0]); // not moving
    v.extend([1, 0, 0]); // life, two bytes
    v.extend([0u8; 12]);
    v.push(skills.len() as u8);
    for (id, token) in skills {
        v.extend(le(*id));
        v.extend(le(*token));
    }
    v.extend((name.len() as u16).to_le_bytes());
    v.extend(name.bytes());
    v.extend([0u8; 8]); // job type, grade, pvp, ride, 1 byte, then 1 byte, title mode, 1 byte
    v.extend(0u16.to_le_bytes()); // guild
    v.extend(le(0));
    v.extend(0u16.to_le_bytes());
    v.extend([0u8; 12]);
    v.push(0);
    v.extend([0, 0, 0]); // two bytes, the appear byte
    v
}

#[test]
fn a_players_spawn_row_carries_the_buffs_it_wears() {
    let (mut w, mut refs, _) = buff_setup(&[]);
    refs.local.objs.insert(PLAYER_REF, ObjRef { kind: "player".into(), tid_word: 0, name: "player".into(), level: 1 });
    refs.local.skills.get_mut(&BLESS).unwrap().token = true;
    w.ents.clear();
    w.apply(0x30D7, &player_row(ALLY, "quietbrook", &[(BLESS, 55)]), &refs);
    assert_eq!(w.ents.get(&ALLY).and_then(|e| e.name.as_deref()), Some("quietbrook"), "{:?}", w.last_errors);
    let worn = w.buffs_of(ALLY).expect("the row's buffs");
    assert_eq!(worn[&55].0, BLESS);
    // The same player spawning again without it: replaced.
    w.apply(0x30D7, &player_row(ALLY, "quietbrook", &[]), &refs);
    assert!(w.buffs_of(ALLY).is_none());
}
