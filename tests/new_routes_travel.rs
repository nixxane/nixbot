//! SPEC 6: journeys by teleporter and ferry (travel.rs): planning and the journey's steps.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use nix_native::{
    cmd, route,
    travel::{self, Journey, Part, TripStep},
    wire::Pos,
    world::{Entity, Kind, World},
};

fn abs(x: f64, z: f64) -> Pos {
    route::pose(x, z, 0.0).unwrap()
}

/// Between Jangan's west ferries and its statue (the route data's nav01 holds both).
fn jangan_side() -> Pos {
    abs(316648.0, 187808.0)
}

/// South of Donwhang, across the river (nav02, not nav01).
fn across_the_river() -> Pos {
    abs(298000.0, 180000.0)
}

fn rides(parts: &[Part]) -> Vec<(u32, u32, u64)> {
    parts.iter().filter_map(|p| if let Part::Ride { from, to, fee } = p { Some((*from, *to, *fee)) } else { None }).collect()
}

fn entity(ref_id: u32, kind: Kind, pos: Pos) -> Entity {
    Entity { ref_id, kind, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None }
}

/// Every teleporter of the table in view (gid 1000 + its id).
fn world_at(pos: Pos, gold: u64) -> World {
    let mut w = World::default();
    w.me.gid = 1;
    w.me.level = 50;
    w.me.gold = gold;
    w.me.pos = pos;
    for id in 1..=39 {
        if let Some(t) = travel::teleporter(id) {
            w.ents.insert(1000 + id, entity(t.ref_id(), Kind::Npc, t.pos()));
        }
    }
    w
}

fn gid_of(f: &cmd::Frame) -> u32 {
    u32::from_le_bytes(f.1[0..4].try_into().unwrap())
}

/// The portal requests (source gid, destination id) a journey made, and how it ended.
struct Run {
    requests: Vec<(u32, u32)>,
    closes: usize,
    end: TripStep,
    took: Duration,
}

/// Plays a journey: walks arrive at once, selections are granted with the teleport menu, every
/// portal request is answered by `answer` (Some(code): refused; None: taken, landing at the
/// destination's landing).
fn play(from: Pos, to: Pos, gold: u64, answer: impl Fn(u32, u32) -> Option<u8>) -> Run {
    play_at(from, to, gold, 50, answer)
}

fn play_at(from: Pos, to: Pos, gold: u64, level: u32, answer: impl Fn(u32, u32) -> Option<u8>) -> Run {
    let t0 = Instant::now();
    let mut t = t0;
    let mut w = world_at(from, gold);
    w.me.level = level;
    let (mut trip, mut step) = Journey::begin(&from, &to, "the spot", gold, level, t).expect("a journey");
    let mut run = Run { requests: vec![], closes: 0, end: TripStep::Wait, took: Duration::ZERO };
    for _ in 0..2000 {
        match step.clone() {
            TripStep::Walk { to, .. } => {
                w.me.pos = to;
                t += Duration::from_secs(5);
                step = trip.walked(t);
                continue;
            }
            TripStep::Send(f) if f.0 == 0x745A => {
                w.target = Some(gid_of(&f));
                w.target_caps = 0x80;
            }
            TripStep::Send(f) if f.0 == 0x7495 => {
                let (gid, dest) = (gid_of(&f), u32::from_le_bytes(f.1[5..9].try_into().unwrap()));
                run.requests.push((gid, dest));
                match answer(gid - 1000, dest) {
                    Some(code) => w.portal_result = Some((t, code)),
                    None => {
                        w.portal_result = Some((t, 0));
                        w.combat.resets += 1;
                        w.target = None;
                        w.me.pos = travel::teleporter(dest).unwrap().landing();
                    }
                }
            }
            TripStep::Send(f) if f.0 == 0x74B3 => {
                run.closes += 1;
                w.target = None;
            }
            TripStep::Send(f) => panic!("unexpected frame {f:?}"),
            TripStep::Wait => {}
            end @ (TripStep::Done | TripStep::Fail(_)) => {
                run.end = end;
                break;
            }
        }
        t += Duration::from_millis(500);
        step = trip.tick(&w, t);
    }
    run.took = t.duration_since(t0);
    run
}

