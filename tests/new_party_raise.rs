//! SPEC §2 acceptance tests: raising fallen members (raise.rs). Walks use a flat test ground through
//! `Rescuer::step_on`; the line of casters goes through `party::Party::resurrect`.

use std::time::{Duration, Instant};

use nix_native::{
    cmd,
    nav::Avoid,
    party::{self, CorpseLine, Party, PartySettings},
    raise::{self, Order, Rescue, Rescuer},
    refs::{self, RefView, SkillRef},
    walk::Ground,
    wire::Pos,
    world::{Entity, Kind, World},
};

const ME: u32 = 100;
const OAK: u32 = 50;
const PINE: u32 = 60;
const RAISE: u32 = 9003;

/// Open ground: the way is the straight line.
struct Flat;
impl Ground for Flat {
    fn serial(&self) -> u64 {
        1
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        Some((p.x, p.z))
    }
    fn plan(&self, _: &Pos, to: &Pos, _: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        Some(vec![*to])
    }
    fn leg_point(&self, _: &Pos, _: &Pos, _: f32) -> Option<Pos> {
        None
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

/// Ground with no way through.
struct Walled;
impl Ground for Walled {
    fn serial(&self) -> u64 {
        2
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        Some((p.x, p.z))
    }
    fn plan(&self, _: &Pos, _: &Pos, _: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        Some(vec![])
    }
    fn leg_point(&self, _: &Pos, _: &Pos, _: f32) -> Option<Pos> {
        None
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn home() -> Pos {
    at(100.0)
}

fn player(name: &str, x: f32, dead: bool) -> Entity {
    Entity { ref_id: 1907, kind: Kind::Player, pos: at(x), name: Some(name.into()), hp: None, dead, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None }
}

fn row(id: u32, name: &str, status: u8) -> Vec<u8> {
    let mut p = vec![0x37];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&(name.len() as u16).to_le_bytes());
    p.extend_from_slice(name.as_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(40);
    p.push(status);
    p.extend_from_slice(&25256u16.to_le_bytes());
    for v in [100i16, 0, 450] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

/// Members: (id, name, status), we last.
fn party(w: &mut World, r: &RefView, members: &[(u32, &str, u8)]) {
    let mut p = vec![3];
    p.extend_from_slice(&ME.to_le_bytes());
    p.push(3);
    p.push(members.len() as u8 + 1);
    for (id, n, s) in members {
        p.extend_from_slice(&row(*id, n, *s));
    }
    p.extend_from_slice(&row(ME, "Cedar", 0xAA));
    w.apply(0x35D6, &p, r);
}

fn raise_skill(mastery_level: u32, level: u32, range: u32, action_ms: u32, mp: u32) -> SkillRef {
    SkillRef { group: 70, level, mastery_level, name: "Raise".into(), target_required: true, targets: 128, range, action_ms, mp, ..Default::default() }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.skills.insert(RAISE, raise_skill(30, 3, 150, 0, 100));
    r
}

/// Oak lies dead at `x`.
fn world(r: &RefView, x: f32) -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "Cedar".into();
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 500;
    w.me.max_mp = 1000;
    w.me.pos = home();
    w.combat.learned = vec![RAISE];
    w.ents.insert(OAK, player("Oak", x, true));
    party(w_ref(&mut w), r, &[(OAK, "Oak", 0xA0)]);
    w
}

fn w_ref(w: &mut World) -> &mut World {
    w
}

fn set() -> PartySettings {
    PartySettings { auto_res: true, res_radius: 600.0, ..Default::default() }
}

struct Run {
    rs: Rescuer,
    message: String,
    notices: Vec<String>,
    t0: Instant,
}

impl Run {
    fn new() -> Run {
        Run { rs: Rescuer::default(), message: String::new(), notices: vec![], t0: Instant::now() }
    }
    fn step_with<G: Ground>(&mut self, w: &World, r: &RefView, set: &PartySettings, g: Option<&G>, ms: u64) -> Rescue {
        let home = home();
        let v = raise::View { w, refs: r, set, home: &home, nav: None, casting: false, may_cast: true, now: self.t0 + Duration::from_millis(ms) };
        self.rs.step_on(&v, g, &CorpseLine::default(), &mut self.message, &mut self.notices)
    }
    fn step(&mut self, w: &World, r: &RefView, ms: u64) -> Rescue {
        self.step_with(w, r, &set(), Some(&Flat), ms)
    }
}

fn is_raise(x: &Rescue, gid: u32) -> bool {
    matches!(&x.order, Some(Order::Raise { gid: g, .. }) if *g == gid)
}

fn walk_to(x: &Rescue) -> Option<Pos> {
    match &x.order {
        Some(Order::Walk(p)) => Some(*p),
        _ => None,
    }
}

fn hold() -> Rescue {
    Rescue { hold: true, ..Default::default() }
}

/// 1. The skill asking the highest mastery level, then rank, then id.
#[test]
fn the_best_raise_is_by_mastery_then_rank_then_id() {
    let mut r = refs();
    r.local.skills.insert(5001, raise_skill(40, 9, 150, 0, 0));
    r.local.skills.insert(5002, raise_skill(70, 2, 150, 0, 0));
    r.local.skills.insert(5003, raise_skill(70, 1, 150, 0, 0));
    // An attack and a self buff that carries the corpse bit are no raises.
    r.local.skills.insert(5004, SkillRef { targets: 4, target_required: true, mastery_level: 99, ..Default::default() });
    r.local.skills.insert(5005, SkillRef { targets: 128, target_required: false, mastery_level: 99, ..Default::default() });
    let mut w = world(&r, 200.0);
    w.combat.learned = vec![5001, 5002, 5003, 5004, 5005];
    let got = Run::new().step(&w, &r, 0);
    assert_eq!(got.order, Some(Order::Raise { gid: OAK, select: cmd::select(OAK), skill: cmd::skill(5002, Some(OAK)) }));
    r.local.skills.insert(5006, raise_skill(70, 2, 150, 0, 0));
    w.combat.learned.push(5006);
    assert!(matches!(Run::new().step(&w, &r, 0).order, Some(Order::Raise { skill, .. }) if skill == cmd::skill(5006, Some(OAK))), "alike: the higher id");
}

/// 2. In reach: at once; held for the action time and half a second; once per window.
#[test]
fn a_cast_holds_the_hunt_and_waits_the_window() {
    let mut r = refs();
    r.local.skills.insert(RAISE, raise_skill(30, 3, 150, 2000, 100));
    let w = world(&r, 220.0);
    let mut run = Run::new();
    let got = run.step(&w, &r, 0);
    assert_eq!(got, Rescue { hold: true, order: Some(Order::Raise { gid: OAK, select: cmd::select(OAK), skill: cmd::skill(RAISE, Some(OAK)) }), gave_up: None });
    assert!(run.notices.iter().any(|n| n.contains("Oak")), "{:?}", run.notices);
    assert_eq!(run.step(&w, &r, 2400), hold());
    assert_eq!(run.step(&w, &r, 2600), Rescue::default());
    let window = party::RES_WINDOW.as_millis() as u64;
    assert_eq!(run.step(&w, &r, window - 500), Rescue::default());
    assert!(is_raise(&run.step(&w, &r, window + 100), OAK));
}

/// Held as long as the character casts; the action time is 6 s when unknown.
#[test]
fn the_hold_lasts_while_casting_and_six_seconds_by_default() {
    let r = refs();
    let w = world(&r, 220.0);
    let mut run = Run::new();
    assert!(is_raise(&run.step(&w, &r, 0), OAK));
    assert_eq!(run.step(&w, &r, 6400), hold());
    let home = home();
    let v = raise::View { w: &w, refs: &r, set: &set(), home: &home, nav: None, casting: true, may_cast: true, now: run.t0 + Duration::from_secs(8) };
    assert_eq!(run.rs.step_on(&v, Some(&Flat), &CorpseLine::default(), &mut run.message, &mut run.notices), hold());
    assert_eq!(run.step(&w, &r, 8100), Rescue::default());
}

/// 3. Up and dead again after the offer: a new cast.
#[test]
fn a_member_up_and_down_again_is_raised_anew() {
    let r = refs();
    let mut w = world(&r, 220.0);
    let mut run = Run::new();
    assert!(is_raise(&run.step(&w, &r, 0), OAK));
    party(&mut w, &r, &[(OAK, "Oak", 0xAA)]);
    w.ents.insert(OAK, player("Oak", 220.0, false));
    run.step(&w, &r, 5000);
    party(&mut w, &r, &[(OAK, "Oak", 0xA0)]);
    w.ents.insert(OAK, player("Oak", 220.0, true));
    assert!(is_raise(&run.step(&w, &r, 7000), OAK));
    // Never seen up: no second cast within the window.
    let w = world(&r, 220.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    assert_eq!(run.step(&w, &r, 7000), Rescue::default());
}

/// 4. Out of reach: walk, cast in reach, walk back, free near home.
#[test]
fn it_walks_out_casts_and_walks_back() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    let first = run.step(&w, &r, 0);
    assert!(first.hold && walk_to(&first).is_some(), "{first:?}");
    assert_eq!(run.notices.len(), 1);
    assert!(run.notices[0].contains("Oak"), "{:?}", run.notices);
    // Moves at least 0.9 s apart.
    assert_eq!(run.step(&w, &r, 500), hold());
    w.me.pos = at(300.0);
    assert!(walk_to(&run.step(&w, &r, 1000)).is_some());
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step(&w, &r, 2000), OAK), "140 away, reach 145");
    assert_eq!(run.step(&w, &r, 8000), hold(), "the cast's hold");
    let back = run.step(&w, &r, 8600);
    assert!(back.hold && walk_to(&back).is_some_and(|p| p.dist(&home()).unwrap() < 1.0), "{back:?}");
    w.me.pos = at(200.0);
    assert!(run.step(&w, &r, 9600).hold);
    w.me.pos = at(110.0);
    assert_eq!(run.step(&w, &r, 10_600), Rescue::default());
    assert!(run.notices.iter().any(|n| n.contains("home")), "{:?}", run.notices);
}

/// No move while the character casts; the hunt waits.
#[test]
fn no_move_while_casting() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    assert!(walk_to(&run.step(&w, &r, 0)).is_some());
    w.me.pos = at(250.0);
    let home = home();
    let v = raise::View { w: &w, refs: &r, set: &set(), home: &home, nav: None, casting: true, may_cast: true, now: run.t0 + Duration::from_secs(2) };
    assert_eq!(run.rs.step_on(&v, Some(&Flat), &CorpseLine::default(), &mut run.message, &mut run.notices), hold());
    assert!(walk_to(&run.step(&w, &r, 3000)).is_some());
}

/// The home of a trip is the hunting spot when it began.
#[test]
fn the_trip_goes_back_to_where_it_began() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    assert!(walk_to(&run.step(&w, &r, 0)).is_some());
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step(&w, &r, 1000), OAK));
    // The bot's spot moved meanwhile: the trip still goes back to x 100.
    let elsewhere = at(900.0);
    let v = raise::View { w: &w, refs: &r, set: &set(), home: &elsewhere, nav: None, casting: false, may_cast: true, now: run.t0 + Duration::from_secs(8) };
    let back = run.rs.step_on(&v, Some(&Flat), &CorpseLine::default(), &mut run.message, &mut run.notices);
    assert_eq!(walk_to(&back), Some(home()));
}

