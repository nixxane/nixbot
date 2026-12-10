//! SPEC 1: fighting, through the bot's tick on a built world (the clock is the test's own).

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    cmd,
    profile::Profile,
    refs::{self, ItemRef, ObjRef, RefView, SkillRef},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const ME: u32 = 100_003;
const A: u32 = 400_001;
const B: u32 = 400_002;
const STRIKE: u32 = 8769;
const NUKE: u32 = 8770;
const BUFF: u32 = 10376;
const BUFF2: u32 = 10377;
const IMBUE: u32 = 3392;

type Frame = (u16, Vec<u8>);

#[path = "common/test_data.rs"]
mod test_data;

fn temp_data() {
    test_data::own("new-combat");
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIX_NAVDATA", "0") };
}

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn monster(x: f32) -> Entity {
    Entity { ref_id: 1933, kind: Kind::Monster, pos: at(x), name: None, hp: Some(54), dead: false, rarity: 0, aux: 0, attack_flags: 0x10, gold: 0, owner: None, owner_gid: None }
}

fn setup() -> (World, RefView, Profile) {
    temp_data();
    let mut r = RefView::new(refs::empty());
    r.local.objs.insert(1933, ObjRef { kind: "monster".into(), tid_word: 198, name: "Mangyang".into(), level: 10 });
    r.local.skills.insert(STRIKE, SkillRef { group: 527, level: 3, name: "Strike".into(), target_required: true, action_ms: 500, mp: 10, ..Default::default() });
    r.local.skills.insert(NUKE, SkillRef { group: 528, level: 1, name: "Nuke".into(), target_required: true, action_ms: 500, mp: 10, ..Default::default() });
    r.local.skills.insert(BUFF, SkillRef { group: 672, level: 1, name: "Guard".into(), duration_ms: 60_000, mp: 5, ..Default::default() });
    r.local.skills.insert(BUFF2, SkillRef { group: 673, level: 1, name: "Ward".into(), duration_ms: 60_000, mp: 5, ..Default::default() });
    r.local.skills.insert(IMBUE, SkillRef { group: 334, level: 1, name: "Imbue".into(), duration_ms: 3000, mp: 5, ..Default::default() });
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "CombatTest".into();
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 500;
    w.me.max_mp = 500;
    w.me.pos = at(1000.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.combat.learned = vec![STRIKE, NUKE, BUFF, BUFF2, IMBUE];
    w.ents.insert(A, monster(1050.0));
    let mut p = Profile::default();
    p.center = Some(w.me.pos);
    p.hp_pct = None;
    p.mp_pct = None;
    p.travel = false;
    p.normal_attack = false;
    p.rotations.insert("normal".into(), vec![(STRIKE, 527)]);
    (w, r, p)
}

fn has(f: &[Frame], x: &Frame) -> bool {
    f.contains(x)
}

fn holds(bot: &Bot) -> Vec<String> {
    bot.events.iter().filter(|e| e.contains("held back")).cloned().collect()
}

/// The seconds of a hold line ("... held back for N s ...").
fn secs(line: &str) -> u64 {
    let i = line.find("held back for ").unwrap() + "held back for ".len();
    line[i..].split(' ').next().unwrap().parse().unwrap()
}

// ── 1.2 presses that did not work ──────────────────────────────────────────

#[test]
fn a_refusal_holds_the_skill_on_that_target_only() {
    let (mut w, r, p) = setup();
    w.ents.insert(B, monster(1100.0));
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x20));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(400));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(1900));
    assert!(!has(&f, &cmd::skill(STRIKE, Some(A))), "{f:?}");
    let h = holds(&bot);
    assert_eq!(h.len(), 1, "{:?}", bot.events);
    assert!(h[0].contains(&STRIKE.to_string()) && h[0].contains("for this target") && h[0].contains("0x20"), "{h:?}");
    // A dies: on B at once.
    w.ents.get_mut(&A).unwrap().dead = true;
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(2100));
    assert_eq!(f, vec![cmd::select(B), cmd::skill(STRIKE, Some(B))]);
}

/// Every press refused 0x06 at once; ticks every 200 ms. The holds' lengths, in order.
fn hold_lengths(code: u8, n: usize) -> Vec<u64> {
    let (mut w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    let mut t = t0;
    for _ in 0..600 {
        let f = bot.tick(&w, &r, None, t);
        if has(&f, &cmd::skill(STRIKE, Some(A))) {
            w.combat.last_cast_refusal = Some((t + Duration::from_millis(100), code));
        }
        if holds(&bot).len() >= n {
            break;
        }
        t += Duration::from_millis(200);
    }
    holds(&bot).iter().map(|l| secs(l)).collect()
}

#[test]
fn a_pair_that_keeps_failing_waits_longer_each_time_up_to_a_limit() {
    let h = hold_lengths(0x06, 2);
    assert!(h.len() >= 2 && h[1] > h[0], "{h:?}");
    assert!(h[0] >= 2 && h[0] <= 10, "a few seconds first: {h:?}");
    let h = hold_lengths(0x06, 8);
    assert!(h.windows(2).all(|x| x[1] >= x[0]), "{h:?}");
    assert!(*h.last().unwrap() <= 75, "the longest under a minute or so: {h:?}");
}

#[test]
fn not_ready_is_a_short_wait_and_no_hold() {
    let (mut w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x05));
    // Judged at 400 ms.
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(400)), &cmd::skill(STRIKE, Some(A))));
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(700)), &cmd::skill(STRIKE, Some(A))), "0.3 s after");
    assert!(has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(950)), &cmd::skill(STRIKE, Some(A))), "about half a second after");
    assert!(holds(&bot).is_empty(), "{:?}", bot.events);
    // Refused "not ready" again and again: still never a hold.
    let mut t = t0 + Duration::from_millis(950);
    for _ in 0..60 {
        w.combat.last_cast_refusal = Some((t + Duration::from_millis(50), 0x05));
        t += Duration::from_millis(250);
        bot.tick(&w, &r, None, t);
    }
    assert!(holds(&bot).is_empty(), "{:?}", bot.events);
}