#[test]
fn a_the_dead_end_needs_a_ride_that_ends_exactly_at_the_spot_and_no_paid_ride_without_gold() {
    let dead_end = Pos { region: 0x5b7c, x: 1680.0, y: 0.0, z: 840.0 };
    let spot = Pos { region: 0x5c70, x: 200.0, y: 0.0, z: 901.0 };
    assert!(!travel::on_foot(&dead_end, &spot));
    let plan = travel::plan_journey(&dead_end, &spot, &HashSet::new(), 10_000_000, 60).expect("a plan");
    assert!(!rides(&plan).is_empty());
    assert_eq!(plan.last(), Some(&Part::OnFoot { to: spot, teleporter: None }), "the last part is the walk to the exact place");
    // Each walk to a teleporter names the next ride's.
    for p in plan.windows(2) {
        if let (Part::OnFoot { teleporter: Some(t), .. }, next) = (&p[0], &p[1]) {
            assert!(matches!(next, Part::Ride { from, .. } if from == t), "{plan:?}");
        }
    }
    // Without gold: no paid ride (and every ride here costs).
    let free = travel::plan_journey(&dead_end, &spot, &HashSet::new(), 0, 60);
    assert!(free.as_ref().is_none_or(|p| rides(p).iter().all(|r| r.2 == 0)), "{free:?}");
    assert!(free.is_none());
}

/// The straight walks of a journey from `from` by the ride `a` -> `b` to `to`.
fn walks(from: &Pos, a: u32, b: u32, to: &Pos) -> f32 {
    let (a, b) = (travel::teleporter(a).unwrap(), travel::teleporter(b).unwrap());
    from.dist(&a.pos()).unwrap() + b.landing().dist(to).unwrap()
}

#[test]
fn b_with_similar_walks_the_500_ferry_beats_the_5000_statue() {
    // A place across the river where Jangan's statue (to Donwhang) has the shorter walks, but not
    // by much: the fee decides.
    let from = jangan_side();
    let statue = |to: &Pos| walks(&from, 1, 2, to);
    let ferry = |to: &Pos| walks(&from, 3, 9, to).min(walks(&from, 4, 10, to));
    let landing = route::absolute(&travel::teleporter(2).unwrap().landing());
    let to = (0..40)
        .flat_map(|i| (0..40).map(move |k| (i, k)))
        .map(|(i, k)| route::pose(landing.0 - 4000.0 + 400.0 * i as f64, landing.1 - 12000.0 + 400.0 * k as f64, 0.0).unwrap())
        .find(|to| !travel::on_foot(&from, to) && ferry(to) > statue(to) + 500.0 && ferry(to) < statue(to) * 1.25)
        .expect("such a place");
    let plan = travel::plan_journey(&from, &to, &HashSet::new(), 1_000_000, 50).unwrap();
    assert_eq!(rides(&plan).iter().map(|r| r.2).collect::<Vec<_>>(), vec![500], "the ferry, its walks {} against the statue's {}: {plan:?}", ferry(&to), statue(&to));
}

#[test]
fn b_the_500_ferry_beats_the_5000_statue_and_a_closed_pair_is_never_used() {
    let (from, to) = (jangan_side(), across_the_river());
    assert!(!travel::on_foot(&from, &to));
    let mut closed = HashSet::new();
    let first = travel::plan_journey(&from, &to, &closed, 1_000_000, 50).unwrap();
    assert_eq!(rides(&first).iter().map(|r| r.2).collect::<Vec<_>>(), vec![500], "a ferry, not the statue: {first:?}");
    // Closing the ferries one by one: never a closed pair, and in the end the statue.
    let mut statue = None;
    for _ in 0..12 {
        let p = travel::plan_journey(&from, &to, &closed, 1_000_000, 50).expect("a plan");
        let r = rides(&p);
        assert!(r.iter().all(|r| !closed.contains(&(r.0, r.1))), "a closed pair was used: {p:?}");
        if r.iter().any(|r| r.2 == 5000) {
            statue = Some(r);
            break;
        }
        for (a, b, _) in r {
            closed.insert((a, b));
        }
    }
    assert_eq!(statue, Some(vec![(1, 2, 5000)]), "Jangan's statue to Donwhang's once the ferries are closed");
}

#[test]
fn c_no_plan_spends_more_than_the_gold() {
    let from = jangan_side();
    let to = travel::teleporter(16).unwrap().landing();
    let two = travel::plan_journey(&from, &to, &HashSet::new(), 1000, 50).expect("two ferries for 1000");
    assert_eq!(rides(&two).iter().map(|r| r.2).sum::<u64>(), 1000, "{two:?}");
    assert_eq!(travel::plan_journey(&from, &to, &HashSet::new(), 900, 50), None);
}