/// 5. A corpse beyond the radius of the spot: nothing, though the character stands by it.
#[test]
fn a_corpse_outside_the_radius_is_left() {
    let r = refs();
    let mut w = world(&r, 750.0);
    w.me.pos = at(700.0);
    let mut run = Run::new();
    for ms in [0, 1000, 5000] {
        assert_eq!(run.step(&w, &r, ms), Rescue::default());
    }
}

/// 6. Raised by another mid-walk: turned round, no cast.
#[test]
fn raised_by_another_it_turns_round() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    assert!(walk_to(&run.step(&w, &r, 0)).is_some());
    w.me.pos = at(300.0);
    party(&mut w, &r, &[(OAK, "Oak", 0xAA)]);
    w.ents.insert(OAK, player("Oak", 500.0, false));
    let got = run.step(&w, &r, 1000);
    assert_eq!(walk_to(&got), Some(home()), "{got:?}");
    assert!(run.notices.iter().any(|n| n.contains("turned round")), "{:?}", run.notices);
    // The member up by its health alone (the body not yet drawn standing): turned round too.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(300.0);
    party(&mut w, &r, &[(OAK, "Oak", 0xA5)]);
    assert_eq!(walk_to(&run.step(&w, &r, 1000)), Some(home()));
    // The corpse leaving view, or the radius, turns it round too.
    for change in 0..2 {
        let mut w = world(&r, 500.0);
        let mut run = Run::new();
        run.step(&w, &r, 0);
        w.me.pos = at(300.0);
        if change == 0 {
            w.ents.remove(&OAK);
        } else {
            w.ents.insert(OAK, player("Oak", 800.0, true));
        }
        assert_eq!(walk_to(&run.step(&w, &r, 1000)), Some(home()), "change {change}");
    }
}

