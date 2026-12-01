//! Encoders byte-for-byte against the client's layouts, and the bot's decisions on a built world.

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd,
    profile::Profile,
    refs::{self, ItemRef, ObjRef, RefView, SkillRef},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

#[test]
fn encoders() {
    let p = Pos { region: 25256, x: 972.7, y: 20.0, z: 449.0 };
    assert_eq!(cmd::move_to(1, p), (0x0009, vec![1, 1, 0, 0, 0, 1, 0xA8, 0x62, 0xCC, 0x03, 0x14, 0x00, 0xC1, 0x01]));
    assert_eq!(cmd::attack(0x0006_1A81), (0x72CD, vec![1, 1, 1, 0x81, 0x1A, 0x06, 0x00]));
    assert_eq!(cmd::skill(8769, Some(400001)), (0x72CD, vec![1, 4, 0x41, 0x22, 0, 0, 1, 0x81, 0x1A, 0x06, 0x00]));
    assert_eq!(cmd::skill(10376, None), (0x72CD, vec![1, 4, 0x88, 0x28, 0, 0, 0]));
    assert_eq!(cmd::pickup(5), (0x72CD, vec![1, 2, 1, 5, 0, 0, 0]));
    assert_eq!(cmd::use_item(13, 0x08EC), (0x75BD, vec![13, 0xEC, 0x08]));
    assert_eq!(cmd::revive(1), (0x32DC, vec![1]));
    assert_eq!(cmd::select(7), (0x745A, vec![7, 0, 0, 0]));
}

#[test]
fn canonical_positions() {
    let p = cmd::canonical(Pos { region: 0x62A8, x: -10.0, y: 0.0, z: 1930.0 });
    assert_eq!(p.region, 0x63A7);
    assert_eq!((p.x, p.z), (1910.0, 10.0));
    let t = cmd::toward(&Pos { region: 0x62A8, x: 100.0, y: 0.0, z: 100.0 }, &Pos { region: 0x62A8, x: 1100.0, y: 0.0, z: 100.0 }, 400.0);
    assert_eq!((t.region, t.x.round(), t.z.round()), (0x62A8, 500.0, 100.0));
}

const ME: u32 = 100_003;
const MOB: u32 = 400_001;
const ATTACK: u32 = 8769;
const BUFF: u32 = 10376;

fn setup() -> (World, RefView, Profile) {
    let mut refs = RefView::new(refs::empty());
    refs.local.objs.insert(1933, ObjRef { kind: "monster".into(), tid_word: 198, name: "Mangyang".into(), level: 1 });
    refs.local.skills.insert(
        ATTACK,
        SkillRef { group: 527, level: 3, name: "Strike".into(), target_required: true, cooldown_ms: 3000, action_ms: 500, mp: 10, ..Default::default() },
    );
    refs.local.skills.insert(BUFF, SkillRef { group: 672, level: 1, name: "Guard".into(), duration_ms: 60_000, mp: 5, ..Default::default() });
    // HP potion (TID4 1, 0xEC): flat 300.
    refs.local.items.insert(8, ItemRef { type_flags: 0x08EC, name: "HP potion".into(), codename: "".into(), params: [300, 0, 0, 0], fields: Default::default() });
    // Return scroll: (tf & 0xFFFC) == 0x09EC, town flag set.
    refs.local.items.insert(61, ItemRef { type_flags: 0x09EC, name: "Return scroll".into(), codename: "".into(), params: [5000, 1, 0, 0], fields: Default::default() });

    let mut w = World::default();
    w.me.gid = ME;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 500;
    w.me.max_mp = 500;
    w.me.pos = Pos { region: 25256, x: 1000.0, y: 0.0, z: 450.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.combat.learned = vec![ATTACK, BUFF];
    w.bag.insert(14, Slot { ref_id: 8, qty: 50, ..Default::default() }); // HP potions
    w.ents.insert(
        MOB,
        Entity {
            ref_id: 1933,
            kind: Kind::Monster,
            pos: Pos { region: 25256, x: 1050.0, y: 0.0, z: 450.0 },
            name: None,
            hp: Some(54),
            dead: false,
            rarity: 0,
            aux: 0,
            attack_flags: 0x10,
            gold: 0,
            owner: None,
            owner_gid: None,
        },
    );
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.rotations.insert("normal".into(), vec![(ATTACK, 527)]);
    (w, refs, p)
}

#[test]
fn buff_then_target_then_rotation() {
    let (w, refs, mut p) = setup();
    p.buffs = vec![(BUFF, 672, 3)];
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    // First the missing buff, cast on self (no target).
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::skill(BUFF, None)]);
    // Next tick after the cast gap: select the nearest monster and open with the rotation skill.
    let frames = bot.tick(&w, &refs, None, t0 + Duration::from_millis(2000));
    assert_eq!(frames, vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    assert_eq!(bot.target, Some(MOB));
}

