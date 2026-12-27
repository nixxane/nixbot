//! Teleporters and ferries (travel.rs): a plan between two route areas no walk joins, and a ride's
//! select, portal request, refusal and arrival.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use nix_native::{
    cmd,
    travel::{self, Journey, Part, TripStep},
    wire::Pos,
    world::{Entity, Kind, World},
};

fn dead_end() -> Pos {
    Pos { region: 0x5b7c, x: 1680.0, y: 0.0, z: 840.0 }
}
fn spot() -> Pos {
    Pos { region: 0x5c70, x: 200.0, y: 0.0, z: 901.0 }
}

#[test]
fn the_dead_end_reaches_the_spot_with_a_ride() {
    assert!(!travel::on_foot(&dead_end(), &spot()));
    let steps = travel::plan_journey(&dead_end(), &spot(), &HashSet::new(), 10_000_000, 60).expect("a plan");
    for s in &steps {
        match s {
            Part::OnFoot { to, teleporter } => println!("walk to {:04x}:{:.0},{:.0} ({teleporter:?})", to.region, to.x, to.z),
            Part::Ride { from, to, fee } => println!("ride {from} -> {to} ({fee} gold)"),
        }
    }
    assert!(steps.iter().any(|s| matches!(s, Part::Ride { .. })));
    assert!(matches!(steps.last(), Some(Part::OnFoot { to, .. }) if *to == spot()));
    // Steps alternate: a walk always leads to the next ride's teleporter.
    for w in steps.windows(2) {
        if let (Part::OnFoot { teleporter: Some(n), .. }, Part::Ride { from, .. }) = (&w[0], &w[1]) {
            assert_eq!(n, from);
        }
    }
    // Without gold for any fee, a plan may only use free links.
    if let Some(free) = travel::plan_journey(&dead_end(), &spot(), &HashSet::new(), 0, 60) {
        assert!(free.iter().all(|s| !matches!(s, Part::Ride { fee, .. } if *fee > 0)));
    }
}

fn npc(ref_id: u32, pos: Pos) -> Entity {
    Entity { ref_id, kind: Kind::Npc, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None }
}

#[test]
fn a_ride_selects_requests_and_arrives_or_replans() {
    let steps = travel::plan_journey(&dead_end(), &spot(), &HashSet::new(), 10_000_000, 60).unwrap();
    let Some(Part::Ride { from, to, .. }) = steps.iter().find(|s| matches!(s, Part::Ride { .. })).cloned() else { panic!() };
    let (src, dst) = (travel::teleporter(from).unwrap(), travel::teleporter(to).unwrap());
    let mut w = World::default();
    w.me.gid = 1;
    w.me.gold = 10_000_000;
    w.me.pos = dead_end();
    let t0 = Instant::now();
    let (mut trip, first) = Journey::begin(&dead_end(), &spot(), "the hunting spot", w.me.gold, 60, t0).expect("a trip");
    assert!(matches!(first, TripStep::Walk { stop, .. } if stop == travel::teleporter_reach()), "{first:?}");
    // Walked to the teleporter: select it.
    w.me.pos = src.pos();
    w.ents.insert(900, npc(src.ref_id(), src.pos()));
    let walked = trip.walked(t0);
    assert_eq!(walked, TripStep::Wait);
    assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(900)));
    // Selected, with the teleport capability: the portal request.
    w.target = Some(900);
    w.target_caps = 0x80;
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send(travel::gate(900, to)));
    // Refused (0xB495 [2][code]) after the request: that ride is out, the menu closes, and the
    // trip is planned again from here (or stops when nothing else reaches the spot).
    let refs = nix_native::refs::RefView::new(nix_native::refs::empty());
    let mut again = Journey::begin(&dead_end(), &spot(), "the hunting spot", w.me.gold, 60, t0).unwrap().0;
    again.walked(t0);
    assert!(matches!(again.tick(&w, t0), TripStep::Send((0x7495, _))));
    let mut refused = World::default();
    refused.me = w.me.clone();
    refused.apply(0xB495, &[2, 0x1C], &refs);
    let r = again.tick(&refused, t0 + Duration::from_secs(1));
    match r {
        TripStep::Send((0x74B3, _)) => {
            let next = again.tick(&refused, t0 + Duration::from_secs(2));
            assert!(matches!(next, TripStep::Walk { .. } | TripStep::Wait), "{next:?}");
        }
        TripStep::Fail(_) => {}
        other => panic!("{other:?}"),
    }
    // Taken: the load screen (a reset), then the landing beside the destination; the trip walks on.
    w.combat.resets += 1;
    w.me.pos = dst.landing();
    let landed = trip.tick(&w, t0 + Duration::from_secs(5));
    assert!(matches!(landed, TripStep::Walk { .. } | TripStep::Wait), "{landed:?}");
    // Not an NPC with the teleport capability: the trip stops.
    let mut bad = Journey::begin(&dead_end(), &spot(), "the hunting spot", w.me.gold, 60, t0).unwrap().0;
    bad.walked(t0);
    let mut w2 = World::default();
    w2.me = w.me.clone();
    w2.me.pos = src.pos();
    w2.ents.insert(900, npc(src.ref_id(), src.pos()));
    w2.target = Some(900);
    w2.target_caps = 0x01;
    assert!(matches!(bad.tick(&w2, t0), TripStep::Fail(_)));
}