#[test]
fn one_silence_proves_nothing_repeated_silence_holds() {
    let (w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    // Too soon to judge: the answer may be on its way.
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(600)), &cmd::skill(STRIKE, Some(A))));
    // Judged silent at 1 s: pressed again.
    assert!(has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(1000)), &cmd::skill(STRIKE, Some(A))));
    assert!(holds(&bot).is_empty());
    // Silent again: held back, no code named.
    let mut t = t0 + Duration::from_millis(1000);
    for _ in 0..10 {
        t += Duration::from_millis(200);
        bot.tick(&w, &r, None, t);
    }
    let h = holds(&bot);
    assert_eq!(h.len(), 1, "{:?}", bot.events);
    assert!(h[0].contains("no answer") && !h[0].contains("0x"), "{h:?}");
}

#[test]
fn a_silence_is_no_fault_while_the_cooldown_shows_or_the_press_is_old() {
    let (mut w, mut r, p) = setup();
    r.local.skills.get_mut(&STRIKE).unwrap().cooldown_ms = 1500;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    let mut t = t0;
    // Every press silent, but its cooldown shows (the server took it): never held back.
    for _ in 0..60 {
        let f = bot.tick(&w, &r, None, t);
        if has(&f, &cmd::skill(STRIKE, Some(A))) {
            w.combat.ready_at.insert(STRIKE, t + Duration::from_millis(1500));
        }
        t += Duration::from_millis(200);
    }
    assert!(holds(&bot).is_empty(), "{:?}", bot.events);
}

#[test]
fn an_accept_elsewhere_frees_the_skill_on_every_target() {
    let (mut w, r, mut p) = setup();
    p.priority_attackers = true;
    w.ents.insert(B, monster(1150.0));
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(100), 0x10));
    // B attacks: the target changes to it; the skill goes on B and is accepted.
    w.combat.attackers.insert(B, t0 + Duration::from_millis(300));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(400));
    assert_eq!(f, vec![cmd::select(B), cmd::skill(STRIKE, Some(B))], "{:?}", bot.events);
    assert_eq!(holds(&bot).len(), 1);
    w.combat.last_cast_accept = Some((t0 + Duration::from_millis(450), STRIKE));
    // B dies; A, still within its hold, gets the skill at once.
    w.ents.get_mut(&B).unwrap().dead = true;
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(1000));
    assert_eq!(f, vec![cmd::select(A), cmd::skill(STRIKE, Some(A))], "{:?}", bot.events);
}

#[test]
fn a_refusal_older_than_the_press_leaves_it_open() {
    let (mut w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    w.combat.last_cast_refusal = Some((t0 - Duration::from_millis(1), 0x20));
    bot.tick(&w, &r, None, t0);
    bot.tick(&w, &r, None, t0 + Duration::from_millis(600));
    assert!(holds(&bot).is_empty(), "{:?}", bot.events);
    // The press was still open: judged by its silence, then pressed again.
    assert!(has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(1000)), &cmd::skill(STRIKE, Some(A))));
    // A refusal much later than any answer belongs to something else too.
    let t1 = t0 + Duration::from_millis(1000);
    w.combat.last_cast_refusal = Some((t1 + Duration::from_secs(5), 0x20));
    bot.tick(&w, &r, None, t1 + Duration::from_millis(500));
    assert!(holds(&bot).is_empty(), "{:?}", bot.events);
}

#[test]
fn a_buff_already_on_is_left_alone_for_a_minute() {
    let (mut w, r, mut p) = setup();
    w.ents.clear();
    p.buffs = vec![(BUFF, 672, 3)];
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::skill(BUFF, None)]);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(50), 0x0C));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(400));
    // Its effect shows, then ends at 2 s: wanted again, but left alone.
    w.combat.buffs.insert(5, (BUFF, Some(t0 + Duration::from_secs(2))));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(600));
    w.combat.buffs.clear();
    let mut sent = vec![];
    let mut t = t0 + Duration::from_millis(600);
    while t < t0 + Duration::from_secs(64) {
        t += Duration::from_millis(500);
        if has(&bot.tick(&w, &r, None, t), &cmd::skill(BUFF, None)) {
            sent.push(t.duration_since(t0).as_secs_f32());
        }
    }
    assert!(!sent.is_empty() && sent[0] >= 59.0, "{sent:?} {:?}", bot.events);
}

// ── 1.3 is being hit: tested in src/combat.rs (crate-private) ───────────────

// ── 1.4 imbue ───────────────────────────────────────────────────────────────

fn imbue_profile(p: &mut Profile) {
    p.imbue = Some((IMBUE, 334));
}

