//! SPEC 4: who hit whom, read from 0xB245 (and the B505 releases that look the caster up by token).

use nix_native::{
    party::Member,
    refs::{self, RefView, SkillRef},
    wire::Pos,
    world::{cooldown_key, Entity, Kind, World},
};

const ME: u32 = 100_003;
const MOB: u32 = 400_001;
const MOB2: u32 = 400_002;
const MATE: u32 = 200_001;
const STRANGER: u32 = 200_002;
const NUKE: u32 = 8769;
const SELF_BUFF: u32 = 10376;

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("new-hits-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same values.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        std::env::set_var("LOCALAPPDATA", &dir);
    }
}

fn ent(kind: Kind, name: Option<&str>, x: f32) -> Entity {
    Entity {
        ref_id: 1933,
        kind,
        pos: Pos { region: 25256, x, y: 0.0, z: 450.0 },
        name: name.map(Into::into),
        hp: Some(100),
        dead: false,
        rarity: 0,
        aux: 0,
        attack_flags: 0x10,
        gold: 0,
        owner: None,
        owner_gid: None,
    }
}

fn setup() -> (World, RefView) {
    temp_data();
    let mut r = RefView::new(refs::empty());
    r.local.skills.insert(NUKE, SkillRef { group: 527, level: 3, name: "Nuke".into(), target_required: true, cooldown_ms: 4000, ..Default::default() });
    r.local.skills.insert(SELF_BUFF, SkillRef { group: 672, level: 1, name: "Guard".into(), duration_ms: 60_000, ..Default::default() });
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "Self".into();
    w.ents.insert(MOB, ent(Kind::Monster, None, 1050.0));
    w.ents.insert(MOB2, ent(Kind::Monster, None, 1100.0));
    w.ents.insert(MATE, ent(Kind::Player, Some("Mate"), 1020.0));
    w.ents.insert(STRANGER, ent(Kind::Player, Some("Stranger"), 1120.0));
    w.social.members.push(Member { id: 77, name: "Mate".into(), ..Default::default() });
    (w, r)
}

/// 0xB245 [1][kind][skill][caster][token][target][flags], with a targets block of one plain impact
/// per hit target (fatal ones flagged 0x80) when `hits` is not empty.
fn cast(skill: u32, caster: u32, token: u32, target: u32, hits: &[(u32, bool)]) -> Vec<u8> {
    let mut p = vec![1, 0];
    for v in [skill, caster, token, target] {
        p.extend(v.to_le_bytes());
    }
    if hits.is_empty() {
        p.push(0);
        return p;
    }
    p.extend([1, 1, hits.len() as u8]);
    for (g, fatal) in hits {
        p.extend(g.to_le_bytes());
        p.push(if *fatal { 0x80 } else { 0 });
        p.extend([0; 8]);
    }
    p
}

#[test]
fn an_own_accepted_cast_with_a_result_on_a_monster() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(NUKE, ME, 11, MOB, &[(MOB, false)]), &r);
    assert!(w.combat.my_hits.contains_key(&MOB));
    assert!(w.combat.my_cast_result.is_some());
    assert_eq!(w.combat.my_cast, Some(11));
    assert_eq!(w.combat.last_cast_accept.map(|a| a.1), Some(NUKE));
    assert!(w.combat.ready_at.contains_key(&cooldown_key(&r, NUKE)), "the cooldown starts");
    assert_eq!(w.combat.cast_tokens.get(&11), Some(&ME));
    assert!(w.combat.attackers.is_empty() && w.combat.others_hits.is_empty());
}

#[test]
fn an_own_cast_without_a_result_is_no_result() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(NUKE, ME, 12, MOB, &[]), &r);
    assert!(w.combat.my_hits.contains_key(&MOB));
    assert!(w.combat.my_cast_result.is_none());
}