#[test]
fn d_a_ride_for_levels_1_to_20_only_at_those_levels() {
    // From Jangan's east soldier: a 10 gold ride across town saves a walk at level 15.
    let from = travel::teleporter(6).unwrap().pos();
    let to = across_the_river();
    let low = travel::plan_journey(&from, &to, &HashSet::new(), 1_000_000, 15).unwrap();
    assert!(rides(&low).iter().any(|r| r.2 == 10), "{low:?}");
    let high = travel::plan_journey(&from, &to, &HashSet::new(), 1_000_000, 60).unwrap();
    assert!(rides(&high).iter().all(|r| r.2 != 10), "level 60 is outside 1 to 20: {high:?}");
    // Level 0 (not known): nothing is left out.
    assert_eq!(travel::plan_journey(&from, &to, &HashSet::new(), 1_000_000, 0), Some(low));
}

#[test]
fn e_both_ends_in_one_area_make_no_journey() {
    let jangan = Pos { region: 25000, x: 969.0, y: 0.0, z: 1369.0 };
    let ferry = travel::teleporter(3).unwrap().pos();
    assert!(travel::on_foot(&jangan, &ferry));
    assert!(route::common_area(&jangan, &ferry).is_some());
    assert!(Journey::begin(&jangan, &ferry, "the ferry", 1_000_000, 50, Instant::now()).is_none());
    // Nor in a dungeon.
    let dungeon = Pos { region: 0x8001, x: 0.0, y: 0.0, z: 0.0 };
    assert!(travel::plan_journey(&dungeon, &across_the_river(), &HashSet::new(), 1_000_000, 50).is_none());
    assert!(Journey::begin(&dungeon, &across_the_river(), "x", 1_000_000, 50, Instant::now()).is_none());
}

/// Beside the airship dock 22 (Roc mountain), far from the dock 20 (Hotan's).
fn beyond_the_airship() -> Pos {
    let p = travel::teleporter(22).unwrap().pos();
    Pos { x: p.x + 40.0, ..p }
}

/// Where the first ride from the dock 20 goes.
fn ride_to() -> u32 {
    let from = travel::teleporter(20).unwrap().pos();
    let plan = travel::plan_journey(&from, &beyond_the_airship(), &HashSet::new(), 1_000_000, 50).unwrap();
    match plan.first() {
        Some(Part::Ride { from: 20, to, fee: 500 }) => *to,
        other => panic!("the plan starts with a ride from 20: {other:?}"),
    }
}

/// A journey begun standing at the airship dock 20, the world with its object in view (gid 77).
fn at_ferry(gold: u64) -> (Journey, World, TripStep, Instant) {
    let t = travel::teleporter(20).unwrap();
    let from = t.pos();
    let t0 = Instant::now();
    let (trip, first) = Journey::begin(&from, &beyond_the_airship(), "the spot", gold, 50, t0).expect("a journey");
    let mut w = World::default();
    w.me.gid = 1;
    w.me.gold = gold;
    w.me.level = 50;
    w.me.pos = from;
    w.ents.insert(77, entity(t.ref_id(), Kind::Npc, from));
    (trip, w, first, t0)
}

#[test]
fn f_at_the_teleporter_one_select_then_one_portal_request_with_the_right_id() {
    let (mut trip, mut w, first, t0) = at_ferry(1_000_000);
    assert_eq!(first, TripStep::Wait, "standing at it: no walk");
    assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(77)));
    w.target = Some(77);
    w.target_caps = 0x80;
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send(travel::gate(77, ride_to())));
    // Once: no second request while it is answered.
    for k in 2..10 {
        assert_eq!(trip.tick(&w, t0 + Duration::from_secs(k)), TripStep::Wait);
    }
    assert!(trip.message().contains("airship"), "{}", trip.message());
    assert_eq!(trip.destination(), (beyond_the_airship(), "the spot"));
    // Without the teleport menu: fail, with the reason.
    let (mut bad, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x41;
    match bad.tick(&w, t0) {
        TripStep::Fail(why) => assert!(why.contains("no teleport"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn g_a_refusal_from_before_the_request_is_no_answer() {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    w.portal_result = Some((t0, 0x15));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send(travel::gate(77, ride_to())));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(2)), TripStep::Wait, "the old refusal is not the answer");
    // A refusal after it is.
    w.portal_result = Some((t0 + Duration::from_secs(2), 0x15));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(3)), TripStep::Send(cmd::npc_close(77)));
}