#[test]
fn the_imbue_goes_when_off_or_in_its_last_moment() {
    let (mut w, r, mut p) = setup();
    imbue_profile(&mut p);
    let t0 = Instant::now();
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(IMBUE, None)]);
    w.combat.buffs.insert(9, (IMBUE, Some(t0 + Duration::from_millis(2400))));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    w.combat.buffs.insert(9, (IMBUE, Some(t0 + Duration::from_millis(200))));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(IMBUE, None)]);
    // Another level of its group counts; one without an end is on.
    w.combat.buffs.insert(9, (IMBUE + 1, None));
    let mut r2 = r.clone_view();
    r2.local.skills.insert(IMBUE + 1, SkillRef { group: 334, level: 2, name: "Imbue II".into(), duration_ms: 3000, ..Default::default() });
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r2, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    // Held back as a whole after a refusal: not pressed.
    w.combat.buffs.clear();
    let mut bot = Bot::new(p, w.me.pos);
    bot.tick(&w, &r, None, t0);
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(50), 0x10));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(400));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(2600));
    assert!(!has(&f, &cmd::skill(IMBUE, None)), "{f:?} {:?}", bot.events);
}

trait CloneView {
    fn clone_view(&self) -> RefView;
}
impl CloneView for RefView {
    fn clone_view(&self) -> RefView {
        let mut v = RefView::new(self.shared.clone());
        v.local.objs = self.local.objs.clone();
        v.local.items = self.local.items.clone();
        v.local.skills = self.local.skills.clone();
        v
    }
}

#[test]
fn the_imbue_waits_for_its_answer_before_another() {
    let (w, r, mut p) = setup();
    imbue_profile(&mut p);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert!(has(&bot.tick(&w, &r, None, t0), &cmd::skill(IMBUE, None)));
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(500)), &cmd::skill(IMBUE, None)));
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(1200)), &cmd::skill(IMBUE, None)));
    // 2.5 s and still nothing on: again.
    assert!(has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(2500)), &cmd::skill(IMBUE, None)));
}

#[test]
fn the_imbue_mid_cast_leaves_the_cast_busy() {
    let (mut w, mut r, mut p) = setup();
    r.local.skills.get_mut(&STRIKE).unwrap().action_ms = 3000;
    // A ground flag plays no part for the imbue.
    r.local.skills.get_mut(&IMBUE).unwrap().ground = true;
    imbue_profile(&mut p);
    p.imbue_before_attack = true;
    p.rotations.insert("normal".into(), vec![(STRIKE, 527), (NUKE, 528)]);
    let t0 = Instant::now();
    w.combat.buffs.insert(9, (IMBUE, Some(t0 + Duration::from_millis(1000))));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    w.target = Some(A);
    // Mid-cast, 0.5 s left on the imbue: it goes beside the cast.
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(500)), vec![cmd::skill(IMBUE, None)]);
    // The 3 s cast still holds the rotation.
    for ms in [900, 1300, 2000] {
        assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(ms)).is_empty(), "{ms} ms");
    }
}

// ── 1.5 buffs ───────────────────────────────────────────────────────────────

fn buff_world() -> (World, RefView, Profile) {
    let (w, r, mut p) = setup();
    p.buffs = vec![(BUFF, 672, 3)];
    (w, r, p)
}

#[test]
fn a_missing_buff_is_cast_once_and_does_not_hold_the_fight() {
    let (w, r, p) = buff_world();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::skill(BUFF, None)]);
    // Its answer is awaited: nothing at all meanwhile.
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(400)).is_empty());
    // Judged (silent) at 0.8 s: spacing holds the buff, the fight goes.
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(800)), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))], "spacing: no buff, the fight");
    let f = bot.tick(&w, &r, None, t0 + Duration::from_secs(2));
    assert!(!has(&f, &cmd::skill(BUFF, None)), "{f:?}");
}

#[test]
fn a_buff_seen_after_its_last_cast_is_renewed_soon_one_never_seen_after_it_waits_long() {
    let (mut w, r, p) = buff_world();
    w.ents.clear();
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::skill(BUFF, None)]);
    w.combat.last_cast_accept = Some((t0 + Duration::from_millis(50), BUFF));
    w.combat.buffs.insert(1, (BUFF, Some(t0 + Duration::from_secs(60))));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(1000));
    // Gone (dispelled) at 3 s: cast again after the normal spacing.
    w.combat.buffs.clear();
    let t1 = t0 + Duration::from_secs(3);
    assert_eq!(bot.tick(&w, &r, None, t1), vec![cmd::skill(BUFF, None)], "{:?}", bot.events);
    w.combat.last_cast_accept = Some((t1 + Duration::from_millis(50), BUFF));
    // This time it never shows: seen after the earlier cast only, so the long wait.
    let mut sent = vec![];
    let mut t = t1;
    while t < t1 + Duration::from_secs(40) {
        t += Duration::from_millis(500);
        if has(&bot.tick(&w, &r, None, t), &cmd::skill(BUFF, None)) {
            sent.push(t.duration_since(t1).as_secs_f32());
        }
    }
    assert!(!sent.is_empty() && sent[0] >= 10.0 && sent[0] <= 31.0, "{sent:?}");
}

#[test]
fn a_buff_is_renewed_within_its_refresh_time() {
    let (mut w, r, p) = buff_world();
    w.ents.clear();
    let t0 = Instant::now();
    w.combat.buffs.insert(1, (BUFF, Some(t0 + Duration::from_secs(2))));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::skill(BUFF, None)]);
    w.combat.buffs.insert(1, (BUFF, Some(t0 + Duration::from_secs(5))));
    let mut bot = Bot::new(p, w.me.pos);
    assert!(bot.tick(&w, &r, None, t0).is_empty());
}