#[test]
fn an_own_cast_on_oneself_is_an_accept_only() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(SELF_BUFF, ME, 13, ME, &[]), &r);
    assert_eq!(w.combat.last_cast_accept.map(|a| a.1), Some(SELF_BUFF));
    assert!(w.combat.my_hits.is_empty());
    assert!(w.combat.my_cast.is_none() && w.combat.my_cast_result.is_none());
    assert!(w.combat.ready_at.is_empty(), "no cooldown to start");
}

#[test]
fn a_strangers_area_skill_counts_on_every_monster_and_a_members_on_none() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(NUKE, MATE, 21, MOB, &[(MOB, false), (MOB2, false)]), &r);
    assert!(w.combat.others_hits.is_empty(), "{:?}", w.combat.others_hits);
    assert!(w.combat.party_hit.is_some());
    assert!(w.combat.my_hits.is_empty());
    w.apply(0xB245, &cast(NUKE, STRANGER, 22, MOB2, &[(MOB2, false), (MOB, false)]), &r);
    assert!(w.combat.others_hits.contains_key(&MOB) && w.combat.others_hits.contains_key(&MOB2));
    assert!(w.combat.last_cast_accept.is_none(), "not ours");
}

#[test]
fn a_monster_casting_at_us_attacks_a_player_does_not() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(NUKE, STRANGER, 31, ME, &[(ME, false)]), &r);
    assert!(w.combat.attackers.is_empty());
    w.apply(0xB245, &cast(NUKE, MOB, 32, ME, &[]), &r);
    assert!(w.combat.attackers.contains_key(&MOB));
    // An area hit of a monster's that lands on us is an attack too.
    w.apply(0xB245, &cast(NUKE, MOB2, 33, MATE, &[(MATE, false), (ME, false)]), &r);
    assert!(w.combat.attackers.contains_key(&MOB2));
}

#[test]
fn fatal_hits_kill_once_and_only_ours_count() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(NUKE, ME, 41, MOB, &[(MOB, true)]), &r);
    w.apply(0xB245, &cast(NUKE, ME, 42, MOB, &[(MOB, true)]), &r);
    assert!(w.ents[&MOB].dead);
    assert_eq!(w.combat.kills, 1);
    w.apply(0xB245, &cast(NUKE, STRANGER, 43, MOB2, &[(MOB2, true)]), &r);
    assert!(w.ents[&MOB2].dead);
    assert_eq!(w.combat.kills, 1);
}

#[test]
fn an_unknown_caster_attributes_nothing_but_still_kills() {
    let (mut w, r) = setup();
    // 0xB505 stage release [1][u32 token][u32 target][u8 flags][block]: token 99 was never seen.
    let mut p = vec![1];
    p.extend(99u32.to_le_bytes());
    p.extend(MOB.to_le_bytes());
    p.extend([1, 1, 1]);
    p.extend(MOB.to_le_bytes());
    p.push(0x80);
    p.extend([0; 8]);
    w.apply(0xB505, &p, &r);
    assert!(w.ents[&MOB].dead);
    assert_eq!(w.combat.kills, 0);
    assert!(w.combat.my_hits.is_empty() && w.combat.others_hits.is_empty());
    // A release of our own cast's token is ours.
    w.apply(0xB245, &cast(NUKE, ME, 50, MOB2, &[]), &r);
    let mut p = vec![1];
    p.extend(50u32.to_le_bytes());
    p.extend(MOB2.to_le_bytes());
    p.extend([1, 1, 1]);
    p.extend(MOB2.to_le_bytes());
    p.push(0x80);
    p.extend([0; 8]);
    w.apply(0xB505, &p, &r);
    assert_eq!(w.combat.kills, 1);
}

#[test]
fn a_refusal_is_kept_with_its_code_and_short_packets_are_ignored() {
    let (mut w, r) = setup();
    w.apply(0xB245, &[2, 0x10], &r);
    assert_eq!(w.combat.last_cast_refusal.map(|x| x.1), Some(0x10));
    w.combat.last_cast_refusal = None;
    w.apply(0xB245, &[1, 0, 1, 2, 3, 4, 5, 6, 7, 8], &r);
    assert!(w.combat.last_cast_refusal.is_none() && w.combat.last_cast_accept.is_none());
    assert!(w.combat.cast_tokens.is_empty());
    assert!(w.last_errors.is_empty(), "{:?}", w.last_errors);
}

