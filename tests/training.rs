//! Leveling's build (training.rs): INT points, the mastery order, skills by tier, and the rotation
//! and buffs that follow; and the bot sending them one at a time with confirmation.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use nix_native::{
    bot::Bot,
    cmd,
    profile::Profile,
    refs::{self, family, RefView, SkillRef},
    training::{self, Catalog, Have, Train, NUKER},
    wire::Pos,
    world::World,
};

const BICHEON_SMASH_1: u32 = 1;
const CHUNDUNG_A_1: u32 = 116;
const STORM_A_1: u32 = 121;
const STORM_A_2: u32 = 122;
const GWANTONG_A_1: u32 = 200;
const WALL: u32 = 300; // a blocked group (Cold Bingbyeok 246)
const RES_A_1: u32 = 310; // Water Resurrection (group 299)
const RES_B_1: u32 = 311; // needs A 2 here (A 6 in the game)
const RES_C_1: u32 = 312; // needs B 1
const RES_A_2: u32 = 313;

fn sk(group: u32, level: u32, name: &str, mastery: (u32, u32), attack: bool, sp: u32) -> SkillRef {
    SkillRef {
        group,
        level,
        name: name.into(),
        target_required: attack,
        targets: if attack { 4 } else { 1 },
        masteries: [mastery, (0, 0)],
        sp_cost: sp,
        trainable: true,
        duration_ms: if attack { 0 } else { 60_000 },
        ..Default::default()
    }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    let s = &mut r.local.skills;
    s.insert(BICHEON_SMASH_1, sk(1, 1, "SKILL_CH_SWORD_SMASH_A_01", (257, 1), true, 10));
    s.insert(CHUNDUNG_A_1, sk(263, 1, "SKILL_CH_LIGHTNING_CHUNDUNG_A_01", (274, 17), true, 100));
    s.insert(STORM_A_1, sk(268, 1, "SKILL_CH_LIGHTNING_STORM_A_01", (274, 30), true, 200));
    s.insert(STORM_A_2, sk(268, 2, "SKILL_CH_LIGHTNING_STORM_A_02", (274, 31), true, 300));
    s.insert(GWANTONG_A_1, sk(264, 1, "SKILL_CH_LIGHTNING_GWANTONG_A_01", (274, 8), false, 50));
    s.insert(WALL, sk(246, 1, "SKILL_CH_COLD_BINGBYEOK_A_01", (273, 1), false, 1));
    let mut res = sk(299, 1, "SKILL_CH_WATER_RESURRECTION_A_01", (276, 17), false, 40);
    res.target_required = true;
    res.targets = 128;
    s.insert(RES_A_1, res.clone());
    let mut a2 = res.clone();
    (a2.level, a2.name) = (2, "SKILL_CH_WATER_RESURRECTION_A_02".into());
    s.insert(RES_A_2, a2);
    let mut b1 = res.clone();
    (b1.group, b1.name, b1.masteries, b1.prerequisites) = (300, "SKILL_CH_WATER_RESURRECTION_B_01".into(), [(276, 37), (0, 0)], [(299, 2), (0, 0), (0, 0)]);
    s.insert(RES_B_1, b1);
    let mut c1 = res;
    (c1.group, c1.name, c1.masteries, c1.prerequisites) = (301, "SKILL_CH_WATER_RESURRECTION_C_01".into(), [(276, 57), (0, 0)], [(300, 1), (0, 0), (0, 0)]);
    s.insert(RES_C_1, c1);
    r
}

fn have<'a>(level: u32, sp: u32, masteries: &'a BTreeMap<u32, u32>, learned: &[u32], refs: &RefView) -> Have<'a> {
    Have { level, sp, stat_points: 0, strength: 20, intellect: 60, masteries, mastery_total: 300, learned: Have::learned_levels(learned, refs) }
}

#[test]
fn families_and_tiers_from_codenames() {
    assert_eq!(family("SKILL_CH_LIGHTNING_STORM_D_01"), ("CH_LIGHTNING_STORM".to_string(), Some('D')));
    assert_eq!(family("SN_SKILL_CH_FIRE_GIGONGSUL_E"), ("CH_FIRE_GIGONGSUL".to_string(), Some('E')));
    assert_eq!(family("SKILL_CH_WATER_HARMONY_A_12"), ("CH_WATER_HARMONY".to_string(), Some('A')));
    assert_eq!(training::mastery_cost(0), Some(0));
    assert_eq!((training::mastery_cost(1), training::mastery_cost(30), training::mastery_cost(60)), (Some(1), Some(144), Some(726)));
}