#[test]
fn the_first_wanted_buff_cooling_down_lets_the_second_go() {
    let (mut w, r, mut p) = buff_world();
    w.ents.clear();
    p.buffs = vec![(BUFF, 672, 3), (BUFF2, 673, 3)];
    let t0 = Instant::now();
    w.combat.ready_at.insert(BUFF, t0 + Duration::from_secs(10));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::skill(BUFF2, None)]);
    // Too little MP for the first: the second as well.
    w.combat.ready_at.clear();
    w.me.mp = 4;
    let mut r2 = r.clone_view();
    r2.local.skills.get_mut(&BUFF2).unwrap().mp = 1;
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r2, None, t0), vec![cmd::skill(BUFF2, None)]);
}

#[test]
fn a_buff_that_needs_a_target_is_cast_at_the_own_gid() {
    let (mut w, mut r, p) = buff_world();
    w.ents.clear();
    r.local.skills.get_mut(&BUFF).unwrap().target_required = true;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::skill(BUFF, Some(ME))]);
    // Refused: held back as a whole (logged without "for this target").
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(50), 0x20));
    bot.tick(&w, &r, None, t0 + Duration::from_millis(400));
    let h = holds(&bot);
    assert!(h.len() == 1 && !h[0].contains("for this target") && h[0].contains("0x20"), "{h:?}");
}

const BOW: u32 = 100;
const STAFF: u32 = 200;