/// Teleporter 20, with an object id. The game refuses a select from beyond the teleporter's range (0xB45A
/// [2][4]); its own client walks up first. So does the trip.
fn gate20() -> &'static travel::Teleporter {
    travel::teleporter(20).unwrap()
}

fn beside_gate20() -> Pos {
    Pos { region: 0x5e79, x: 530.0, y: 2134.0, z: 100.0 }
}

/// A trip from beside teleporter 20 whose first ride leaves from it.
fn trip_from_gate20(t0: Instant) -> (Journey, World, Pos) {
    let gate = gate20();
    let dest = [23u32, 22, 37]
        .iter()
        .filter_map(|d| travel::teleporter(*d))
        .map(|n| Pos { x: n.pos().x + 40.0, ..n.pos() })
        .find(|d| {
            travel::plan_journey(&beside_gate20(), d, &HashSet::new(), 10_000_000, 60)
                .is_some_and(|s| s.iter().find_map(|l| if let Part::Ride { from, .. } = l { Some(*from) } else { None }) == Some(20))
        })
        .expect("a ride from teleporter 20");
    let mut w = World::default();
    w.me.gid = 1;
    w.me.gold = 10_000_000;
    w.me.pos = beside_gate20();
    let mut e = npc(gate.ref_id(), gate.pos());
    e.kind = Kind::Teleport;
    w.ents.insert(0x30d9b, e);
    let (mut trip, first) = Journey::begin(&beside_gate20(), &dest, "the hunting spot", w.me.gold, 60, t0).expect("a trip");
    assert!(matches!(first, TripStep::Walk { .. }), "{first:?}");
    assert_eq!(trip.walked(t0), TripStep::Wait);
    (trip, w, gate.pos())
}

#[test]
fn a_refused_teleporter_select_walks_up_to_it() {
    let refs = nix_native::refs::RefView::new(nix_native::refs::empty());
    let t0 = Instant::now();
    let (mut trip, mut w, gate) = trip_from_gate20(t0);
    // 112 away, within the walk's reach: select.
    assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(0x30d9b)));
    // The game refuses: too far (0xB45A [2][4]). The trip walks up to the teleporter itself.
    w.apply(0xB45A, &[2, 4], &refs);
    assert_eq!(w.select_refusal.map(|(_, c)| c), Some(4));
    assert_eq!(w.target, None);
    match trip.tick(&w, t0 + Duration::from_millis(1100)) {
        TripStep::Walk { to, stop, .. } => {
            assert_eq!(to, gate);
            assert_eq!(stop, travel::NEAR);
        }
        other => panic!("{other:?}"),
    }
    assert!(trip.walking() && trip.approaching());
    assert!(trip.notes().iter().any(|n| n.contains("refused the selection (code 0x04)")), "{:?}", trip.notes());
    // Beside it: selected again (a fresh wait), granted, and the portal request goes out.
    w.me.pos = Pos { x: gate.x - 20.0, ..gate };
    let t1 = t0 + Duration::from_secs(8);
    assert_eq!(trip.walked(t1), TripStep::Wait);
    assert_eq!(trip.tick(&w, t1 + Duration::from_secs(5)), TripStep::Send(cmd::select(0x30d9b)));
    w.apply(0xB45A, &[1, 0x9b, 0x0d, 0x03, 0x00, 0x80, 0, 0, 0], &refs);
    assert_eq!(w.target, Some(0x30d9b));
    assert!(matches!(trip.tick(&w, t1 + Duration::from_secs(5)), TripStep::Send((0x7495, _))));
}

#[test]
fn an_unanswered_teleporter_select_walks_up_once() {
    let t0 = Instant::now();
    let (mut trip, mut w, gate) = trip_from_gate20(t0);
    assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(0x30d9b)));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Send(cmd::select(0x30d9b)));
    // Three seconds without a grant: closer.
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(3)), TripStep::Walk { stop, .. } if stop == travel::NEAR));
    w.me.pos = Pos { x: gate.x - 25.0, ..gate };
    trip.walked(t0 + Duration::from_secs(5));
    // Still nothing: selects go on (no second approach), and the trip stops in the end.
    let mut t = t0 + Duration::from_secs(5);
    let mut selects = 0;
    let end = loop {
        match trip.tick(&w, t) {
            TripStep::Send(f) if f == cmd::select(0x30d9b) => selects += 1,
            TripStep::Wait => {}
            other => break other,
        }
        t += Duration::from_millis(500);
    };
    assert!(selects >= 3, "{selects}");
    assert!(t <= t0 + Duration::from_secs(5 + 40));
    assert!(matches!(end, TripStep::Fail(_)), "{end:?}");
}