#[test]
fn rotation_on_cooldown_falls_back_to_normal_attack() {
    let (mut w, refs, p) = setup();
    let t0 = Instant::now();
    w.combat.ready_at.insert(ATTACK, t0 + Duration::from_secs(10));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::attack(MOB)]);
}

#[test]
fn potion_below_threshold() {
    let (mut w, refs, p) = setup();
    w.me.hp = 500; // 50% <= 60%
    // The only HP potions: in slot 20 (equal potions go first-slot-first).
    w.bag.remove(&14);
    w.bag.insert(20, Slot { ref_id: 8, qty: 10, ..Default::default() });
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, Instant::now()), vec![cmd::use_item(20, 0x08EC)]);
}

#[test]
fn town_off_follows_stop_no_hp_potion() {
    let (mut w, refs, mut p) = setup();
    w.bag.remove(&14);
    p.stop_no_hp_potion = true;
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &refs, None, Instant::now()).is_empty());
    assert!(matches!(bot.mode, Mode::Parked(_)));
}

#[test]
fn dead_revives_after_five_seconds_then_walks_back() {
    let (mut w, refs, p) = setup();
    w.me.dead = true;
    w.me.hp = 0;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert!(bot.tick(&w, &refs, None, t0).is_empty());
    assert_eq!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(6)), vec![cmd::revive(1)]);
    // Arrival in town, 5000 units away: a reset and a live character, then the walk back.
    w.combat.resets += 1;
    w.me.dead = false;
    w.me.hp = 1000;
    w.me.pos.x -= 5000.0;
    bot.tick(&w, &refs, None, t0 + Duration::from_secs(8));
    assert!(matches!(bot.mode, Mode::Hunting));
    assert!(bot.walk.is_some(), "{:?}", bot.events);
    // Without collision loaded yet it waits; it never moves blindly.
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_secs(9)).iter().all(|f| f.0 != 0x0009));
}

#[test]
fn ignores_monsters_outside_the_area() {
    let (mut w, refs, mut p) = setup();
    p.radius = 20.0;
    w.ents.get_mut(&MOB).unwrap().pos.x = 1300.0;
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &refs, None, Instant::now()).is_empty());
    assert_eq!(bot.target, None);
}

/// The lane runs from the server's receipt (1 s for this character), the bot holds the kind itself
/// meanwhile, and a refusal does not block anything else.
#[test]
fn potion_lanes_follow_receipts() {
    let (mut w, refs, p) = setup();
    w.me.hp = 500; // 50%
    // The only HP potions: in slot 20 (equal potions go first-slot-first).
    w.bag.remove(&14);
    w.bag.insert(20, Slot { ref_id: 8, qty: 10, ..Default::default() });
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::use_item(20, 0x08EC)]);
    // The receipt: [1][slot][count][tf]; the HP lane starts now for 1 s.
    w.apply(0xB5BD, &[1, 20, 9, 0, 0xEC, 0x08], &refs);
    assert!(w.combat.potion_ready.contains_key(&1));
    // 0.5 s later: still locked; no HP potion.
    let f = bot.tick(&w, &refs, None, t0 + std::time::Duration::from_millis(500));
    assert!(f.iter().all(|x| x.0 != 0x75BD), "{f:?}");
    // A European character's lane is 15 s.
    w.me.country = 1;
    w.apply(0xB5BD, &[1, 20, 8, 0, 0xEC, 0x08], &refs);
    let ready = w.combat.potion_ready[&1];
    assert!(ready > Instant::now() + std::time::Duration::from_secs(14));
}