fn weapon_world(swap: bool) -> (World, RefView, Profile) {
    let (mut w, mut r, mut p) = buff_world();
    let weapon = |kind: u32| 0x2C | (6 << 7) | (kind << 11);
    r.local.items.insert(BOW, ItemRef { type_flags: weapon(6), name: "Bow".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    r.local.items.insert(STAFF, ItemRef { type_flags: weapon(11), name: "Staff".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
    r.local.skills.get_mut(&BUFF).unwrap().weapon_kinds = [11, 255];
    w.bag.insert(6, Slot { ref_id: BOW, qty: 1, ..Default::default() });
    w.bag.insert(20, Slot { ref_id: STAFF, qty: 1, ..Default::default() });
    p.buff_swap = swap;
    (w, r, p)
}

#[test]
fn a_buff_for_another_weapon_is_never_cast_with_the_worn_one() {
    let (w, r, p) = weapon_world(false);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    // Swap off: nothing for the buff; the fight goes on.
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    assert!(!bot.events.iter().any(|e| e.contains("weapon cycle")), "{:?}", bot.events);
    // Swap on: listed for the weapon cycle, which the kept code starts; never cast here.
    let (w, r, p) = weapon_world(true);
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &r, None, t0);
    assert_eq!(f, vec![cmd::move_to(1, w.me.pos)], "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("weapon cycle for 1 buff")), "{:?}", bot.events);
    // Swap on but the buff cools down: not listed.
    let (mut w, r, p) = weapon_world(true);
    w.combat.ready_at.insert(BUFF, t0 + Duration::from_secs(30));
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &r, None, t0);
    assert!(!bot.events.iter().any(|e| e.contains("weapon cycle")) && !has(&f, &cmd::skill(BUFF, None)), "{f:?}");
}

// ── 1.6 target ──────────────────────────────────────────────────────────────

fn first_target(w: &World, r: &RefView, p: &Profile) -> Option<u32> {
    let mut bot = Bot::new(p.clone(), w.me.pos);
    bot.tick(w, r, None, Instant::now());
    bot.target
}

#[test]
fn the_nearest_monster_in_the_area() {
    let (mut w, r, mut p) = setup();
    w.ents.insert(B, monster(1080.0));
    assert_eq!(first_target(&w, &r, &p), Some(A));
    // The nearer one is outside the area (radius 120 around a center east of the character).
    p.center = Some(at(1100.0));
    p.radius = 120.0;
    w.ents.get_mut(&A).unwrap().pos = at(960.0);
    assert_eq!(first_target(&w, &r, &p), Some(B));
    // Out of the chase distance from the character: none.
    p.chase = 50.0;
    assert_eq!(first_target(&w, &r, &p), None);
}

#[test]
fn the_class_level_and_flag_filters() {
    let (mut w, mut r, mut p) = setup();
    p.classes.insert("normal".into(), false);
    p.classes.insert("champion".into(), true);
    assert_eq!(first_target(&w, &r, &p), None);
    w.ents.get_mut(&A).unwrap().rarity = 1;
    assert_eq!(first_target(&w, &r, &p), Some(A));
    p.classes.clear();
    w.ents.get_mut(&A).unwrap().attack_flags = 0;
    assert_eq!(first_target(&w, &r, &p), None, "not attackable");
    w.ents.get_mut(&A).unwrap().attack_flags = 0x10;
    r.local.objs.get_mut(&1933).unwrap().level = 20;
    p.level_max = 19;
    assert_eq!(first_target(&w, &r, &p), None);
    p.level_max = 20;
    assert_eq!(first_target(&w, &r, &p), Some(A));
    p.level_min = 21;
    assert_eq!(first_target(&w, &r, &p), None);
}

#[test]
fn a_target_whose_hp_does_not_change_is_left_alone() {
    let (mut w, r, mut p) = setup();
    p.target_timeout_s = 3;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, Some(A));
    // HP changes at 2 s: the time starts afresh.
    w.ents.get_mut(&A).unwrap().hp = Some(50);
    let mut t = t0;
    while t < t0 + Duration::from_millis(4500) {
        t += Duration::from_millis(500);
        if t >= t0 + Duration::from_secs(2) {
            w.ents.get_mut(&A).unwrap().hp = Some(40);
        }
        bot.tick(&w, &r, None, t);
        assert_eq!(bot.target, Some(A), "{:?}", bot.events);
    }
    // Unchanged past 3 s after the change: dropped, said, and not taken again at once.
    t += Duration::from_millis(500);
    bot.tick(&w, &r, None, t);
    assert_eq!(bot.target, None, "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("HP unchanged")), "{:?}", bot.events);
    t += Duration::from_millis(500);
    bot.tick(&w, &r, None, t);
    assert_eq!(bot.target, None);
    // Another monster with the very same HP: its own full time.
    let mut b = monster(1100.0);
    b.hp = Some(40);
    w.ents.insert(B, b);
    t += Duration::from_millis(500);
    bot.tick(&w, &r, None, t);
    assert_eq!(bot.target, Some(B));
    let taken = t;
    while t < taken + Duration::from_millis(2500) {
        t += Duration::from_millis(500);
        bot.tick(&w, &r, None, t);
        assert_eq!(bot.target, Some(B), "{:?}", bot.events);
    }
}

#[test]
fn a_target_given_up_on_again_is_left_alone_longer() {
    // A monster behind a wall never loses HP: each give-up on the same one doubles its wait, so a
    // handful of them is not taken in turn forever.
    let (w, r, mut p) = setup();
    p.target_timeout_s = 2;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    let mut t = t0;
    // Ticks until the target is dropped; the time of the drop.
    let run_until_dropped = |bot: &mut Bot, t: &mut Instant| {
        bot.tick(&w, &r, None, *t);
        assert_eq!(bot.target, Some(A), "{:?}", bot.events);
        while bot.target.is_some() {
            *t += Duration::from_millis(500);
            bot.tick(&w, &r, None, *t);
        }
        *t
    };
    let first = run_until_dropped(&mut bot, &mut t);
    assert!(bot.events.iter().any(|e| e.contains("left alone for 60 s")), "{:?}", bot.events);
    // Left alone for a minute, then taken again.
    bot.tick(&w, &r, None, first + Duration::from_secs(59));
    assert_eq!(bot.target, None);
    t = first + Duration::from_secs(61);
    let second = run_until_dropped(&mut bot, &mut t);
    assert!(bot.events.iter().any(|e| e.contains("left alone for 120 s")), "{:?}", bot.events);
    // The second time two minutes: not taken after one.
    bot.tick(&w, &r, None, second + Duration::from_secs(90));
    assert_eq!(bot.target, None, "{:?}", bot.events);
    bot.tick(&w, &r, None, second + Duration::from_secs(121));
    assert_eq!(bot.target, Some(A), "{:?}", bot.events);
}

#[test]
fn unknown_hp_counts_as_unchanged() {
    let (mut w, r, mut p) = setup();
    p.target_timeout_s = 2;
    w.ents.get_mut(&A).unwrap().hp = None;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    let mut t = t0;
    while t < t0 + Duration::from_secs(4) {
        bot.tick(&w, &r, None, t);
        t += Duration::from_millis(500);
    }
    assert_eq!(bot.target, None);
    assert!(bot.events.iter().any(|e| e.contains("HP unchanged")), "{:?}", bot.events);
}

#[test]
fn attackers_are_taken_whatever_the_filters_say() {
    let (mut w, r, mut p) = setup();
    p.classes.insert("normal".into(), false);
    p.radius = 50.0;
    let t0 = Instant::now();
    // Outside the area, of a class that is off, not attackable: it hits, so it is taken.
    w.ents.get_mut(&A).unwrap().pos = at(1400.0);
    w.ents.get_mut(&A).unwrap().attack_flags = 0;
    w.combat.attackers.insert(A, t0);
    w.combat.others_hits.insert(A, t0);
    let mut bot = Bot::new(p.clone(), w.me.pos);
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, Some(A));
    // Three times the chase distance away: not.
    w.ents.get_mut(&A).unwrap().pos = at(1000.0 + 3.0 * p.chase);
    let mut bot = Bot::new(p.clone(), w.me.pos);
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, None);
    // An attacker of long ago is no attacker.
    w.ents.get_mut(&A).unwrap().pos = at(1400.0);
    w.combat.attackers.insert(A, t0 - Duration::from_secs(10));
    let mut bot = Bot::new(p, w.me.pos);
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, None);
}

#[test]
fn the_nearest_attacker_comes_first() {
    let (mut w, r, p) = setup();
    let t0 = Instant::now();
    w.ents.insert(B, monster(1200.0));
    w.combat.attackers.insert(B, t0);
    assert_eq!(first_target(&w, &r, &p), Some(B));
}

#[test]
fn priority_to_attackers() {
    let (mut w, r, mut p) = setup();
    w.ents.insert(B, monster(1150.0));
    let t0 = Instant::now();
    for (priority, target_hits, want) in [(false, false, A), (true, false, B), (true, true, A)] {
        p.priority_attackers = priority;
        w.combat.attackers.clear();
        let mut bot = Bot::new(p.clone(), w.me.pos);
        bot.tick(&w, &r, None, t0);
        assert_eq!(bot.target, Some(A));
        w.combat.attackers.insert(B, t0 + Duration::from_millis(500));
        if target_hits {
            w.combat.attackers.insert(A, t0 + Duration::from_millis(500));
        }
        bot.tick(&w, &r, None, t0 + Duration::from_secs(1));
        assert_eq!(bot.target, Some(want), "priority {priority}, target hits {target_hits}: {:?}", bot.events);
    }
}