/// 7. Standing still 13 s on the way out: turned round, and the member rests about a minute.
#[test]
fn no_headway_turns_round_and_rests_the_member() {
    let r = refs();
    let mut w = world(&r, 500.0);
    w.me.pos = at(150.0);
    let mut run = Run::new();
    let mut turned = None;
    for s in 0..=14u64 {
        let got = run.step(&w, &r, s * 1000);
        if walk_to(&got) == Some(home()) {
            turned = Some(s * 1000);
            break;
        }
        assert!(got.hold, "{s}: {got:?}");
    }
    let turned = turned.expect("turned round");
    assert!((12_000..=13_000).contains(&turned), "{turned}");
    w.me.pos = home();
    assert_eq!(run.step(&w, &r, turned + 1000), Rescue::default());
    assert_eq!(run.step(&w, &r, turned + 40_000), Rescue::default(), "rests");
    assert!(walk_to(&run.step(&w, &r, turned + 70_000)).is_some(), "tried again");
    // Raised and dead again meanwhile: at once.
    let mut w = world(&r, 500.0);
    w.me.pos = at(150.0);
    let mut run = Run::new();
    for s in 0..=13u64 {
        run.step(&w, &r, s * 1000);
    }
    w.me.pos = home();
    run.step(&w, &r, 14_000);
    party(&mut w, &r, &[(OAK, "Oak", 0xAA)]);
    run.step(&w, &r, 15_000);
    party(&mut w, &r, &[(OAK, "Oak", 0xA0)]);
    assert!(walk_to(&run.step(&w, &r, 16_000)).is_some());
}