/// An HP potion on its lane leaves the vigor potion (its own lane) to
/// heal; none while zombified; a cure pill for a curable state.
#[test]
fn vigor_covers_the_hp_lane_and_cure_pills_cure() {
    let (mut w, mut refs, mut p) = setup();
    // Vigor (TID4 3): flat 500 HP + 500 MP. Cure pill: 0x16C, TID4 1.
    refs.local.items.insert(9, ItemRef { type_flags: 0x18EC, name: "Vigor potion".into(), codename: "".into(), params: [500, 0, 500, 0], fields: Default::default() });
    refs.local.items.insert(10, ItemRef { type_flags: 0x096C, name: "Universal pill".into(), codename: "".into(), params: [0, 0, 0, 0], fields: Default::default() });
    w.bag.insert(15, Slot { ref_id: 9, qty: 20, ..Default::default() });
    w.bag.insert(16, Slot { ref_id: 10, qty: 20, ..Default::default() });
    p.hp_pct = Some(70);
    p.vigor = Some((30, 15));
    p.cure = true;
    let t0 = Instant::now();
    // 25% HP, the HP potion lane 15 s away (a European character's): the vigor potion goes.
    w.me.hp = 250;
    w.combat.potion_ready.insert(1, t0 + Duration::from_secs(15));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::use_item(15, 0x18EC)]);
    assert!(bot.events.iter().any(|e| e.contains("25%")), "{:?}", bot.events);
    // Zombified: no HP healing of any kind, but the state is not curable either.
    w.me.abnormal = 1 << 5;
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert!(!bot.tick(&w, &refs, None, t0).iter().any(|f| f.0 == 0x75BD));
    // HP fine, poisoned (a curable state): a cure pill.
    w.me.hp = 1000;
    w.me.abnormal = 1 << 3;
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::use_item(16, 0x096C)]);
}

/// The entry and revive maxima lag behind gear: HP reported above the maximum raises it.
#[test]
fn hp_above_the_maximum_raises_it() {
    let (mut w, refs, _) = setup();
    w.me.max_hp = 6350;
    // 0x33A6 vitals for us: [u32 gid][u16 flags][u8 mask 1 = HP][u32 hp].
    let mut v = ME.to_le_bytes().to_vec();
    v.extend_from_slice(&[0, 0, 1]);
    v.extend_from_slice(&7974u32.to_le_bytes());
    w.apply(0x33A6, &v, &refs);
    assert_eq!((w.me.hp, w.me.max_hp), (7974, 7974), "{:?}", w.last_errors);
}

/// A refused press sets the skill aside for that target only, and a
/// skill that casts starts its count again.
#[test]
fn a_refusal_sets_a_skill_aside_for_that_target_only() {
    let (mut w, refs, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    // Refused on this monster ("cannot attack right now", 0x20).
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x20));
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(1600));
    assert!(!f.contains(&cmd::skill(ATTACK, Some(MOB))), "{f:?}");
    assert!(bot.events.iter().any(|e| e.contains(&ATTACK.to_string()) && e.contains("for this target")), "{:?}", bot.events);
    // Another monster: the skill is used on it at once.
    const MOB2: u32 = 400_002;
    let mut other = w.ents[&MOB].clone();
    other.pos.x += 10.0;
    w.ents.remove(&MOB);
    w.ents.insert(MOB2, other);
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(3200));
    assert_eq!(f, vec![cmd::select(MOB2), cmd::skill(ATTACK, Some(MOB2))]);
}

#[test]
fn not_ready_holds_the_skill_briefly_and_never_sets_it_aside() {
    let (mut w, refs, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    // "Skill not ready" (0x3005): the cooldown or the action-recovery timer.
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x05));
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(600));
    assert!(!f.contains(&cmd::skill(ATTACK, Some(MOB))), "{f:?}");
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(900));
    assert!(!f.contains(&cmd::skill(ATTACK, Some(MOB))), "{f:?}");
    // About 500 ms later the skill is pressed again.
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(1200));
    assert!(f.contains(&cmd::skill(ATTACK, Some(MOB))), "{f:?}");
    assert!(!bot.events.iter().any(|e| e.contains("for this target")), "{:?}", bot.events);
}