#[test]
fn h_a_level_refusal_closes_the_npc_then_another_way_never_that_pair() {
    let refused = (4u32, 10u32);
    let run = play(jangan_side(), across_the_river(), 1_000_000, |from, to| ((from, to) == refused).then_some(0x15));
    assert!(run.requests.iter().any(|r| (r.0 - 1000, r.1) == refused), "the ferry 4 was asked first: {:?}", run.requests);
    assert_eq!(run.requests.iter().filter(|r| (r.0 - 1000, r.1) == refused).count(), 1, "never that pair again: {:?}", run.requests);
    assert_eq!(run.closes, 1, "the NPC is closed after the refusal");
    assert_eq!(run.end, TripStep::Done, "another way: {:?}", run.requests);

    // Closed first, before anything else; the next step on a later tick.
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x7495, _))));
    w.portal_result = Some((t0 + Duration::from_millis(500), 0x15));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send(cmd::npc_close(77)));
    assert!(trip.notes().iter().any(|n| n.contains("0x15")), "{:?}", trip.notes());
    let next = trip.tick(&w, t0 + Duration::from_secs(2));
    assert!(matches!(next, TripStep::Walk { .. } | TripStep::Wait | TripStep::Fail(_)), "{next:?}");
}

#[test]
fn i_when_every_ride_is_refused_it_ends_after_a_few() {
    // From Jangan, a refused ferry leaves the character where a walk does it (a plain walk counts).
    let run = play(jangan_side(), across_the_river(), 1_000_000, |_, _| Some(2));
    assert_eq!(run.end, TripStep::Done, "{:?}", run.requests);
    assert_eq!(run.requests.len(), 1);
    // From Hotan's airship dock no walk does it: one refusal after another, then the end.
    let from = Pos { region: 0x5e79, x: 530.0, y: 2134.0, z: 100.0 };
    let run = play(from, beyond_the_airship(), 1_000_000, |_, _| Some(2));
    assert!(matches!(run.end, TripStep::Fail(_)), "{:?}", run.end);
    assert!((2..=5).contains(&run.requests.len()), "a few tries: {:?}", run.requests);
    assert_eq!(run.closes, run.requests.len(), "each refusal closes the NPC");
    // A pair is never asked twice.
    let pairs: HashSet<_> = run.requests.iter().collect();
    assert_eq!(pairs.len(), run.requests.len());
    // Unanswered requests count as refused too.
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x7495, _))));
    let mut t = t0;
    let closed = loop {
        t += Duration::from_millis(500);
        assert!(t < t0 + Duration::from_secs(31), "no answer is a refusal within 10 to 30 s");
        if let TripStep::Send(f) = trip.tick(&w, t) {
            break f;
        }
    };
    assert_eq!(closed, cmd::npc_close(77));
    assert!(t >= t0 + Duration::from_secs(10), "{:?}", t - t0);
}