#[test]
fn stat_points_first_then_bicheon_to_30_then_lightning() {
    let r = refs();
    let cat = Catalog::new(&r);
    let none = |_: Train| false;
    let m: BTreeMap<u32, u32> = [(257, 0), (273, 0), (274, 0), (275, 0), (276, 0)].into();
    let mut h = have(5, 100, &m, &[], &r);
    h.stat_points = 3;
    assert_eq!(training::next(&NUKER, &cat, &r, &h, &none), Some(Train::StatInt));
    h.stat_points = 0;
    assert_eq!(training::next(&NUKER, &cat, &r, &h, &none), Some(Train::Mastery(257)));
    // Bicheon at the character level: Lightning next.
    let m: BTreeMap<u32, u32> = [(257, 5), (273, 0), (274, 0), (275, 0), (276, 0)].into();
    assert_eq!(training::next(&NUKER, &cat, &r, &have(5, 100, &m, &[], &r), &none), Some(Train::Mastery(274)));
    // Bicheon stops at 30, whatever the level.
    let m: BTreeMap<u32, u32> = [(257, 30), (273, 0), (274, 40), (275, 40), (276, 40)].into();
    assert_eq!(training::next(&NUKER, &cat, &r, &have(60, 100_000, &m, &[], &r), &none), Some(Train::Mastery(274)));
    // A new character (all at 0, level 1): the free first levels go to Bicheon, Lightning, Fire and
    // Force, never Cold (its level would come out of Force's 90).
    let mut m: BTreeMap<u32, u32> = [(257, 0), (273, 0), (274, 0), (275, 0), (276, 0)].into();
    let mut order = vec![];
    while let Some(Train::Mastery(id)) = training::next(&NUKER, &cat, &r, &have(1, 0, &m, &[], &r), &none) {
        *m.get_mut(&id).unwrap() += 1;
        order.push(id);
    }
    assert_eq!(order, vec![257, 274, 275, 276]);
    // The total allowance: 300 reached, no more masteries.
    let m: BTreeMap<u32, u32> = [(257, 30), (273, 0), (274, 90), (275, 90), (276, 90)].into();
    let t = training::next(&NUKER, &cat, &r, &have(90, 100_000, &m, &[], &r), &none);
    assert!(!matches!(t, Some(Train::Mastery(_))), "{t:?}");
}

#[test]
fn skills_follow_the_masteries_and_the_rotation_moves_on() {
    let r = refs();
    let cat = Catalog::new(&r);
    let none = |_: Train| false;
    // Lightning 8, Bicheon 8, all masteries at the level: the Gwantong buff and Bicheon's attack.
    let m: BTreeMap<u32, u32> = [(257, 8), (273, 8), (274, 8), (275, 8), (276, 8)].into();
    assert_eq!(training::next(&NUKER, &cat, &r, &have(8, 1000, &m, &[], &r), &none), Some(Train::Learn(GWANTONG_A_1)));
    let h = have(8, 1000, &m, &[GWANTONG_A_1], &r);
    assert_eq!(training::next(&NUKER, &cat, &r, &h, &none), Some(Train::Learn(BICHEON_SMASH_1)));
    let (rot, buffs) = training::skills_in_use(&NUKER, &cat, &r, &have(8, 0, &m, &[GWANTONG_A_1, BICHEON_SMASH_1], &r));
    assert_eq!(rot, vec![(BICHEON_SMASH_1, 1)], "Bicheon until a nuker attack");
    assert_eq!(buffs, vec![(GWANTONG_A_1, 264)]);
    // Lightning 17: Chundung, which replaces Bicheon in the rotation.
    let m: BTreeMap<u32, u32> = [(257, 17), (273, 17), (274, 17), (275, 17), (276, 17)].into();
    assert_eq!(training::next(&NUKER, &cat, &r, &have(17, 1000, &m, &[GWANTONG_A_1, BICHEON_SMASH_1], &r), &none), Some(Train::Learn(CHUNDUNG_A_1)));
    let (rot, _) = training::skills_in_use(&NUKER, &cat, &r, &have(17, 0, &m, &[GWANTONG_A_1, BICHEON_SMASH_1, CHUNDUNG_A_1], &r));
    assert_eq!(rot, vec![(CHUNDUNG_A_1, 263)]);
    // Lightning 31: Storm, then its level 2; Chundung leaves the rotation. A wall is never learned.
    let m: BTreeMap<u32, u32> = [(257, 30), (273, 31), (274, 31), (275, 31), (276, 31)].into();
    let learned = [GWANTONG_A_1, BICHEON_SMASH_1, CHUNDUNG_A_1];
    assert_eq!(training::next(&NUKER, &cat, &r, &have(31, 1000, &m, &learned, &r), &none), Some(Train::Learn(STORM_A_1)));
    let learned = [GWANTONG_A_1, BICHEON_SMASH_1, CHUNDUNG_A_1, STORM_A_1];
    assert_eq!(training::next(&NUKER, &cat, &r, &have(31, 1000, &m, &learned, &r), &none), Some(Train::Learn(STORM_A_2)));
    let (rot, _) = training::skills_in_use(&NUKER, &cat, &r, &have(31, 0, &m, &learned, &r));
    assert_eq!(rot, vec![(STORM_A_1, 268)]);
    // Not enough SP for anything: nothing.
    assert_eq!(training::next(&NUKER, &cat, &r, &have(31, 0, &m, &learned, &r), &none), None);
}