#[test]
fn a_real_refusal_still_sets_the_skill_aside_with_its_own_code() {
    let (mut w, refs, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x06));
    // A tick every 200 ms: when the skill is held back on the target (one line each), and when it is
    // pressed again.
    let mut t = t0;
    let mut holds: Vec<(String, Instant)> = vec![];
    let mut pressed: Vec<Instant> = vec![];
    while t < t0 + Duration::from_secs(120) && !(holds.len() >= 2 && pressed.last() > holds.last().map(|h| &h.1)) {
        t += Duration::from_millis(200);
        let f = bot.tick(&w, &refs, None, t);
        let lines: Vec<String> = bot.events.iter().filter(|e| e.contains(&ATTACK.to_string()) && e.contains("for this target")).cloned().collect();
        if lines.len() > holds.len() {
            holds.push((lines.last().unwrap().clone(), t));
        }
        if f.contains(&cmd::skill(ATTACK, Some(MOB))) {
            pressed.push(t);
        }
    }
    assert!(holds.len() >= 2, "{:?}", bot.events);
    // The first for the refusal; after it only silence, so the second names no code.
    assert!(holds[0].0.contains("0x06") && !holds[1].0.contains("0x06"), "{holds:?}");
    let after = |h: Instant| pressed.iter().find(|p| **p > h).unwrap().duration_since(h);
    assert!(after(holds[1].1) > after(holds[0].1), "the second hold is longer: {holds:?} {pressed:?}");
}

#[test]
fn the_imbue_goes_on_before_the_attack_and_waits_while_it_lasts() {
    const IMBUE: u32 = 3392; // Lightning imbue D
    let (mut w, mut refs, mut p) = setup();
    refs.local.skills.insert(IMBUE, SkillRef { group: 334, level: 1, name: "SKILL_CH_LIGHTNING_GIGONGTA_D_01".into(), duration_ms: 3000, mp: 5, ..Default::default() });
    w.combat.learned.push(IMBUE);
    p.imbue = Some((IMBUE, 334));
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(IMBUE, None)]);
    // On (3 s): the rotation goes.
    w.combat.buffs.insert(9, (IMBUE, Some(t0 + Duration::from_secs(3))));
    w.target = Some(MOB);
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(600));
    assert_eq!(f, vec![cmd::skill(ATTACK, Some(MOB))]);
    // Nearly run out: again.
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(2800));
    assert!(f.contains(&cmd::skill(IMBUE, None)), "{f:?}");
}

/// A cast is over when its hit arrives, not at the end of its animation.
/// The next monster is taken at once, not after the skill's whole action time.
#[test]
fn the_next_target_follows_the_hit_not_the_animation() {
    let (mut w, mut refs, p) = setup();
    refs.local.skills.get_mut(&ATTACK).unwrap().action_ms = 3000;
    refs.local.skills.get_mut(&ATTACK).unwrap().cooldown_ms = 0;
    const MOB2: u32 = 400_002;
    let mut second = w.ents[&MOB].clone();
    second.pos.x = 1080.0;
    w.ents.insert(MOB2, second);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    // Still mid-animation without a result: nothing.
    assert!(bot.tick(&w, &refs, None, t0 + Duration::from_millis(400)).is_empty());
    // The hit lands and kills it.
    w.combat.my_cast_result = Some(Instant::now());
    w.ents.remove(&MOB);
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(700));
    assert!(f.contains(&cmd::select(MOB2)), "{f:?}");
}

/// A rotation of two 3 s skills on the setup world.
fn two_skill_world() -> (World, RefView, Profile, u32) {
    const NUKE: u32 = 8770;
    let (w, mut refs, mut p) = setup();
    refs.local.skills.get_mut(&ATTACK).unwrap().action_ms = 3000;
    refs.local.skills.get_mut(&ATTACK).unwrap().cooldown_ms = 0;
    refs.local.skills.insert(NUKE, SkillRef { group: 528, level: 1, name: "Nuke".into(), target_required: true, action_ms: 3000, mp: 10, ..Default::default() });
    let mut w = w;
    w.combat.learned.push(NUKE);
    p.rotations.insert("normal".into(), vec![(ATTACK, 527), (NUKE, 528)]);
    (w, refs, p, NUKE)
}