#[test]
fn j_set_down_far_away_it_waits_a_few_seconds_and_a_landing_600_from_the_next_teleporter_walks_up() {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x7495, _))));
    // The load screen; the character is set down 1500 from the destination's teleporter (beyond
    // where its landing can be), within a walk of the spot.
    w.combat.resets += 1;
    w.need_ready = true;
    let there = travel::teleporter(ride_to()).unwrap().pos();
    w.me.pos = route::pose(route::absolute(&there).0 + 1500.0, route::absolute(&there).1, 0.0).unwrap();
    assert!(travel::on_foot(&w.me.pos, &beyond_the_airship()));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(2)), TripStep::Wait, "not while loading");
    w.need_ready = false;
    let settled = t0 + Duration::from_secs(3);
    assert_eq!(trip.tick(&w, settled), TripStep::Wait);
    assert_eq!(trip.tick(&w, settled + Duration::from_secs(3)), TripStep::Wait, "the position settles a few seconds");
    let on = trip.tick(&w, settled + Duration::from_secs(11));
    assert!(matches!(on, TripStep::Walk { .. }), "then on from where it is: {on:?}");

    // Two rides: landed 600 from the next teleporter, a walk to it first.
    let from = jangan_side();
    let to = travel::teleporter(16).unwrap().landing();
    let t0 = Instant::now();
    let (mut trip, first) = Journey::begin(&from, &to, "the spot", 1000, 50, t0).unwrap();
    let plan = travel::plan_journey(&from, &to, &HashSet::new(), 1000, 50).unwrap();
    let r = rides(&plan);
    assert_eq!(r.len(), 2);
    let (a, b) = (travel::teleporter(r[0].0).unwrap(), travel::teleporter(r[1].0).unwrap());
    let TripStep::Walk { to: walk_to, .. } = first else { panic!("{first:?}") };
    let mut w = world_at(walk_to, 1000);
    assert_eq!(trip.walked(t0), TripStep::Wait);
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x745A, _))));
    w.target = Some(1000 + a.id());
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send((0x7495, _))));
    // Landed by the first ride's teleporter: on at once, the walk to the next one first.
    w.combat.resets += 1;
    w.target = None;
    w.me.pos = travel::teleporter(r[0].1).unwrap().landing();
    let next = b.pos();
    match trip.tick(&w, t0 + Duration::from_secs(5)) {
        TripStep::Walk { to, stop, .. } => {
            assert_eq!(to, next);
            assert_eq!(stop, travel::teleporter_reach());
        }
        other => panic!("a walk to the next teleporter: {other:?}"),
    }
    // From afar that walk is a part of the journey, not a walk up.
    assert!(trip.walking() && !trip.approaching());
    // It arrived 260 short (within the guide's 300 on the server): a walk up from there...
    let short = |d: f64| route::pose(route::absolute(&next).0 - d, route::absolute(&next).1, next.y).unwrap();
    w.me.pos = short(260.0);
    assert_eq!(trip.walked(t0 + Duration::from_secs(60)), TripStep::Wait);
    assert!(!trip.walking());
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(60)), TripStep::Walk { stop, .. } if stop == travel::teleporter_reach()));
    assert!(trip.approaching());
    // ...which stopped 200 short (a dock the ground does not reach; the bot reports it as walked):
    // the select goes from there, no endless walking up.
    w.me.pos = short(200.0);
    assert_eq!(trip.walked(t0 + Duration::from_secs(70)), TripStep::Wait);
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(70)), TripStep::Send(cmd::select(1000 + b.id())));
    w.target = Some(1000 + b.id());
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(71)), TripStep::Send((0x7495, _))));
}

#[test]
fn k_a_teleporter_never_in_view_fails_in_time() {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.ents.clear();
    let mut t = t0;
    let mut probes = 0;
    let why = loop {
        match trip.tick(&w, t) {
            TripStep::Wait => {}
            TripStep::Fail(why) => break why,
            // One stand-still move, so a stale position is corrected by its receipt.
            TripStep::Send(f) if f == cmd::move_to(0, w.me.pos) => probes += 1,
            other => panic!("{other:?}"),
        }
        t += Duration::from_millis(500);
        assert!(t < t0 + Duration::from_secs(70), "it waits for ever");
    };
    let waited = t - t0;
    assert_eq!(probes, 1);
    assert!(waited >= Duration::from_secs(20) && waited <= Duration::from_secs(60), "{waited:?}");
    assert!(why.contains("not in view"), "{why}");
}

#[test]
fn l_dying_on_the_way_fails() {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    assert!(matches!(trip.tick(&w, t0), TripStep::Send(_)));
    w.me.dead = true;
    match trip.tick(&w, t0 + Duration::from_secs(1)) {
        TripStep::Fail(why) => assert!(why.contains("died"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn m_a_20_percent_tax_on_500_with_550_gold_sends_nothing_and_fails() {
    let (mut trip, mut w, _, t0) = at_ferry(550);
    w.target = Some(77);
    w.target_caps = 0x80;
    w.target_tax = 20;
    match trip.tick(&w, t0) {
        TripStep::Fail(why) => assert!(why.contains("gold") && why.contains("600"), "{why}"),
        other => panic!("no request: {other:?}"),
    }
    // 600 is enough.
    let (mut trip, mut w, _, t0) = at_ferry(600);
    w.target = Some(77);
    w.target_caps = 0x80;
    w.target_tax = 20;
    assert_eq!(trip.tick(&w, t0), TripStep::Send(travel::gate(77, ride_to())));
}

#[test]
fn the_first_walk_from_afar_is_a_part_of_the_journey_not_a_walk_up() {
    // 8400 from the airship dock: a stop of that walk is the bot's own to deal with.
    let dead_end = Pos { region: 0x5b7c, x: 1680.0, y: 0.0, z: 840.0 };
    let spot = Pos { region: 0x5c70, x: 200.0, y: 0.0, z: 901.0 };
    let (trip, first) = Journey::begin(&dead_end, &spot, "the spot", 100_000, 60, Instant::now()).unwrap();
    let TripStep::Walk { to, stop, .. } = first else { panic!("{first:?}") };
    assert!(dead_end.dist(&to).unwrap() > 8000.0);
    assert_eq!(stop, travel::teleporter_reach());
    assert!(trip.walking(), "a walk is under way");
    assert!(!trip.approaching(), "not a walk up: its stop is not to be swallowed");
}

#[test]
fn a_ride_answered_as_taken_without_a_load_screen_does_not_wait_two_minutes() {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x7495, _))));
    w.portal_result = Some((t0 + Duration::from_millis(300), 0));
    let mut t = t0 + Duration::from_secs(1);
    let step = loop {
        match trip.tick(&w, t) {
            TripStep::Wait => {}
            other => break other,
        }
        t += Duration::from_millis(500);
        assert!(t < t0 + Duration::from_secs(60), "still waiting");
    };
    assert_eq!(step, cmd::npc_close(77).into_step());
    assert!(t >= t0 + Duration::from_secs(10) && t <= t0 + Duration::from_secs(30), "{:?}", t - t0);
}