#[test]
fn a_landing_far_from_the_next_teleporter_walks_up_before_selecting() {
    let t0 = Instant::now();
    let (mut trip, mut w, gate) = trip_from_gate20(t0);
    // As after a ride's landing: the next ride's teleporter is in view but 600 away: the trip walks up to
    // it first.
    w.me.pos = Pos { x: gate.x - 600.0, ..gate };
    match trip.tick(&w, t0) {
        TripStep::Walk { to, stop, .. } => {
            assert_eq!(to, gate);
            assert_eq!(stop, travel::teleporter_reach());
        }
        other => panic!("{other:?}"),
    }
    w.me.pos = Pos { x: gate.x - 120.0, ..gate };
    assert_eq!(trip.walked(t0 + Duration::from_secs(10)), TripStep::Wait);
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(10)), TripStep::Send(cmd::select(0x30d9b)));
}

/// At the teleporter, the source and destination of the plan's first ride, the trip at the teleporter.
fn at_first_teleporter(t0: Instant) -> (Journey, World, &'static travel::Teleporter, &'static travel::Teleporter) {
    let steps = travel::plan_journey(&dead_end(), &spot(), &HashSet::new(), 10_000_000, 60).unwrap();
    let Some(Part::Ride { from, to, .. }) = steps.iter().find(|s| matches!(s, Part::Ride { .. })).cloned() else { panic!() };
    let (src, dst) = (travel::teleporter(from).unwrap(), travel::teleporter(to).unwrap());
    let mut w = World::default();
    w.me.gid = 1;
    w.me.gold = 10_000_000;
    w.me.pos = src.pos();
    let (mut trip, _) = Journey::begin(&dead_end(), &spot(), "the hunting spot", w.me.gold, 60, t0).expect("a trip");
    assert_eq!(trip.walked(t0), TripStep::Wait);
    (trip, w, src, dst)
}

/// The ride is asked for only once the character stands: asked while the walk up still ran, the
/// ride often set it down away from the destination with the position from before.
#[test]
fn the_ride_waits_until_the_walk_has_stopped() {
    let t0 = Instant::now();
    let (mut trip, mut w, src, dst) = at_first_teleporter(t0);
    w.ents.insert(900, npc(src.ref_id(), src.pos()));
    assert_eq!(trip.tick(&w, t0), TripStep::Send(cmd::select(900)));
    w.target = Some(900);
    w.target_caps = 0x80;
    let near = Pos { x: src.pos().x + 5.0, ..src.pos() };
    w.me_segment = Some((near, src.pos(), t0, Duration::from_secs(1)));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(1)), TripStep::Wait);
    w.me_segment = None;
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(2)), TripStep::Send(travel::gate(900, dst.id())));
}

/// At the teleporter by its own reckoning and nothing in view: one stand-still move so the receipt
/// says where it stands; still nothing there afterwards, the trip stops as before.
#[test]
fn a_teleporter_out_of_view_where_it_should_stand_is_probed_once() {
    let t0 = Instant::now();
    let (mut trip, w, src, _) = at_first_teleporter(t0);
    assert_eq!(trip.tick(&w, t0), TripStep::Wait);
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(20)), TripStep::Send(cmd::move_to(0, src.pos())));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(30)), TripStep::Wait);
    assert!(matches!(trip.tick(&w, t0 + Duration::from_secs(40)), TripStep::Fail(_)));
}

/// The stand-still move's receipt puts it elsewhere (the position was stale): stopped there, and
/// the rest planned anew from there instead of failing.
#[test]
fn a_probe_that_moves_the_character_plans_anew() {
    let t0 = Instant::now();
    let (mut trip, mut w, src, dst) = at_first_teleporter(t0);
    assert_eq!(trip.tick(&w, t0), TripStep::Wait);
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(20)), TripStep::Send(cmd::move_to(0, src.pos())));
    // The receipt: really by the destination, walking to the stale spot.
    let real = dst.landing();
    w.me.pos = real;
    w.me_segment = Some((real, src.pos(), t0, Duration::from_secs(60)));
    assert_eq!(trip.tick(&w, t0 + Duration::from_secs(21)), TripStep::Send(cmd::move_to(0, real)));
    w.me_segment = None;
    let next = trip.tick(&w, t0 + Duration::from_secs(22));
    assert!(!matches!(next, TripStep::Fail(_)), "{next:?}");
    assert!(trip.notes().iter().any(|n| n.contains("planned anew")), "{:?}", trip.notes());
}