#[test]
fn no_kill_stealing() {
    let (mut w, r, mut p) = setup();
    let t0 = Instant::now();
    w.combat.others_hits.insert(A, t0 - Duration::from_secs(1));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, None);
    // Hit by the character too: its own.
    w.combat.my_hits.insert(A, t0 - Duration::from_millis(500));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, Some(A));
    // The setting off: taken.
    w.combat.my_hits.clear();
    p.avoid_ks = false;
    let mut bot = Bot::new(p, w.me.pos);
    bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, Some(A));
}

#[test]
fn a_new_target_is_logged_by_name() {
    let (w, r, p) = setup();
    let mut bot = Bot::new(p, w.me.pos);
    bot.tick(&w, &r, None, Instant::now());
    assert!(bot.events.iter().any(|e| e.contains("Mangyang")), "{:?}", bot.events);
}

// ── 1.8 attack ──────────────────────────────────────────────────────────────

#[test]
fn select_and_first_skill_in_one_tick_then_no_select() {
    let (w, r, mut p) = setup();
    p.rotations.insert("normal".into(), vec![(STRIKE, 527), (NUKE, 528)]);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    let mut w = w;
    w.combat.last_cast_accept = Some((t0 + Duration::from_millis(100), STRIKE));
    let f = bot.tick(&w, &r, None, t0 + Duration::from_millis(600));
    assert_eq!(f, vec![cmd::skill(STRIKE, Some(A))]);
}

#[test]
fn cooldowns_the_basic_attack_and_its_repeat() {
    let (mut w, r, mut p) = setup();
    p.rotations.insert("normal".into(), vec![(STRIKE, 527), (NUKE, 528)]);
    p.normal_attack = true;
    let t0 = Instant::now();
    w.combat.ready_at.insert(STRIKE, t0 + Duration::from_secs(10));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(NUKE, Some(A))]);
    w.combat.ready_at.insert(NUKE, t0 + Duration::from_secs(10));
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::attack(A)]);
    // It repeats by itself: not again while it starts.
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(800)), &cmd::attack(A)));
    // Its hits come in: not again either.
    w.combat.my_hits.insert(A, t0 + Duration::from_millis(2500));
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(3500)), &cmd::attack(A)));
    // No hit for longer than a swing: again.
    assert!(has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(6000)), &cmd::attack(A)));
    // Hit a second ago: no basic attack on a fresh start.
    w.combat.my_hits.insert(A, t0 - Duration::from_secs(1));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A)]);
}

#[test]
fn rotations_by_class() {
    let (mut w, r, mut p) = setup();
    p.rotations.insert("unique".into(), vec![(NUKE, 528)]);
    let t0 = Instant::now();
    // A titan uses the "unique" rotation.
    w.ents.get_mut(&A).unwrap().rarity = 5;
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(NUKE, Some(A))]);
    // A giant party, with no "giantParty" rotation: the "giant" one.
    p.rotations.insert("giant".into(), vec![(NUKE, 528)]);
    w.ents.get_mut(&A).unwrap().rarity = 4;
    w.ents.get_mut(&A).unwrap().aux = 1;
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(NUKE, Some(A))]);
    // A giant with an empty rotation: "normal" with the fallback, the basic attack without it.
    p.rotations.insert("giant".into(), vec![]);
    w.ents.get_mut(&A).unwrap().aux = 0;
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    p.fallback_to_normal = false;
    p.normal_attack = true;
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::attack(A)]);
}

#[test]
fn mp_cost_flat_plus_percent() {
    let (mut w, mut r, p) = setup();
    // 10 + 10% of 500 = 60.
    r.local.skills.get_mut(&STRIKE).unwrap().mp_percent = 10;
    w.me.mp = 59;
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, Instant::now()), vec![cmd::select(A)]);
    w.me.mp = 60;
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, Instant::now()), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
}

#[test]
fn unlearned_ground_and_targetless_skills() {
    let (mut w, mut r, mut p) = setup();
    p.rotations.insert("normal".into(), vec![(STRIKE, 527), (NUKE, 528)]);
    // Not learned: skipped. A ground skill: never pressed.
    w.combat.learned.retain(|s| *s != STRIKE);
    r.local.skills.get_mut(&NUKE).unwrap().ground = true;
    p.normal_attack = true;
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, Instant::now()), vec![cmd::select(A), cmd::attack(A)]);
    // A skill that needs no target is sent without one.
    r.local.skills.get_mut(&NUKE).unwrap().ground = false;
    r.local.skills.get_mut(&NUKE).unwrap().target_required = false;
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, Instant::now()), vec![cmd::select(A), cmd::skill(NUKE, None)]);
}

#[test]
fn the_basic_attack_is_sent_again_two_seconds_after_the_last_hit() {
    let (mut w, r, mut p) = setup();
    p.normal_attack = true;
    let t0 = Instant::now();
    w.combat.ready_at.insert(STRIKE, t0 + Duration::from_secs(60));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::attack(A)]);
    // Its last hit at 1 s; then the hits stop.
    w.combat.my_hits.insert(A, t0 + Duration::from_secs(1));
    assert!(!has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(2900)), &cmd::attack(A)), "1.9 s after the hit");
    assert!(has(&bot.tick(&w, &r, None, t0 + Duration::from_millis(3100)), &cmd::attack(A)), "2.1 s after the hit");
    // Per target: another monster gets it at once, and castGapMs still holds.
    let (mut w, r, mut p) = setup();
    p.normal_attack = true;
    p.cast_gap_ms = 1000;
    w.combat.ready_at.insert(STRIKE, t0 + Duration::from_secs(60));
    w.ents.insert(B, monster(1100.0));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::attack(A)]);
    w.ents.get_mut(&A).unwrap().dead = true;
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(500)).is_empty(), "castGapMs");
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(1000)), vec![cmd::select(B), cmd::attack(B)]);
}