trait IntoStep {
    fn into_step(self) -> TripStep;
}

impl IntoStep for cmd::Frame {
    fn into_step(self) -> TripStep {
        TripStep::Send(self)
    }
}

#[test]
fn a_ride_does_not_save_a_short_walk() {
    // From Jangan's soldier 5 to three quarters of the way to soldier 6's landing (level 15, so the
    // 10 gold ride 5 -> 6 is open): a walk, not a ride for the last quarter's walk.
    let (s, l) = (travel::teleporter(5).unwrap().pos(), travel::teleporter(6).unwrap().landing());
    let (a, b) = (route::absolute(&s), route::absolute(&l));
    let to = route::pose(a.0 + (b.0 - a.0) * 0.75, a.1 + (b.1 - a.1) * 0.75, 0.0).unwrap();
    let plan = travel::plan_journey(&s, &to, &HashSet::new(), 1_000_000, 15).unwrap();
    assert!(rides(&plan).is_empty(), "{plan:?}");
}

/// A trip standing at the dock 20 with its object in view as `kind` at `pos` (gid 77).
fn with_object(kind: Kind, pos: Pos) -> (Journey, World, Instant) {
    let (trip, mut w, _, t0) = at_ferry(1_000_000);
    w.ents.insert(77, entity(travel::teleporter(20).unwrap().ref_id(), kind, pos));
    (trip, w, t0)
}

#[test]
fn the_object_is_a_teleporter_of_the_table_near_its_place() {
    let at = travel::teleporter(20).unwrap().pos();
    for kind in [Kind::Npc, Kind::Teleport, Kind::Structure] {
        let (mut trip, w, t0) = with_object(kind, at);
        assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(77)), "{kind:?}");
    }
    // Of another kind (a monster, a player with the reference) or far from the table's place: not it.
    for kind in [Kind::Monster, Kind::Player, Kind::Item] {
        let (mut trip, w, t0) = with_object(kind, at);
        assert_eq!(trip.tick(&w, t0), TripStep::Wait, "{kind:?}");
    }
    let far = route::pose(route::absolute(&at).0 + 1000.0, route::absolute(&at).1, at.y).unwrap();
    let (mut trip, mut w, t0) = with_object(Kind::Npc, far);
    w.me.pos = at;
    assert_eq!(trip.tick(&w, t0), TripStep::Wait);
}

/// A trip whose ride from the dock 20 was taken (the load screen counted), the character set down
/// beside the destination's teleporter.
fn landed() -> (Journey, World, Instant) {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x7495, _))));
    w.combat.resets += 1;
    w.target = None;
    w.me.pos = travel::teleporter(ride_to()).unwrap().landing();
    (trip, w, t0)
}

#[test]
fn no_arrival_while_loading_or_teleporting() {
    for (need_ready, teleporting) in [(true, false), (false, true)] {
        let (mut trip, mut w, t0) = landed();
        w.need_ready = need_ready;
        w.combat.teleporting = teleporting;
        for k in 1..10 {
            assert_eq!(trip.tick(&w, t0 + Duration::from_secs(k)), TripStep::Wait, "{need_ready} {teleporting}");
        }
        w.need_ready = false;
        w.combat.teleporting = false;
        assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(10)), TripStep::Walk { .. }));
    }
}