#[test]
fn a_hundred_thousand_casts_keep_memory_small() {
    let (mut w, r) = setup();
    for i in 0..100_000u32 {
        // Many casters and targets: monsters come and go.
        let mob = 500_000 + i;
        w.apply(0xB245, &cast(NUKE, STRANGER, i, mob, &[]), &r);
        w.apply(0xB245, &cast(NUKE, ME, i.wrapping_mul(2_654_435_761), mob, &[]), &r);
    }
    assert!(w.combat.cast_tokens.len() <= 2048, "{}", w.combat.cast_tokens.len());
    assert!(w.combat.others_hits.len() <= 2048, "{}", w.combat.others_hits.len());
    assert!(w.combat.my_hits.len() <= 2048, "{}", w.combat.my_hits.len());
    // The latest cast is still known.
    assert_eq!(w.combat.cast_tokens.get(&99_999), Some(&STRANGER));
}

#[test]
fn a_party_hit_is_on_a_monster_only() {
    let (mut w, r) = setup();
    w.apply(0xB245, &cast(NUKE, MATE, 61, STRANGER, &[(STRANGER, false)]), &r);
    w.apply(0xB245, &cast(NUKE, MATE, 62, ME, &[(ME, false)]), &r);
    w.apply(0xB245, &cast(NUKE, MATE, 63, MATE, &[]), &r);
    assert!(w.combat.party_hit.is_none());
    assert!(w.combat.others_hits.is_empty() && w.combat.attackers.is_empty());
    w.apply(0xB245, &cast(NUKE, MATE, 64, MOB, &[]), &r);
    assert!(w.combat.party_hit.is_some());
}

#[test]
fn only_a_monster_is_an_attacker() {
    let (mut w, r) = setup();
    const NPC: u32 = 300_001;
    const PET: u32 = 300_002;
    w.ents.insert(NPC, ent(Kind::Npc, None, 1010.0));
    w.ents.insert(PET, ent(Kind::Cos, None, 1010.0));
    for (i, caster) in [NPC, PET, 999_999].into_iter().enumerate() {
        w.apply(0xB245, &cast(NUKE, caster, 70 + i as u32, ME, &[(ME, false)]), &r);
    }
    assert!(w.combat.attackers.is_empty(), "{:?}", w.combat.attackers);
    w.apply(0xB245, &cast(NUKE, MOB, 80, ME, &[]), &r);
    assert_eq!(w.combat.attackers.keys().copied().collect::<Vec<_>>(), vec![MOB]);
}

#[test]
fn a_full_token_table_keeps_the_latest_casts() {
    let (mut w, r) = setup();
    // Filled with tokens in no order (and a stranger's casts), then the server's running count.
    for i in 0..2000u32 {
        w.apply(0xB245, &cast(NUKE, STRANGER, i.wrapping_mul(2_654_435_761), MOB, &[]), &r);
    }
    for token in 10_000..13_000u32 {
        w.apply(0xB245, &cast(NUKE, ME, token, MOB2, &[]), &r);
    }
    assert!(w.combat.cast_tokens.len() <= 1024, "{}", w.combat.cast_tokens.len());
    for token in 12_900..13_000u32 {
        assert_eq!(w.combat.cast_tokens.get(&token), Some(&ME), "{token}");
    }
    assert!(w.combat.cast_tokens.get(&10_000).is_none());
    // A stage release of a recent cast is still ours: its fatal hit counts as our kill.
    let mut p = vec![1];
    p.extend(12_990u32.to_le_bytes());
    p.extend(MOB2.to_le_bytes());
    p.extend([1, 1, 1]);
    p.extend(MOB2.to_le_bytes());
    p.push(0x80);
    p.extend([0; 8]);
    w.apply(0xB505, &p, &r);
    assert_eq!(w.combat.kills, 1);
}