#[test]
fn the_bot_sends_one_request_and_waits_for_it() {
    // The bot saves its rotation to the profile: a temporary folder, never the player's.
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("training-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the only test in this binary that reads the environment.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
    let r = refs();
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.name = "Velmarin".into();
    w.me.level = 5;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.mp = 100;
    w.me.max_mp = 100;
    w.me.sp = 100;
    w.me.stat_points = 1;
    w.me.pos = Pos { region: 25000, x: 969.0, y: 0.0, z: 1369.0 };
    w.me.masteries = [(257, 0), (273, 0), (274, 0), (275, 0), (276, 0)].into();
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.leveling.on = true;
    p.leveling.spots = false;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert!(bot.tick(&w, &r, None, t0).contains(&cmd::stat_int()));
    // Unconfirmed: nothing else goes out meanwhile.
    assert!(!bot.tick(&w, &r, None, t0 + Duration::from_millis(600)).iter().any(|f| [0x7552, 0x7165, 0x72CB].contains(&f.0)));
    // The point is spent: the next request is Bicheon.
    w.me.stat_points = 0;
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(2200));
    assert!(f.contains(&cmd::raise_mastery(257)), "{f:?}");
    // Refused (0xB165 [02][02] not enough SP): set aside for a minute; Lightning is tried instead.
    w.combat.train_refusal = Some((t0 + Duration::from_millis(2300), 0xB165, 2));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(4000));
    assert!(f.contains(&cmd::raise_mastery(274)), "{f:?}");
    assert!(bot.events.iter().any(|e| e.contains("Mastery(257)") && e.contains("set aside")), "{:?}", bot.events);
}

#[test]
fn the_lightning_imbue_is_learned_and_used() {
    const IMBUE_A: u32 = 107;
    let mut r = refs();
    r.local.skills.insert(IMBUE_A, sk(254, 1, "SKILL_CH_LIGHTNING_GIGONGTA_A_01", (274, 5), false, 20));
    let cat = Catalog::new(&r);
    let none = |_: Train| false;
    let m: BTreeMap<u32, u32> = [(257, 5), (273, 0), (274, 5), (275, 5), (276, 5)].into();
    assert_eq!(training::next(&NUKER, &cat, &r, &have(5, 1000, &m, &[], &r), &none), Some(Train::Learn(IMBUE_A)));
    assert_eq!(training::imbue_in_use(&NUKER, &cat, &have(5, 0, &m, &[IMBUE_A], &r)), Some((IMBUE_A, 254)));
}

#[test]
fn resurrection_is_learned_after_the_buffs_and_never_cast_by_the_rotation() {
    let r = refs();
    let cat = Catalog::new(&r);
    // Masteries set aside here: the skills alone.
    let none = |t: Train| matches!(t, Train::Mastery(_));
    let m: BTreeMap<u32, u32> = [(257, 30), (273, 0), (274, 31), (275, 0), (276, 17)].into();
    // The attacks and Gwantong first.
    let h = have(40, 10_000, &m, &[], &r);
    assert_eq!(training::next(&NUKER, &cat, &r, &h, &none), Some(Train::Learn(STORM_A_1)));
    let learned = [STORM_A_1, STORM_A_2, CHUNDUNG_A_1, GWANTONG_A_1];
    let h = have(40, 10_000, &m, &learned, &r);
    assert_eq!(training::next(&NUKER, &cat, &r, &h, &none), Some(Train::Learn(RES_A_1)));
    // Learned, it is in neither the rotation nor the buffs.
    let learned = [STORM_A_1, STORM_A_2, CHUNDUNG_A_1, GWANTONG_A_1, RES_A_1];
    let (rotation, buffs) = training::skills_in_use(&NUKER, &cat, &r, &have(40, 10_000, &m, &learned, &r));
    assert!(rotation.iter().chain(buffs.iter()).all(|(id, _)| *id != RES_A_1));
}

#[test]
fn a_high_resurrection_tier_learns_its_whole_prerequisite_chain_first() {
    let r = refs();
    let cat = Catalog::new(&r);
    let none = |t: Train| matches!(t, Train::Mastery(_));
    // Force 60 opens C, which needs B 1, which needs A 2: A first, level by level.
    let m: BTreeMap<u32, u32> = [(257, 30), (273, 0), (274, 31), (275, 0), (276, 60)].into();
    let base = [STORM_A_1, STORM_A_2, CHUNDUNG_A_1, GWANTONG_A_1];
    let next = |learned: &[u32]| {
        let all: Vec<u32> = base.iter().chain(learned).copied().collect();
        training::next(&NUKER, &cat, &r, &have(60, 10_000, &m, &all, &r), &none)
    };
    assert_eq!(next(&[]), Some(Train::Learn(RES_A_1)));
    assert_eq!(next(&[RES_A_1]), Some(Train::Learn(RES_A_2)));
    assert_eq!(next(&[RES_A_1, RES_A_2]), Some(Train::Learn(RES_B_1)));
    assert_eq!(next(&[RES_A_1, RES_A_2, RES_B_1]), Some(Train::Learn(RES_C_1)));
}