/// Over 30 s on the way out, though moving: turned round.
#[test]
fn a_long_walk_out_turns_round() {
    let r = refs();
    let mut w = world(&r, 650.0);
    let mut run = Run::new();
    let mut x = 100.0;
    let mut turned = None;
    for s in 0..=32u64 {
        // Moving 4 a second: progress, but slow.
        x += 4.0;
        w.me.pos = at(x);
        if walk_to(&run.step(&w, &r, s * 1000)) == Some(home()) {
            turned = Some(s);
            break;
        }
    }
    assert!(turned.is_some_and(|s| (30..=31).contains(&s)), "{turned:?}");
}

/// 8. No headway on the way back: gave up. No route: held, no giving up for a while.
#[test]
fn no_headway_back_gives_up_and_no_route_holds() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step(&w, &r, 1000), OAK));
    let mut gave = None;
    for s in 8..=25u64 {
        let got = run.step(&w, &r, s * 1000);
        if got.gave_up.is_some() {
            gave = Some(s);
            break;
        }
        assert!(got.hold);
    }
    // The hold ended at 7.5 s: 12 s still after it.
    assert!(gave.is_some_and(|s| (19..=21).contains(&s)), "{gave:?}");
    // No route out, or back, for 5 s: held.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    for s in 0..=5u64 {
        let got = run.step_with(&w, &r, &set(), Some(&Walled), s * 1000);
        assert_eq!(got, hold(), "out {s}");
    }
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step_with(&w, &r, &set(), Some(&Walled), 6000), OAK));
    for s in 13..=18u64 {
        assert_eq!(run.step_with(&w, &r, &set(), Some(&Walled), s * 1000), hold(), "back {s}");
    }
    // No collision data at all: held as well.
    let w = world(&r, 500.0);
    let mut run = Run::new();
    assert_eq!(run.step_with::<Flat>(&w, &r, &set(), None, 0), hold());
}

/// 9. MP: no walk begins; on the way it walks on, holds at the corpse, goes home after 13 s still.
#[test]
fn short_of_mp() {
    let r = refs();
    let mut w = world(&r, 500.0);
    w.me.mp = 50;
    let mut run = Run::new();
    assert_eq!(run.step(&w, &r, 0), Rescue::default(), "no walk");
    assert!(run.message.contains("MP"), "{}", run.message);
    // MP percent counts: 100 + 10% of 1000 = 200.
    let mut r2 = refs();
    r2.local.skills.insert(RAISE, SkillRef { mp_percent: 10, ..raise_skill(30, 3, 150, 0, 100) });
    let mut w2 = world(&r2, 220.0);
    w2.me.mp = 150;
    assert_eq!(Run::new().step(&w2, &r2, 0), Rescue::default());
    w2.me.mp = 200;
    assert!(is_raise(&Run::new().step(&w2, &r2, 0), OAK));
    // Short once on the way.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    assert!(walk_to(&run.step(&w, &r, 0)).is_some());
    w.me.mp = 50;
    w.me.pos = at(250.0);
    assert!(walk_to(&run.step(&w, &r, 1000)).is_some(), "walks on");
    w.me.pos = at(360.0);
    let mut home_at = None;
    for s in 2..=16u64 {
        let got = run.step(&w, &r, s * 1000);
        assert!(!is_raise(&got, OAK));
        if walk_to(&got) == Some(home()) {
            home_at = Some(s);
            break;
        }
        assert_eq!(got, hold(), "{s}");
    }
    assert!(home_at.is_some_and(|s| (13..=15).contains(&s)), "{home_at:?}");
    // MP back after 5 s: the cast.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.mp = 50;
    w.me.pos = at(360.0);
    assert_eq!(run.step(&w, &r, 1000), hold());
    w.me.mp = 500;
    assert!(is_raise(&run.step(&w, &r, 6000), OAK));
}

/// A cooldown and the cast gap keep the cast back and no walk is begun.
#[test]
fn cooldown_and_cast_gap_hold_the_cast() {
    let r = refs();
    let mut w = world(&r, 220.0);
    let t0 = Instant::now();
    w.combat.ready_at.insert(nix_native::world::cooldown_key(&r, RAISE), t0 + Duration::from_secs(3));
    let mut run = Run { t0, ..Run::new() };
    assert_eq!(run.step(&w, &r, 0), Rescue::default());
    assert!(is_raise(&run.step(&w, &r, 3000), OAK));
    let w = world(&r, 220.0);
    let home = home();
    let v = raise::View { w: &w, refs: &r, set: &set(), home: &home, nav: None, casting: false, may_cast: false, now: t0 };
    let (mut m, mut n) = (String::new(), vec![]);
    assert_eq!(Rescuer::default().step_on(&v, Some(&Flat), &CorpseLine::default(), &mut m, &mut n), Rescue::default());
    let v = raise::View { casting: true, may_cast: true, ..v };
    assert_eq!(Rescuer::default().step_on(&v, Some(&Flat), &CorpseLine::default(), &mut m, &mut n), Rescue::default());
}