// ── answers: what counts ────────────────────────────────────────────────────

/// Ticks every 200 ms for `n` ticks; how often `f` was sent.
fn count(bot: &mut Bot, w: &World, r: &RefView, t: &mut Instant, n: usize, f: &Frame) -> usize {
    let mut k = 0;
    for _ in 0..n {
        *t += Duration::from_millis(200);
        if has(&bot.tick(w, r, None, *t), f) {
            k += 1;
        }
    }
    k
}

#[test]
fn a_hit_of_another_cast_is_no_accept() {
    let (mut w, r, mut p) = setup();
    p.normal_attack = true;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    // Refused at 60 ms; at 150 ms a hit lands (the running basic attack, or a later stage of an
    // earlier cast).
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(60), 0x06));
    w.combat.my_cast_result = Some(t0 + Duration::from_millis(150));
    w.combat.my_hits.insert(A, t0 + Duration::from_millis(150));
    let mut t = t0;
    let presses = count(&mut bot, &w, &r, &mut t, 60, &cmd::skill(STRIKE, Some(A)));
    let h = holds(&bot);
    assert!(h.first().is_some_and(|l| l.contains("0x06")), "{:?}", bot.events);
    assert!(presses <= 6, "the hold stands: {presses} presses in 12 s");
}

#[test]
fn a_refusal_is_used_once() {
    let (mut w, r, mut p) = setup();
    p.rotations.insert("normal".into(), vec![(STRIKE, 527), (NUKE, 528)]);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    // One refusal, stamped (by the real clock) after both presses below.
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(1500), 0x20));
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(600)), vec![cmd::skill(NUKE, Some(A))]);
    let mut t = t0 + Duration::from_millis(600);
    // NUKE's press is judged on its own (silent at 1.4 s: pressed again), not by STRIKE's refusal.
    assert_eq!(count(&mut bot, &w, &r, &mut t, 5, &cmd::skill(NUKE, Some(A))), 1);
    let h = holds(&bot);
    assert_eq!(h.len(), 1, "{h:?}");
    assert!(h[0].contains(&STRIKE.to_string()));
}

#[test]
fn nothing_is_sent_while_a_press_is_awaited() {
    let (w, r, mut p) = setup();
    p.normal_attack = true;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
    // Free at 0.5 s, but the press is unanswered and not yet judged: no basic attack, nothing.
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(600)).is_empty());
    // Judged silent at 0.8 s: pressed again, still no basic attack.
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(800)), vec![cmd::skill(STRIKE, Some(A))]);
}

#[test]
fn a_long_run_up_is_never_judged_silent() {
    let (w, mut r, p) = setup();
    r.local.skills.get_mut(&STRIKE).unwrap().action_ms = 1800;
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    let presses = count(&mut bot, &w, &r, &mut t, 100, &cmd::skill(STRIKE, Some(A)));
    assert!(presses >= 5, "{presses}");
    assert!(holds(&bot).is_empty(), "{:?}", bot.events);
}

#[test]
fn an_area_skill_belongs_to_the_monster_fought() {
    let (mut w, mut r, mut p) = setup();
    const C: u32 = 400_003;
    r.local.skills.get_mut(&NUKE).unwrap().target_required = false;
    r.local.skills.get_mut(&NUKE).unwrap().action_ms = 3000;
    p.rotations.insert("normal".into(), vec![(NUKE, 528)]);
    w.ents.insert(B, monster(1100.0));
    w.ents.insert(C, monster(1150.0));
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(NUKE, None)]);
    // Refused: held for A only.
    w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(50), 0x10));
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(400)).is_empty());
    let h = holds(&bot);
    assert!(h.len() == 1 && h[0].contains("for this target"), "{h:?}");
    w.ents.get_mut(&A).unwrap().dead = true;
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(600)), vec![cmd::select(B), cmd::skill(NUKE, None)]);
    // B dies mid-cast (3 s): the character is free at once.
    w.ents.get_mut(&B).unwrap().dead = true;
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(1000)), vec![cmd::select(C), cmd::skill(NUKE, None)]);
}

// ── targets ─────────────────────────────────────────────────────────────────