#[test]
fn no_arrival_in_time_fails() {
    let (mut trip, mut w, t0) = landed();
    w.need_ready = true;
    let mut t = t0;
    let why = loop {
        match trip.tick(&w, t) {
            TripStep::Wait => {}
            TripStep::Fail(why) => break why,
            other => panic!("{other:?}"),
        }
        t += Duration::from_secs(1);
        assert!(t < t0 + Duration::from_secs(200));
    };
    let waited = t - t0;
    assert!(waited >= Duration::from_secs(60) && waited <= Duration::from_secs(180), "{waited:?}");
    assert!(why.contains("no arrival"), "{why}");
}

/// A trip about to walk up to the dock 20 from `dist` away (flat) and `below` under its height;
/// the walk up has stopped there.
fn walked_up_to(dist: f64, below: f32) -> (TripStep, Journey, World, Instant) {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    let gate = travel::teleporter(20).unwrap().pos();
    // From within the server's reach, the walk up.
    w.me.pos = route::pose(route::absolute(&gate).0 - 280.0, route::absolute(&gate).1, gate.y).unwrap();
    assert!(matches!(trip.tick(&w, t0), TripStep::Walk { .. }));
    assert!(trip.approaching());
    let at = route::pose(route::absolute(&gate).0 - dist, route::absolute(&gate).1, gate.y - below).unwrap();
    w.me.pos = at;
    trip.walked(t0 + Duration::from_secs(5));
    let next = trip.tick(&w, t0 + Duration::from_secs(5));
    (next, trip, w, t0)
}

#[test]
fn a_walk_up_that_stopped_selects_from_there_only_within_the_guides_reach_height_counted() {
    let (next, ..) = walked_up_to(250.0, 0.0);
    assert_eq!(next, TripStep::Send(cmd::select(77)), "250 away on its level");
    // 250 away but 200 below: 320 counted with the height, beyond a guide's 300.
    let (next, ..) = walked_up_to(250.0, 200.0);
    assert!(matches!(next, TripStep::Walk { .. }), "{next:?}");
}

#[test]
fn walks_up_are_limited() {
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    let gate = travel::teleporter(20).unwrap().pos();
    let far = route::pose(route::absolute(&gate).0 - 600.0, route::absolute(&gate).1, gate.y).unwrap();
    w.me.pos = far;
    let mut t = t0;
    let mut walks = 0;
    let end = loop {
        match trip.tick(&w, t) {
            TripStep::Walk { .. } => {
                walks += 1;
                // It never gets there.
                trip.walked(t);
            }
            TripStep::Wait => {}
            other => break other,
        }
        t += Duration::from_secs(1);
        assert!(walks < 20, "walks up for ever");
    };
    assert!(matches!(end, TripStep::Fail(ref why) if why.contains("cannot get near")), "{end:?}");
    assert!((2..=6).contains(&walks), "{walks}");
}

#[test]
fn after_a_refusal_the_rest_is_planned_with_the_gold_left_and_the_level() {
    // The gold spent elsewhere meanwhile: nothing else is paid for.
    let (mut trip, mut w, _, t0) = at_ferry(1_000_000);
    w.target = Some(77);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0), TripStep::Send((0x7495, _))));
    w.me.gold = 0;
    w.portal_result = Some((t0, 2));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send(cmd::npc_close(77)));
    match trip.tick(&w, t0 + Duration::from_secs(2)) {
        TripStep::Fail(why) => assert!(why.contains("0 gold"), "{why}"),
        other => panic!("{other:?}"),
    }
    // At level 60 the plan anew has no ride for levels 1 to 20: refused at the ferry, then beside
    // Jangan's soldier 6 (where at level 15 its 10 gold ride would come first).
    let soldier = travel::teleporter(6).unwrap().pos();
    let with_guide = travel::plan_journey(&soldier, &across_the_river(), &HashSet::new(), 1_000_000, 15).unwrap();
    assert_eq!(rides(&with_guide)[0].2, 10, "{with_guide:?}");
    let t0 = Instant::now();
    let (mut trip, _) = Journey::begin(&soldier, &across_the_river(), "the spot", 1_000_000, 60, t0).unwrap();
    let first = rides(&travel::plan_journey(&soldier, &across_the_river(), &HashSet::new(), 1_000_000, 60).unwrap())[0];
    let mut w = world_at(travel::teleporter(first.0).unwrap().pos(), 1_000_000);
    w.me.level = 60;
    trip.walked(t0);
    assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(1000 + first.0)));
    w.target = Some(1000 + first.0);
    w.target_caps = 0x80;
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send((0x7495, _))));
    w.portal_result = Some((t0 + Duration::from_secs(1), 2));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(2)), TripStep::Send(cmd::npc_close(1000 + first.0)));
    w.target = None;
    w.me.pos = soldier;
    for k in 3..10 {
        let step = trip.tick(&w, t0 + Duration::from_secs(k));
        assert!(!(5..=8).any(|g| step == TripStep::Send(cmd::select(1000 + g))), "a soldier's ride at level 60: {step:?}");
    }
}