/// 10. autoRes off mid-walk: one stop where it stands, then free.
#[test]
fn auto_res_off_mid_walk_stops_once() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(250.0);
    let off = PartySettings { auto_res: false, ..set() };
    let got = run.step_with(&w, &r, &off, Some(&Flat), 1000);
    assert_eq!(got, Rescue { hold: false, order: Some(Order::Walk(at(250.0))), gave_up: None });
    assert_eq!(run.step_with(&w, &r, &off, Some(&Flat), 2000), Rescue::default());
    // On again: the member counts as offered just then.
    assert_eq!(run.step(&w, &r, 3000), Rescue::default());
    // No raising skill learned: likewise, and the line says so.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.combat.learned.clear();
    assert!(walk_to(&run.step(&w, &r, 1000)).is_some());
    assert_eq!(run.step(&w, &r, 2000), Rescue::default());
    assert!(run.message.contains("no raising skill"), "{}", run.message);
}

/// 11. Two down in reach: one per hold.
#[test]
fn two_corpses_are_raised_one_after_the_other() {
    let r = refs();
    let mut w = world(&r, 200.0);
    w.ents.insert(PINE, player("Pine", 180.0, true));
    party(&mut w, &r, &[(OAK, "Oak", 0xA0), (PINE, "Pine", 0x00)]);
    let mut run = Run::new();
    let first = run.step(&w, &r, 0);
    assert!(is_raise(&first, OAK), "{first:?}");
    assert_eq!(run.step(&w, &r, 3000), hold());
    assert!(is_raise(&run.step(&w, &r, 6600), PINE));
}

/// 12. Two living members ahead by id: two steps of CASTER_STEP first.
#[test]
fn two_ahead_in_line_wait_two_steps() {
    let r = refs();
    let mut w = world(&r, 200.0);
    w.ents.insert(10, player("Ash", 120.0, false));
    w.ents.insert(11, player("Yew", 130.0, false));
    party(&mut w, &r, &[(OAK, "Oak", 0xA0), (10, "Ash", 0xAA), (11, "Yew", 0xAA)]);
    let set = set();
    let mut p = Party::default();
    let t0 = Instant::now();
    let step = party::CASTER_STEP;
    for t in [Duration::ZERO, step, step * 2 - Duration::from_millis(100)] {
        assert_eq!(p.resurrect(&w, &r, &set, &home(), None, false, true, t0 + t), Rescue::default(), "{t:?}");
    }
    assert!(p.raising.contains("2 ahead") && p.raising.contains("Oak"), "{}", p.raising);
    assert!(is_raise(&p.resurrect(&w, &r, &set, &home(), None, false, true, t0 + step * 2), OAK));
}

/// 13. Dying mid-walk: free; up again, no walk goes on.
#[test]
fn dying_mid_walk_ends_it() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.dead = true;
    assert_eq!(run.step(&w, &r, 1000), Rescue::default());
    w.me.dead = false;
    w.me.pos = at(5000.0);
    w.ents.remove(&OAK);
    assert_eq!(run.step(&w, &r, 2000), Rescue::default());
    // Between places likewise, and `drop_it` frees a held hunt.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.combat.teleporting = true;
    assert_eq!(run.step(&w, &r, 1000), Rescue::default());
    let w = world(&r, 220.0);
    let mut run = Run::new();
    assert!(is_raise(&run.step(&w, &r, 0), OAK));
    run.rs.drop_it();
    assert_eq!(run.step(&w, &r, 1000), Rescue::default());
}

/// 14. A corpse whose member is not at 0, a member at 0 with no corpse, one drawn standing: nothing.
#[test]
fn only_a_dead_member_with_a_corpse_is_raised() {
    let r = refs();
    let mut w = world(&r, 200.0);
    party(&mut w, &r, &[(OAK, "Oak", 0xA5)]);
    assert_eq!(Run::new().step(&w, &r, 0), Rescue::default());
    let mut w = world(&r, 200.0);
    w.ents.remove(&OAK);
    assert_eq!(Run::new().step(&w, &r, 0), Rescue::default());
    let mut w = world(&r, 200.0);
    w.ents.insert(OAK, player("Oak", 200.0, false));
    assert_eq!(Run::new().step(&w, &r, 0), Rescue::default());
}

// ───────────────────────────── findings ─────────────────────────────

/// Ground with no way to the place itself, only to within the arrival distance of it.
struct Near;
impl Ground for Near {
    fn serial(&self) -> u64 {
        3
    }
    fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        Some((p.x, p.z))
    }
    fn plan(&self, from: &Pos, to: &Pos, arrival: f32, _: &[Avoid], _: usize) -> Option<Vec<Pos>> {
        if arrival <= 0.0 {
            return Some(vec![]);
        }
        let k = arrival / (to.x - from.x).abs().max(1.0);
        Some(vec![Pos { x: to.x - (to.x - from.x) * k, ..*to }])
    }
    fn leg_point(&self, _: &Pos, _: &Pos, _: f32) -> Option<Pos> {
        None
    }
    fn detour(&self, _: &Pos, _: &Pos, _: f32, _: f32) -> Option<Pos> {
        None
    }
}