#[test]
fn an_attacker_must_be_a_monster() {
    let (mut w, r, p) = setup();
    w.ents.clear();
    const P: u32 = 400_009;
    // A game id that hit the character a moment ago is a player now.
    let mut player = monster(1050.0);
    player.kind = Kind::Player;
    player.name = Some("Someone".into());
    w.ents.insert(P, player);
    let t0 = Instant::now();
    w.combat.attackers.insert(P, t0);
    let mut bot = Bot::new(p, w.me.pos);
    let f = bot.tick(&w, &r, None, t0);
    assert_eq!(bot.target, None);
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn an_attacker_that_cannot_be_damaged_is_left_alone_too() {
    let (mut w, r, mut p) = setup();
    p.target_timeout_s = 2;
    p.classes.insert("normal".into(), false);
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    let mut t = t0;
    let mut dropped = None;
    while t < t0 + Duration::from_secs(14) {
        w.combat.attackers.insert(A, t);
        bot.tick(&w, &r, None, t);
        if dropped.is_none() && bot.target.is_none() && t > t0 {
            dropped = Some(t);
        }
        if let Some(d) = dropped {
            assert_eq!(bot.target, None, "{:?}", bot.events);
            let _ = d;
        }
        t += Duration::from_millis(500);
    }
    assert!(dropped.is_some_and(|d| d <= t0 + Duration::from_millis(2500)), "{:?}", bot.events);
}

#[test]
fn a_target_timeout_of_zero_drops_at_once() {
    let (w, r, mut p) = setup();
    p.target_timeout_s = 0;
    let mut bot = Bot::new(p, w.me.pos);
    let t0 = Instant::now();
    bot.tick(&w, &r, None, t0);
    // The next tick the fight looks at its target (free of the 0.5 s cast).
    bot.tick(&w, &r, None, t0 + Duration::from_millis(600));
    assert_eq!(bot.target, None);
    assert!(bot.events.iter().any(|e| e.contains("HP unchanged")), "{:?}", bot.events);
}

#[test]
fn a_carried_member_hit_by_one_it_may_not_take_stays() {
    let (mut w, r, mut p) = setup();
    p.center = Some(at(2200.0));
    let t0 = Instant::now();
    // Hit by a monster out of reach (three times the chase distance).
    w.ents.get_mut(&A).unwrap().pos = at(1000.0 + 3.0 * p.chase);
    w.combat.attackers.insert(A, t0);
    let mut bot = Bot::new(p, at(2200.0));
    bot.group = Some(nix_native::groups::View {
        leader: "Carrier".into(),
        members: vec!["Carrier".into(), "CombatTest".into()],
        lead: false,
        min: 10,
        max: 80,
        leader_spot: None,
        carry: true,
        away: vec![],
    });
    let f = bot.tick(&w, &r, None, t0);
    assert!(f.iter().all(|x| x.0 != 0x0009), "{f:?}");
    assert!(bot.walk.is_none() && bot.target.is_none(), "{:?}", bot.events);
}

// ── buffs and imbue ─────────────────────────────────────────────────────────

#[test]
fn group_zero_means_the_references_group() {
    let (mut w, mut r, mut p) = setup();
    const BUFF_L2: u32 = BUFF + 100;
    const IMBUE_L2: u32 = IMBUE + 100;
    r.local.skills.insert(BUFF_L2, SkillRef { group: 672, level: 2, name: "Guard II".into(), duration_ms: 60_000, ..Default::default() });
    r.local.skills.insert(IMBUE_L2, SkillRef { group: 334, level: 2, name: "Imbue II".into(), duration_ms: 3000, ..Default::default() });
    p.buffs = vec![(BUFF, 0, 3)];
    p.imbue = Some((IMBUE, 0));
    let t0 = Instant::now();
    // Other levels of both groups are on.
    w.combat.buffs.insert(1, (BUFF_L2, Some(t0 + Duration::from_secs(50))));
    w.combat.buffs.insert(2, (IMBUE_L2, Some(t0 + Duration::from_secs(2))));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(STRIKE, Some(A))]);
}

#[test]
fn a_ground_buff_is_never_cast() {
    let (mut w, mut r, p) = buff_world();
    w.ents.clear();
    r.local.skills.get_mut(&BUFF).unwrap().ground = true;
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = Instant::now();
    assert_eq!(count(&mut bot, &w, &r, &mut t, 50, &cmd::skill(BUFF, None)), 0);
}

#[test]
fn a_buff_the_weapon_cycle_cast_waits_like_one_cast_here() {
    let (mut w, r, p) = weapon_world(true);
    w.ents.clear();
    let t0 = Instant::now();
    // The cycle's cast was accepted, but the effect never shows.
    w.combat.last_cast_accept = Some((t0, BUFF));
    let mut bot = Bot::new(p, w.me.pos);
    let mut t = t0;
    let mut cycle_at = None;
    while t < t0 + Duration::from_secs(25) {
        t += Duration::from_millis(500);
        bot.tick(&w, &r, None, t);
        if cycle_at.is_none() && bot.events.iter().any(|e| e.contains("weapon cycle for")) {
            cycle_at = Some(t.duration_since(t0).as_secs_f32());
        }
    }
    assert!(cycle_at.is_some_and(|s| s >= 10.0), "{cycle_at:?} {:?}", bot.events);
}

#[test]
fn the_imbue_and_the_basic_attack_count_for_the_cast_gap() {
    let (w, r, mut p) = setup();
    p.cast_gap_ms = 1000;
    imbue_profile(&mut p);
    let t0 = Instant::now();
    let mut bot = Bot::new(p.clone(), w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::skill(IMBUE, None)]);
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(500)).is_empty());
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(1000)), vec![cmd::skill(STRIKE, Some(A))]);
    // The basic attack, then the skill ready at 0.3 s: not before the gap.
    let (mut w, r, mut p) = setup();
    p.cast_gap_ms = 1000;
    p.normal_attack = true;
    w.combat.ready_at.insert(STRIKE, t0 + Duration::from_millis(300));
    let mut bot = Bot::new(p, w.me.pos);
    assert_eq!(bot.tick(&w, &r, None, t0), vec![cmd::select(A), cmd::attack(A)]);
    assert!(bot.tick(&w, &r, None, t0 + Duration::from_millis(500)).is_empty());
    assert_eq!(bot.tick(&w, &r, None, t0 + Duration::from_millis(1000)), vec![cmd::skill(STRIKE, Some(A))]);
}