/// The server answers a refused press at once (0xB245 [2][code]); nothing casts, so the bot
/// goes on to the next skill, not 3 s later.
#[test]
fn a_refused_press_does_not_hold_the_rotation() {
    let (mut w, refs, p, nuke) = two_skill_world();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    w.combat.last_cast_refusal = Some((Instant::now(), 0x10));
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(400));
    assert_eq!(f, vec![cmd::skill(nuke, Some(MOB))], "{:?}", bot.events);
}

/// A party member kills the target while our press waits behind the open cast (the server queues
/// it: actionsession.go queueObjectAction, and drops it on a dead target). No result of ours ever
/// comes; the bot moves on to the next monster at once instead of waiting out the action time.
#[test]
fn a_target_killed_by_someone_else_does_not_hold_the_bot() {
    let (mut w, refs, p, _) = two_skill_world();
    const MOB2: u32 = 400_002;
    let mut second = w.ents[&MOB].clone();
    second.pos.x = 1080.0;
    w.ents.insert(MOB2, second);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);
    w.ents.get_mut(&MOB).unwrap().dead = true;
    let f = bot.tick(&w, &refs, None, t0 + Duration::from_millis(400));
    assert_eq!(f, vec![cmd::select(MOB2), cmd::skill(ATTACK, Some(MOB2))]);
}

fn player(name: &str, x: f32) -> Entity {
    Entity {
        ref_id: 1907,
        kind: Kind::Player,
        pos: Pos { region: 25256, x, y: 0.0, z: 450.0 },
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

/// 0xB245 [01][bt][u32 skill][u32 caster][u32 token][u32 target][flags] with one plain impact on
/// each of `hit` (flags 1) when given.
fn cast(caster: u32, target: u32, token: u32, hit: &[u32]) -> Vec<u8> {
    let mut p = vec![1, 0];
    for v in [ATTACK, caster, token, target] {
        p.extend(v.to_le_bytes());
    }
    if hit.is_empty() {
        p.push(0);
    } else {
        p.extend([1, 1, hit.len() as u8]);
        for g in hit {
            p.extend(g.to_le_bytes());
            p.push(0);
            p.extend([0; 8]);
        }
    }
    p
}

/// A party member's hits are not another player's, so No-KS leaves the
/// party's monsters to the whole party; an outsider's hit, on any target of an area skill, does
/// keep the bot off that monster for a while.
#[test]
fn no_ks_spares_the_party_and_counts_area_hits() {
    let (mut w, refs, p) = setup();
    const MOB2: u32 = 400_002;
    const MATE: u32 = 200_001;
    const STRANGER: u32 = 200_002;
    let mut second = w.ents[&MOB].clone();
    second.pos.x = 1100.0;
    w.ents.insert(MOB2, second);
    w.ents.insert(MATE, player("Mate", 1040.0));
    w.ents.insert(STRANGER, player("Stranger", 1120.0));
    w.social.members.push(nix_native::party::Member { id: 77, name: "Mate".into(), ..Default::default() });
    // The party member hits the near monster; an outsider's area skill hits both (MOB2 is its primary).
    w.apply(0xB245, &cast(MATE, MOB, 1, &[]), &refs);
    assert!(!w.combat.others_hits.contains_key(&MOB));
    assert!(w.combat.party_hit.is_some());
    let mut bot = Bot::new(p.clone(), w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &refs, None, t0), vec![cmd::select(MOB), cmd::skill(ATTACK, Some(MOB))]);

    w.apply(0xB245, &cast(STRANGER, MOB2, 2, &[MOB2, MOB]), &refs);
    assert!(w.combat.others_hits.contains_key(&MOB) && w.combat.others_hits.contains_key(&MOB2));
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &refs, None, t0).iter().all(|f| f.0 != 0x745A), "both are the stranger's: {:?}", bot.events);
    // Our own area hit on a monster makes it ours again.
    w.apply(0xB245, &cast(ME, MOB2, 3, &[MOB2, MOB]), &refs);
    assert!(w.combat.my_hits.contains_key(&MOB));
}