impl Run {
    #[allow(clippy::too_many_arguments)]
    fn step_v(&mut self, w: &World, r: &RefView, set: &PartySettings, home: &Pos, casting: bool, may_cast: bool, ms: u64) -> Rescue {
        let v = raise::View { w, refs: r, set, home, nav: None, casting, may_cast, now: self.t0 + Duration::from_millis(ms) };
        self.rs.step_on(&v, Some(&Flat), &CorpseLine::default(), &mut self.message, &mut self.notices)
    }
}

/// M1: held by HP for a minute of steps 0.3 s apart: one notice; again only after it had ended.
#[test]
fn pressure_is_told_once() {
    let r = refs();
    let mut w = world(&r, 220.0);
    w.me.hp = 500;
    let mut run = Run::new();
    for n in (0..60_000).step_by(300) {
        assert_eq!(run.step(&w, &r, n), Rescue::default());
    }
    assert_eq!(run.notices.len(), 1, "{:?}", run.notices);
    assert!(!run.notices[0].contains('%'), "numbers stay in the state line: {:?}", run.notices);
    assert!(run.message.contains("HP 50%"), "{}", run.message);
    // It ends (MP holds the cast now, which is not told), and comes back: told again.
    w.me.hp = 1000;
    w.me.mp = 50;
    run.step(&w, &r, 60_000);
    w.me.hp = 500;
    for n in (60_300..70_000).step_by(300) {
        run.step(&w, &r, n);
    }
    assert_eq!(run.notices.len(), 2, "{:?}", run.notices);
}

/// M1: casting, the cast gap, the 0.7 s, cooldown and MP are not in the log.
#[test]
fn short_waits_are_not_told() {
    let r = refs();
    let home = home();
    let t0 = Instant::now();
    for case in 0..4 {
        let mut w = world(&r, 220.0);
        if case == 2 {
            w.combat.ready_at.insert(nix_native::world::cooldown_key(&r, RAISE), t0 + Duration::from_secs(120));
        }
        if case == 3 {
            w.me.mp = 50;
        }
        let mut run = Run { t0, ..Run::new() };
        for n in (0..60_000).step_by(300) {
            assert_eq!(run.step_v(&w, &r, &set(), &home, case == 0, case != 1, n), Rescue::default(), "case {case}");
        }
        assert!(run.notices.is_empty(), "case {case}: {:?}", run.notices);
        assert!(!run.message.is_empty());
    }
    // The 0.7 s after a cast cut short by another order.
    let mut w = world(&r, 220.0);
    w.ents.insert(PINE, player("Pine", 180.0, true));
    party(&mut w, &r, &[(OAK, "Oak", 0xA0), (PINE, "Pine", 0x00)]);
    let mut run = Run::new();
    assert!(is_raise(&run.step(&w, &r, 0), OAK));
    let before = run.notices.len();
    run.rs.drop_it();
    assert_eq!(run.step(&w, &r, 300), Rescue::default());
    assert_eq!(run.step(&w, &r, 600), Rescue::default(), "no other try for 0.7 s");
    assert_eq!(run.notices.len(), before);
    assert!(is_raise(&run.step(&w, &r, 700), PINE));
}

/// S2: pressure comes first in the state line, before casting, the gap and MP.
#[test]
fn pressure_is_the_reason_given() {
    let r = refs();
    let mut w = world(&r, 220.0);
    w.me.hp = 300;
    w.me.mp = 50;
    let mut run = Run::new();
    run.step_v(&w, &r, &set(), &home(), true, false, 0);
    assert!(run.message.contains("HP 30%"), "{}", run.message);
}

/// M1: in reach on a trip, pressure told once.
#[test]
fn pressure_at_the_corpse_is_told_once() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(360.0);
    w.me.hp = 500;
    let start = run.notices.len();
    for n in (300..10_000).step_by(300) {
        assert_eq!(run.step(&w, &r, n), hold());
    }
    assert_eq!(run.notices.len() - start, 1, "{:?}", run.notices);
    assert!(run.message.contains("HP 50%"), "{}", run.message);
}