#[test]
fn the_wait_at_a_teleporter_starts_anew_after_a_walk_up() {
    let (mut trip, mut w, gate) = {
        let t0 = Instant::now();
        let (trip, w, gate) = trip_from_gate20_here(t0);
        (trip, w, gate)
    };
    let t0 = Instant::now();
    // Unanswered for 3 s: the walk up (closer).
    assert!(matches!(trip.tick(&w, t0), TripStep::Send(_)));
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(3)), TripStep::Walk { .. }));
    w.me.pos = Pos { x: gate.x - 20.0, ..gate };
    let back = t0 + Duration::from_secs(10);
    trip.walked(back);
    // Not failed 19 s after the walk up (29 s after the first select), failed within 30.
    let mut t = back;
    while t < back + Duration::from_secs(19) {
        assert!(!matches!(trip.tick(&w, t), TripStep::Fail(_)), "{:?} after the walk up", t - back);
        t += Duration::from_millis(500);
    }
    let mut failed = false;
    while t < back + Duration::from_secs(31) {
        if matches!(trip.tick(&w, t), TripStep::Fail(_)) {
            failed = true;
            break;
        }
        t += Duration::from_millis(500);
    }
    assert!(failed);
}

/// As the kept travel test: beside the dock 20 (112 away), its object in view, never selected.
fn trip_from_gate20_here(t0: Instant) -> (Journey, World, Pos) {
    let gate = travel::teleporter(20).unwrap();
    let beside = Pos { region: 0x5e79, x: 530.0, y: 2134.0, z: 100.0 };
    let mut w = World::default();
    w.me.gid = 1;
    w.me.gold = 10_000_000;
    w.me.pos = beside;
    w.ents.insert(0x30d9b, entity(gate.ref_id(), Kind::Teleport, gate.pos()));
    let (mut trip, _) = Journey::begin(&beside, &beyond_the_airship(), "the spot", w.me.gold, 60, t0).unwrap();
    trip.walked(t0);
    (trip, w, gate.pos())
}

#[test]
fn on_foot_in_dungeons_only_within_one_region_and_a_leg() {
    let d = |region, x| Pos { region, x, y: 0.0, z: 0.0 };
    assert!(travel::on_foot(&d(0x8001, 0.0), &d(0x8001, 2000.0)));
    assert!(!travel::on_foot(&d(0x8001, 0.0), &d(0x8001, 3000.0)), "farther than a leg");
    assert!(!travel::on_foot(&d(0x8001, 0.0), &d(0x8002, 100.0)), "another dungeon region");
    assert!(!travel::on_foot(&d(0x8001, 0.0), &Pos { region: 0x0001, x: 0.0, y: 0.0, z: 0.0 }), "a dungeon and the world");
    assert!(travel::on_foot(&Pos { region: 25000, x: 0.0, y: 0.0, z: 0.0 }, &Pos { region: 25000, x: 2000.0, y: 0.0, z: 0.0 }));
}

#[test]
fn the_last_walk_stops_at_12() {
    let run_end = {
        let (mut trip, mut w, t0) = landed();
        w.need_ready = false;
        trip.tick(&w, t0 + Duration::from_secs(1))
    };
    match run_end {
        TripStep::Walk { to, stop, label } => {
            assert_eq!(to, beyond_the_airship());
            assert_eq!(stop, 12.0);
            assert_eq!(label, "the spot");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_journey_played_through_arrives() {
    let run = play(jangan_side(), across_the_river(), 1_000_000, |_, _| None);
    assert_eq!(run.end, TripStep::Done);
    assert_eq!(run.requests.len(), 1);
    assert!(run.took < Duration::from_secs(120));
}