/// M1: the place in line, told once per member, again after it had ended.
#[test]
fn the_line_is_told_once() {
    let r = refs();
    let mut w = world(&r, 200.0);
    let ahead = |w: &mut World| {
        w.ents.insert(10, player("Ash", 120.0, false));
        w.ents.insert(11, player("Yew", 130.0, false));
    };
    ahead(&mut w);
    party(&mut w, &r, &[(OAK, "Oak", 0xA0), (10, "Ash", 0xAA), (11, "Yew", 0xAA)]);
    let set = set();
    let mut p = Party::default();
    let t0 = Instant::now();
    for n in (0..5000).step_by(300) {
        assert_eq!(p.resurrect(&w, &r, &set, &home(), None, false, true, ms(t0, n)), Rescue::default());
    }
    assert_eq!(p.notices.len(), 1, "{:?}", p.notices);
    assert!(!p.notices[0].contains("ahead"), "{:?}", p.notices);
    // Nobody ahead for a step (MP holds the cast, untold), then two again: told again.
    w.ents.remove(&10);
    w.ents.remove(&11);
    w.me.mp = 50;
    p.resurrect(&w, &r, &set, &home(), None, false, true, ms(t0, 5000));
    ahead(&mut w);
    for n in (5300..10_000).step_by(300) {
        p.resurrect(&w, &r, &set, &home(), None, false, true, ms(t0, n));
    }
    assert_eq!(p.notices.len(), 2, "{:?}", p.notices);
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

/// S3: home again, the same step looks for the next member.
#[test]
fn at_home_the_next_member_at_once() {
    let r = refs();
    let mut w = world(&r, 500.0);
    w.ents.insert(PINE, player("Pine", 120.0, true));
    party(&mut w, &r, &[(OAK, "Oak", 0xA0), (PINE, "Pine", 0x00)]);
    // Pine lies in reach, but Oak comes first in the list.
    w.me.pos = at(300.0);
    let mut run = Run::new();
    assert!(walk_to(&run.step(&w, &r, 0)).is_some());
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step(&w, &r, 1000), OAK));
    assert!(walk_to(&run.step(&w, &r, 8000)).is_some(), "walks back");
    w.me.pos = at(105.0);
    assert!(is_raise(&run.step(&w, &r, 9000), PINE), "{:?}", run.notices);
}

/// S4: a dead monster under the corpse's old object id is not the corpse.
#[test]
fn the_trip_checks_the_corpse_is_still_that_player() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(300.0);
    w.ents.insert(OAK, Entity { kind: Kind::Monster, name: None, ..player("Oak", 500.0, true) });
    assert_eq!(walk_to(&run.step(&w, &r, 1000)), Some(home()));
    // Another player's body under that id likewise.
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(300.0);
    w.ents.insert(OAK, player("Elm", 500.0, true));
    assert_eq!(walk_to(&run.step(&w, &r, 1000)), Some(home()));
}

/// Reach is the range less 5, 150 without one, and never under 1.
#[test]
fn reach_is_the_range_less_drift() {
    assert_eq!(raise::reach(&raise_skill(1, 1, 150, 0, 0)), 145.0);
    assert_eq!(raise::reach(&raise_skill(1, 1, 0, 0, 0)), 145.0);
    assert_eq!(raise::reach(&raise_skill(1, 1, 3, 0, 0)), 1.0);
    let r = refs();
    assert!(walk_to(&Run::new().step(&world(&r, 246.0), &r, 0)).is_some(), "146 away: a walk");
    assert!(is_raise(&Run::new().step(&world(&r, 245.0), &r, 0), OAK), "145 away: the cast");
}

/// A body drawn standing on the way out turns the walk round.
#[test]
fn a_standing_body_turns_the_trip_round() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(300.0);
    w.ents.insert(OAK, player("Oak", 500.0, false));
    assert_eq!(walk_to(&run.step(&w, &r, 1000)), Some(home()));
}

/// The radius is from the trip's home, not from a spot that moved since.
#[test]
fn the_trip_radius_is_from_its_home() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(300.0);
    let moved = at(-300.0);
    let got = run.step_v(&w, &r, &set(), &moved, false, true, 1000);
    assert_eq!(walk_to(&got), Some(at(500.0)), "on to the corpse");
}

/// The way back has its own 30 s.
#[test]
fn the_way_back_has_fresh_clocks() {
    let r = refs();
    let mut w = world(&r, 640.0);
    let mut run = Run::new();
    let mut z = 450.0;
    // Out for 25 s, moving sideways (headway, no arrival).
    for s in 0..=25u64 {
        z += 4.0;
        w.me.pos = Pos { z, ..at(200.0) };
        assert!(run.step(&w, &r, s * 1000).gave_up.is_none());
    }
    w.ents.remove(&OAK);
    let mut gave = None;
    for s in 26..=70u64 {
        z += 4.0;
        w.me.pos = Pos { z, ..at(200.0) };
        if run.step(&w, &r, s * 1000).gave_up.is_some() {
            gave = Some(s);
            break;
        }
    }
    assert!(gave.is_some_and(|s| (56..=57).contains(&s)), "{gave:?}");
}

/// A member row without an id, and oneself, are never raised.
#[test]
fn no_id_and_oneself_are_left() {
    let r = refs();
    let mut w = world(&r, 200.0);
    // 0x35D6 with one row of mask 0x27 (name, level, status, position; no id).
    let mut p = vec![3];
    p.extend_from_slice(&ME.to_le_bytes());
    p.push(3);
    p.push(2);
    let mut no_id = row(OAK, "Oak", 0xA0);
    no_id[0] = 0x27;
    no_id.drain(1..5);
    p.extend_from_slice(&no_id);
    p.extend_from_slice(&row(ME, "Cedar", 0xAA));
    w.apply(0x35D6, &p, &r);
    assert_eq!(w.social.members[0].id, 0, "{:?}", w.last_errors);
    assert_eq!(Run::new().step(&w, &r, 0), Rescue::default());
    // Oneself at 0, with a body of one's name in view.
    let mut w = world(&r, 200.0);
    w.ents.remove(&OAK);
    w.ents.insert(77, player("Cedar", 200.0, true));
    party(&mut w, &r, &[(OAK, "Oak", 0xAA)]);
    let mut p = vec![6];
    p.extend_from_slice(&ME.to_le_bytes());
    p.extend_from_slice(&[0x04, 0xA0]);
    w.apply(0x3E58, &p, &r);
    assert_eq!(Run::new().step(&w, &r, 0), Rescue::default());
}

/// The action time is 1 s at least.
#[test]
fn the_least_action_time_is_a_second() {
    let mut r = refs();
    r.local.skills.insert(RAISE, raise_skill(30, 3, 150, 300, 100));
    let w = world(&r, 220.0);
    let mut run = Run::new();
    assert!(is_raise(&run.step(&w, &r, 0), OAK));
    assert_eq!(run.step(&w, &r, 1400), hold());
    assert_eq!(run.step(&w, &r, 1500), Rescue::default());
}

/// Home in another place (another dungeon, a teleport): the way back gives up at once.
#[test]
fn home_in_another_place_gives_up() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step(&w, &r, 1000), OAK));
    w.me.pos = Pos { region: 0x8001, x: 10.0, y: 0.0, z: 10.0 };
    assert!(run.step(&w, &r, 8000).gave_up.is_some());
}

/// autoRes off ends the hold after a cast.
#[test]
fn auto_res_off_ends_the_hold() {
    let r = refs();
    let w = world(&r, 220.0);
    let mut run = Run::new();
    assert!(is_raise(&run.step(&w, &r, 0), OAK));
    let off = PartySettings { auto_res: false, ..set() };
    assert_eq!(run.step_with(&w, &r, &off, Some(&Flat), 1000), Rescue::default());
}

/// Another cast of the character's on the way out does not stop the trip's clocks.
#[test]
fn the_clocks_run_while_the_character_casts() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(250.0);
    for s in 1..=14u64 {
        assert_eq!(run.step_v(&w, &r, &set(), &home(), true, true, s * 1000), hold(), "no move while casting");
    }
    assert!(run.notices.iter().any(|n| n.contains("turned round")), "{:?}", run.notices);
}

/// The walk to a corpse ends within reach of it, when there is no way to the corpse itself.
#[test]
fn the_walk_ends_within_reach() {
    let r = refs();
    let w = world(&r, 500.0);
    let mut run = Run::new();
    let got = run.step_with(&w, &r, &set(), Some(&Near), 0);
    let p = walk_to(&got).expect("a walk");
    let d = p.dist(&at(500.0)).unwrap();
    assert!(d <= 145.0 && d > 100.0, "{d}");
}

/// At the corpse, another cast of the character's holds the raise back, and the trip's clocks run on:
/// 12 s standing there turns it round.
#[test]
fn the_clocks_run_at_the_corpse_while_another_cast_goes_on() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(360.0);
    let mut turned = None;
    for n in (500..=16_000).step_by(500) {
        let got = run.step_v(&w, &r, &set(), &home(), true, true, n);
        assert!(!is_raise(&got, OAK));
        if run.notices.iter().any(|x| x.contains("turned round")) {
            turned = Some(n);
            break;
        }
    }
    // Last moved at 0.5 s (to 360): turned round just after 12.5 s.
    assert_eq!(turned, Some(13_000));
}

/// Our own cast holds the trip; the way back's 12 s start when the hold ends, not at the cast or the
/// trip's start.
#[test]
fn the_way_back_counts_from_the_end_of_the_cast() {
    let r = refs();
    let mut w = world(&r, 500.0);
    let mut run = Run::new();
    run.step(&w, &r, 0);
    w.me.pos = at(360.0);
    assert!(is_raise(&run.step(&w, &r, 500), OAK));
    // The hold: 6 s + 0.5 s from 0.5 s, so until 7 s. Standing still all along.
    let mut gave = None;
    for n in (1000..=30_000).step_by(250) {
        let got = run.step(&w, &r, n);
        if n < 7000 {
            assert_eq!(got, hold(), "{n}");
        }
        if got.gave_up.is_some() {
            gave = Some(n);
            break;
        }
    }
    assert!(gave.is_some_and(|n| (19_000..=19_500).contains(&n)), "{gave:?}");
}
