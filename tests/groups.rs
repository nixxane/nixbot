//! Leveling parties (groups.rs): the plan's groups (level gap, size, stability, leader, towns,
//! opting out), the party settings a place gives, party.rs's leave for a group of one and a fresh
//! start for a new plan, the crowding penalty without party members, and two bots: the leader picks
//! for the lowest member and the member hunts at the leader's spot. Settings go to a temporary folder.

use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use nix_native::{
    bot::Bot,
    groups::{self, regroup, Group, Person, Planner, Report, View},
    leveling::{self, Spots},
    party::{self, Party, PartySettings},
    profile::Profile,
    refs::{self, RefView},
    town,
    wire::Pos,
    world::{Entity, Kind, World},
};

fn p(name: &str, level: u8) -> Person {
    Person { name: name.into(), level, town: "CH".into() }
}

fn names(g: &Group) -> Vec<&str> {
    g.members.iter().map(String::as_str).collect()
}

#[test]
fn groups_hold_levels_within_five() {
    let people = [p("a", 30), p("b", 28), p("c", 26), p("d", 24), p("e", 20), p("f", 12)];
    let g = regroup(&[], &people);
    assert_eq!(g.len(), 3, "{g:?}");
    assert_eq!(names(&g[0]), ["a", "b", "c"]);
    assert_eq!(names(&g[1]), ["d", "e"]);
    assert_eq!(names(&g[2]), ["f"], "a group of one");
    // The leader is the highest; ties go by name, in any input order.
    assert_eq!(g[0].leader, "a");
    let mut rev = people.to_vec();
    rev.reverse();
    assert_eq!(regroup(&[], &rev), g, "deterministic");
    let tie = regroup(&[], &[p("zed", 20), p("amy", 20)]);
    assert_eq!(tie[0].leader, "amy");
}

#[test]
fn a_group_holds_eight_at_most() {
    let people: Vec<Person> = (0..10).map(|i| p(&format!("c{i}"), 88)).collect();
    let g = regroup(&[], &people);
    assert_eq!(g.iter().map(|g| g.members.len()).collect::<Vec<_>>(), [8, 2]);
}

#[test]
fn while_leveling_a_group_holds_four_at_most() {
    // Under level 60: parties of 4 (small leveling spots); from 60 parties of 8 (the Wing farm).
    let people: Vec<Person> = (0..10).map(|i| p(&format!("c{i}"), 20)).collect();
    let g = regroup(&[], &people);
    assert_eq!(g.iter().map(|g| g.members.len()).collect::<Vec<_>>(), [4, 4, 2]);
    let edge: Vec<Person> = (0..10).map(|i| p(&format!("e{i}"), groups::GROUP_SMALL_BELOW)).collect();
    assert_eq!(regroup(&[], &edge).iter().map(|g| g.members.len()).collect::<Vec<_>>(), [8, 2], "60 is a farm level");
    let below: Vec<Person> = (0..6).map(|i| p(&format!("b{i}"), groups::GROUP_SMALL_BELOW - 1)).collect();
    assert_eq!(regroup(&[], &below).iter().map(|g| g.members.len()).collect::<Vec<_>>(), [4, 2]);
    // A group of 8 from an earlier plan (the old size) is cut to 4 at the next plan, keeping its leader.
    let old = Group { town: "CH".into(), leader: "c0".into(), members: (0..8).map(|i| format!("c{i}")).collect(), carry: false };
    let again = regroup(&[old], &people);
    assert!(again.iter().all(|g| g.members.len() <= 4), "{again:?}");
    assert!(again.iter().any(|g| g.leader == "c0" && g.members.len() == 4), "{again:?}");
}

#[test]
fn towns_never_mix() {
    let mut wc = p("w", 20);
    wc.town = "WC".into();
    let g = regroup(&[], &[p("a", 20), wc, p("b", 19)]);
    assert_eq!(g.len(), 2);
    assert!(g.iter().any(|g| g.town == "WC" && names(g) == ["w"]));
    assert!(g.iter().any(|g| g.town == "CH" && names(g) == ["a", "b"]));
}

#[test]
fn groups_are_stable() {
    // Fresh, these four would be one group; kept, the two groups stay as they are.
    let prev = vec![
        Group { town: "CH".into(), leader: "a".into(), members: vec!["a".into(), "b".into()], carry: false },
        Group { town: "CH".into(), leader: "c".into(), members: vec!["c".into(), "d".into()], carry: false },
    ];
    let people = [p("a", 20), p("b", 15), p("c", 19), p("d", 18)];
    assert_eq!(regroup(&[], &people).len(), 1);
    assert_eq!(regroup(&prev, &people), prev);
    // A newcomer joins the larger fitting group rather than starting one.
    let mut more = people.to_vec();
    more.push(p("n", 17));
    let g = regroup(&prev, &more);
    assert_eq!(g.len(), 2);
    assert!(g.iter().any(|g| g.members.contains(&"n".to_string())));
    // The leader levels away from its member: neither fits the other. The member moves to the
    // group it fits (keeping that group's leader), the old leader starts a group of its own.
    let people = [p("a", 25), p("b", 19), p("c", 18), p("d", 17)];
    let g = regroup(&prev, &people);
    assert_eq!(g.len(), 2, "{g:?}");
    assert_eq!((g[0].leader.as_str(), names(&g[0])), ("c", vec!["b", "c", "d"]));
    assert_eq!(names(&g[1]), ["a"]);
    // The plan again with nothing changed: the same.
    assert_eq!(regroup(&g, &people), g);
}

#[test]
fn the_leader_stays_and_hands_over_when_gone() {
    let prev = vec![Group { town: "CH".into(), leader: "a".into(), members: vec!["a".into(), "b".into(), "c".into()], carry: false }];
    // b overtakes a: a still leads.
    let g = regroup(&prev, &[p("a", 20), p("b", 22), p("c", 19)]);
    assert_eq!(g[0].leader, "a");
    // a is gone: the next highest leads.
    let g = regroup(&prev, &[p("b", 18), p("c", 19)]);
    assert_eq!(g[0].leader, "c");
    assert_eq!(names(&g[0]), ["c", "b"]);
}

fn report(name: &str, level: u8, town: &str) -> Report {
    Report { name: name.into(), level, town: Some(town.into()), alive: true, wants: true, main: None, spot: None, arrived: false }
}

#[test]
fn the_planner_waits_expires_and_respects_a_manual_main() {
    let mut pl = Planner::default();
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    pl.report(report("a", 20, "CH"), at(0));
    pl.report(report("b", 18, "CH"), at(1));
    // A main played by hand (not reported): b2 keeps its own party settings.
    pl.report(Report { main: Some("HandMain".into()), ..report("b2", 18, "CH") }, at(1));
    // A main that is a leveling character here: c keeps its own party settings, and so does
    // the main (a0), so the player's party is never split.
    pl.report(report("a0", 19, "CH"), at(0));
    pl.report(Report { main: Some("a0".into()), ..report("c", 17, "CH") }, at(1));
    pl.report(report("c0", 17, "CH"), at(1));
    // Not opted in, and under level 5.
    pl.report(Report { wants: false, ..report("d", 18, "CH") }, at(1));
    pl.report(report("e", 4, "CH"), at(1));
    assert!(pl.view("a", at(10)).is_none(), "the first plan waits REPLAN after the first report");
    let v = pl.view("a", at(30)).unwrap();
    assert!(v.lead);
    assert_eq!(v.members, ["a", "b", "c0"]);
    assert_eq!((v.min, v.max), (17, 20));
    for n in ["a0", "b2", "c", "d", "e"] {
        assert!(pl.view(n, at(31)).is_none(), "{n}");
    }
    let vb = pl.view("b", at(31)).unwrap();
    assert!(!vb.lead && vb.leader == "a");
    // The leader goes quiet: after REPORT_TTL and the next plan, b leads.
    for s in [60, 90, 120, 150] {
        pl.report(report("b", 18, "CH"), at(s));
        pl.report(report("c0", 17, "CH"), at(s));
    }
    let vb = pl.view("b", at(151)).unwrap();
    assert!(vb.lead, "{vb:?}");
    assert_eq!(vb.members, ["b", "c0"]);
    // The joiner gone quiet: a0 is named by no one any more and joins the plan at the next one.
    pl.report(report("a0", 19, "CH"), at(152));
    pl.report(report("b", 18, "CH"), at(181));
    pl.report(report("c0", 17, "CH"), at(181));
    pl.report(report("a0", 19, "CH"), at(181));
    assert!(pl.view("a0", at(182)).is_some(), "no longer anyone's main: in the plan");
    // A member whose home town changed is out of the group until the next plan.
    pl.report(report("c0", 17, "WC"), at(183));
    assert!(pl.view("c0", at(183)).is_none());
}

#[test]
fn members_flag_the_spot_for_their_leader_only() {
    let mut pl = Planner::default();
    let t0 = Instant::now();
    pl.report(report("a", 20, "CH"), t0);
    pl.report(report("b", 18, "CH"), t0);
    pl.report(report("x", 40, "CH"), t0);
    pl.view("a", t0 + groups::REPLAN);
    pl.flag("x", "k", "no monsters", t0);
    assert_eq!(pl.take_flag("a", "k", t0 + groups::REPLAN), None, "x is not a's member");
    pl.flag("b", "k", "no monsters", t0);
    assert_eq!(pl.take_flag("a", "k", t0 + groups::REPLAN), Some(("b".into(), "no monsters".into())));
    assert_eq!(pl.take_flag("a", "k", t0 + groups::REPLAN), None, "taken once");
}

fn view(lead: bool, members: &[&str], min: u8, max: u8) -> View {
    View { leader: members[0].into(), members: members.iter().map(|m| m.to_string()).collect(), lead, min, max, leader_spot: None, carry: false, away: vec![] }
}

#[test]
fn a_place_gives_party_settings() {
    let base = PartySettings { accept_res: true, auto_res: true, res_radius: 400.0, join_main: true, main_name: "old".into(), level_groups: true, ..Default::default() };
    let s = view(true, &["Lead", "Bee", "Cee"], 21, 25).settings(&base, 3);
    assert!(s.auto_recruit && s.auto_accept && s.exp_share && !s.item_share && !s.join_main && !s.solo);
    assert_eq!(s.accept_names, ["bee", "cee"]);
    assert!(groups::TITLES.contains(&s.title.as_str()) && s.title.encode_utf16().count() <= 50, "{}", s.title);
    assert_eq!((s.min, s.max), (20, 26), "every level that fits the group");
    assert!(s.accept_res && s.auto_res && s.res_radius == 400.0, "resurrection settings kept");
    assert_eq!(s.plan, 3);
    let m = view(false, &["Lead", "Bee"], 21, 25).settings(&base, 4);
    assert!(m.join_main && !m.auto_recruit && !m.auto_accept && !m.solo);
    assert_eq!(m.main_name, "Lead");
    let solo = view(true, &["Lead"], 21, 21).settings(&base, 5);
    assert!(solo.solo && !solo.join_main && !solo.auto_recruit);
}

// ───────────────────────────── party.rs with a plan ─────────────────────────────

fn row(id: u32, name: &str) -> Vec<u8> {
    let mut p = vec![0x13];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&(name.len() as u16).to_le_bytes());
    p.extend_from_slice(name.as_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(20);
    p
}

fn in_party(w: &mut World, r: &RefView, leader: u32, members: &[(u32, &str)]) {
    let mut p = vec![3];
    p.extend_from_slice(&leader.to_le_bytes());
    p.push(1);
    p.push(members.len() as u8);
    for (id, n) in members {
        p.extend_from_slice(&row(*id, n));
    }
    w.apply(0x35D6, &p, r);
}

fn board(leader: &str) -> Vec<u8> {
    let mut p = vec![1, 1, 1, 1];
    p.extend_from_slice(&42u32.to_le_bytes());
    p.extend_from_slice(&1042u32.to_le_bytes());
    p.extend_from_slice(&(leader.len() as u16).to_le_bytes());
    p.extend_from_slice(leader.as_bytes());
    p.extend_from_slice(&[0, 2, 1, 0, 15, 26, 0, 0]);
    p
}

fn party_world() -> (World, RefView) {
    let mut w = World::default();
    w.me.gid = 7;
    w.me.name = "Bee".into();
    w.me.level = 20;
    w.me.hp = 100;
    w.me.max_hp = 100;
    (w, RefView::new(refs::empty()))
}

#[test]
fn a_group_of_one_leaves_an_old_plans_party() {
    let (mut w, r) = party_world();
    let solo = view(true, &["Bee"], 20, 20).settings(&PartySettings::default(), 1);
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &solo, t0), None, "not in a party: nothing");
    in_party(&mut w, &r, 9, &[(9, "Lead"), (7, "Bee")]);
    assert_eq!(p.tick(&w, &r, &solo, t0), None, "waits a moment first");
    assert_eq!(p.tick(&w, &r, &solo, t0 + Duration::from_secs(7)), None);
    let left = (8..=16).find_map(|s| p.tick(&w, &r, &solo, t0 + Duration::from_secs(s)));
    assert_eq!(left, Some(party::leave()));
}

#[test]
fn a_new_plan_is_not_held_by_the_application_rest() {
    let (mut w, r) = party_world();
    let mut p = Party::default();
    let t0 = Instant::now();
    let s = |n: u64| t0 + Duration::from_secs(n);
    let set = view(false, &["Lead", "Bee"], 20, 20).settings(&PartySettings::default(), 1);
    let mut t = 0;
    for _ in 0..3 {
        assert_eq!(p.tick(&w, &r, &set, s(t)), Some(party::page(1)));
        w.apply(0xB588, &board("Lead"), &r);
        assert_eq!(p.tick(&w, &r, &set, s(t + 3)), Some(party::join(42)));
        t += 25;
    }
    assert_eq!(p.tick(&w, &r, &set, s(t)), None);
    assert!(p.message.contains("3 times"), "{}", p.message);
    // The same leader under a new plan generation: at once.
    let fresh = PartySettings { plan: 2, ..set };
    assert_eq!(p.tick(&w, &r, &fresh, s(t + 1)), Some(party::page(1)));
}

// ───────────────────────────── spots ─────────────────────────────

#[test]
fn the_crowding_penalty_ignores_party_members() {
    let t0 = Instant::now();
    let key = "test-groups:1:2";
    leveling::claim("GrpA", key, t0);
    leveling::claim("GrpB", key, t0);
    leveling::claim("GrpX", key, t0);
    assert_eq!(leveling::others(key, "GrpA", t0), 2);
    assert_eq!(leveling::others_except(key, "GrpA", &["GrpA".into(), "GrpB".into()], t0), 1);
    for n in ["GrpA", "GrpB", "GrpX"] {
        leveling::release(n);
    }
}

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("groups-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
}

fn leveler(name: &str, level: u32, at: Pos) -> (World, Bot) {
    let mut w = World::default();
    w.me.gid = 200_000 + level;
    w.me.name = name.into();
    w.me.level = level;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.model_ref = 1907;
    w.me.pos = at;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    let mut p = Profile::default();
    p.hp_pct = None;
    p.mp_pct = None;
    p.normal_attack = false;
    p.leveling.on = true;
    p.leveling.skills = false;
    p.leveling.gear = false;
    p.leveling.move_town = false;
    p.party.level_groups = true;
    p.home_town = Some("CH".into());
    p.travel = false;
    (w, Bot::new(p, at))
}

#[test]
fn the_leader_picks_for_the_highest_and_the_member_follows() {
    temp_data();
    let jangan = town::towns().iter().find(|t| t.key == "CH").unwrap().arrival;
    let data = &leveling::data().spots;
    let own = Spots::default().spot(data, 20, &jangan, &jangan, &jangan).unwrap();
    let low = Spots::default().spot(data, 15, &jangan, &jangan, &jangan).unwrap();
    assert!(own.spot.level > 15, "the leader's own pick differs: {own:?}");
    let (wa, mut a) = leveler("GrpLeadTest", 20, jangan);
    let (wb, mut b) = leveler("GrpMemberTest", 15, jangan);
    let r = RefView::new(refs::empty());
    // Both were seen a plan's wait ago.
    let t0 = Instant::now();
    groups::report(report("GrpLeadTest", 20, "CH"), t0);
    groups::report(report("GrpMemberTest", 15, "CH"), t0);
    let mut t = t0 + groups::REPLAN + Duration::from_secs(1);
    // The plan is process-wide (other tests' bots report to it too, and may have planned last):
    // up to two replans, as the carry test waits.
    // Once grouped, the 30 ticks the plan used to get (the member's reports follow).
    let mut left: Option<u32> = None;
    for _ in 0..180 {
        a.tick(&wa, &r, None, t);
        b.tick(&wb, &r, None, t);
        t += Duration::from_millis(500);
        if left.is_none() && a.group.as_ref().is_some_and(|v| v.lead && v.min == 15) && b.group.as_ref().is_some_and(|v| !v.lead) {
            left = Some(30);
        }
        if let Some(n) = left.as_mut() {
            *n -= 1;
            if *n == 0 {
                break;
            }
        }
    }
    assert!(a.group.as_ref().is_some_and(|v| v.lead && v.min == 15), "{:?}", a.group);
    assert!(b.group.as_ref().is_some_and(|v| !v.lead && v.leader == "GrpLeadTest"), "{:?}", b.group);
    let pa = a.spots.current.clone().expect("leader's spot");
    // The group hunts at its highest member's level.
    assert_eq!(pa.key, own.key, "picked for the highest member: {pa:?}");
    let _ = low;
    let pb = b.spots.current.clone().expect("member's spot");
    assert_eq!(pb.key, pa.key, "the member hunts at the leader's spot");
    assert_eq!((b.center.region, b.center.x, b.center.z), (pa.spot.pos.region, pa.spot.pos.x, pa.spot.pos.z));
    assert!(a.events.iter().any(|e| e.contains("party: leading ") && e.contains("(members: GrpMemberTest)")), "{:?}", a.events);
    assert!(b.events.iter().any(|e| e.contains("party: joining GrpLeadTest's group")), "{:?}", b.events);
    assert!(b.events.iter().any(|e| e.contains("following GrpLeadTest")), "{:?}", b.events);
    // The member stands in Jangan, walking to the spot: the leader's view has it away.
    let v = groups::view("GrpLeadTest", t).expect("the leader's place");
    assert_eq!(v.away, ["GrpMemberTest"], "{v:?}");
}

// ───────────────────────────── carry groups ─────────────────────────────

#[test]
fn a_carry_group_forms_and_shares_experience() {
    groups::set_carry(true);
    let g = regroup(&[], &[p("x", 78), p("c", 88), p("y", 82)]);
    assert_eq!(g.len(), 1, "{g:?}");
    assert!(g[0].carry);
    assert_eq!(g[0].leader, "c");
    assert_eq!(names(&g[0]), ["c", "y", "x"], "10 levels apart, LEVEL_GAP aside");
    // Deterministic, and kept as it is.
    assert_eq!(regroup(&g, &[p("y", 82), p("c", 88), p("x", 78)]), g);
    // Two carriers: CARRY_MAX each at most; the fifth candidate pairs as usual.
    let g = regroup(&[], &[p("c", 88), p("d", 90), p("x", 78), p("y", 82), p("z", 80), p("u", 76), p("v", 75)]);
    let carry: Vec<&Group> = g.iter().filter(|g| g.carry).collect();
    assert_eq!(carry.len(), 2, "{g:?}");
    assert!(carry.iter().all(|g| g.members.len() == 1 + groups::CARRY_MAX), "{g:?}");
    assert!(g.iter().any(|g| !g.carry && names(g) == ["v"]), "{g:?}");
    // The carrier's party: exp share, a listing every carried level fits, the carried on the accept list.
    let v = View { carry: true, ..view(true, &["Car", "Bee", "Cee"], 78, 88) };
    let s = v.settings(&PartySettings::default(), 1);
    assert!(s.exp_share && s.need_exp_share && s.auto_recruit && s.auto_accept, "{s:?}");
    assert_eq!((s.min, s.max), (75, 90));
    assert_eq!(s.accept_names, ["bee", "cee"]);
    assert!(groups::TITLES.contains(&s.title.as_str()), "{}", s.title);
    let m = View { carry: true, ..view(false, &["Car", "Bee"], 78, 88) };
    assert!(m.carried());
    assert!(m.settings(&PartySettings::default(), 1).join_main);
    // A normal pair's leader is not made to re-form its party.
    assert!(!view(true, &["Lead", "Bee"], 21, 25).settings(&PartySettings::default(), 1).need_exp_share);
}

#[test]
fn reaching_85_ends_being_carried_at_the_next_plan() {
    groups::set_carry(true);
    let prev = regroup(&[], &[p("c", 88), p("x", 78), p("y", 82)]);
    let g = regroup(&prev, &[p("c", 88), p("x", 78), p("y", 85)]);
    let carry = g.iter().find(|g| g.carry).unwrap();
    assert_eq!(names(carry), ["c", "x"], "{g:?}");
    assert!(g.iter().any(|g| !g.carry && names(g) == ["y"]), "{g:?}");
    // The last carried goes too: the carrier is back in the pairs.
    let g = regroup(&g, &[p("c", 88), p("x", 85), p("y", 85)]);
    assert!(g.iter().all(|g| !g.carry), "{g:?}");
    // In the planner: at the next plan, not before.
    let mut pl = Planner::default();
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    pl.report(report("c", 88, "CH"), at(0));
    pl.report(report("x", 84, "CH"), at(0));
    let v = pl.view("x", at(30)).unwrap();
    assert!(v.carried() && v.leader == "c", "{v:?}");
    pl.report(report("c", 88, "CH"), at(40));
    pl.report(report("x", 85, "CH"), at(40));
    assert!(pl.view("x", at(45)).unwrap().carried(), "the plan of 30 s still stands");
    let v = pl.view("x", at(61)).unwrap();
    assert!(!v.carried() && !v.carry, "{v:?}");
}

#[test]
fn with_no_carriers_pairs_form_as_before() {
    let people = [p("a", 86), p("b", 84), p("c", 80), p("d", 78), p("e", 70)];
    let g = regroup(&[], &people);
    assert!(g.iter().all(|g| !g.carry));
    assert_eq!(g.iter().map(names).collect::<Vec<_>>(), [vec!["a", "b"], vec!["c", "d"], vec!["e"]]);
    // Carriers with nobody to carry pair as usual too.
    let g = regroup(&[], &[p("c", 88), p("d", 87), p("e", 86)]);
    assert!(g.iter().all(|g| !g.carry));
    assert_eq!(names(&g[0]), ["c", "d", "e"], "groups of up to 8 within 5 levels");
}

#[test]
fn the_standoff_keeps_away_from_the_monsters() {
    groups::set_carry(true);
    let at = |x: f32, z: f32| Pos { region: 23664, x, y: 0.0, z };
    let carrier = at(1000.0, 1000.0);
    // Monsters east of the carrier: the member goes west, STANDOFF off.
    let mobs = [at(1150.0, 1000.0), at(1200.0, 1050.0), at(1200.0, 950.0)];
    let to = groups::standoff(&carrier, &at(1000.0, 1100.0), &mobs).unwrap();
    assert!((to.dist(&carrier).unwrap() - groups::STANDOFF).abs() < 1.0, "{to:?}");
    assert!(to.x < carrier.x - 400.0, "{to:?}");
    // In the band with no monster near it: it stays.
    assert_eq!(groups::standoff(&carrier, &to, &mobs), None);
    assert_eq!(groups::standoff(&carrier, &at(1000.0, 1400.0), &[]), None);
    // Too close, too far: it moves; with no monsters, on its own side.
    let to = groups::standoff(&carrier, &at(1000.0, 1100.0), &[]).unwrap();
    assert!((to.z - 1450.0).abs() < 1.0 && (to.x - 1000.0).abs() < 1.0, "{to:?}");
    assert!(groups::standoff(&carrier, &at(1000.0, 1900.0), &[]).is_some());
    // A monster wandering up to it in the band: it moves when the aim point is clearer.
    let mob = [at(1000.0, 1450.0), at(1300.0, 1000.0)];
    assert!(groups::standoff(&carrier, &at(1050.0, 1450.0), &mob).is_some());
}

fn ent(kind: Kind, name: Option<&str>, at: Pos) -> Entity {
    Entity { ref_id: 1933, kind, pos: at, name: name.map(Into::into), hp: Some(500), dead: false, rarity: 0, aux: 0, attack_flags: 0x10, gold: 0, owner: None, owner_gid: None }
}

/// Ticks 300 ms apart, the server moving the character where it asks.
fn drive(bot: &mut Bot, w: &mut World, r: &RefView, t: &mut Instant, n: usize) -> Vec<(u16, Vec<u8>)> {
    let mut sent = vec![];
    for _ in 0..n {
        *t += Duration::from_millis(300);
        let out = bot.tick(w, r, None, *t);
        for (op, p) in &out {
            if *op == 0x0009 {
                w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: 0.0, z: i16::from_le_bytes([p[12], p[13]]) as f32 };
            }
        }
        sent.extend(out);
    }
    sent
}

#[test]
fn a_carried_member_does_not_attack_and_stays_in_the_band() {
    groups::set_carry(true);
    temp_data();
    let at = |x: f32, z: f32| Pos { region: 23664, x, y: 0.0, z };
    let (mut w, mut bot) = leveler("CarriedTest", 78, at(1000.0, 1050.0));
    // Not reported to the process-wide plan: the place is set here.
    bot.profile.party.level_groups = false;
    bot.profile.town.enabled = false;
    bot.profile.normal_attack = true;
    bot.profile.radius = 600.0;
    bot.group = Some(View { carry: true, ..view(false, &["CarrierTest", "CarriedTest"], 78, 88) });
    w.ents.insert(1, ent(Kind::Player, Some("CarrierTest"), at(1000.0, 1000.0)));
    // Monsters east of the carrier, one right beside the member.
    w.ents.insert(2, ent(Kind::Monster, None, at(1150.0, 1000.0)));
    w.ents.insert(3, ent(Kind::Monster, None, at(1080.0, 1060.0)));
    let r = RefView::new(refs::empty());
    let mut t = Instant::now();
    let sent = drive(&mut bot, &mut w, &r, &mut t, 60);
    let fights = sent.iter().filter(|(op, p)| *op == 0x72CD && matches!(p.get(1), Some(1) | Some(2) | Some(4))).count();
    assert_eq!(fights, 0, "no attack, skill or pickup: {sent:?}");
    assert_eq!(bot.target, None);
    let d = w.me.pos.dist(&at(1000.0, 1000.0)).unwrap();
    assert!((groups::STANDOFF_MIN..=groups::STANDOFF_MAX).contains(&d), "{d} {:?} {:?}", w.me.pos, bot.events);
    assert!(w.me.pos.x < 1000.0, "away from the monsters: {:?}", w.me.pos);
    // The carrier walks 1 500 west: the member says so and follows into the band.
    w.ents.get_mut(&1).unwrap().pos = Pos { region: 23663, x: 1420.0, y: 0.0, z: 1000.0 };
    drive(&mut bot, &mut w, &r, &mut t, 60);
    let carrier = w.ents[&1].pos;
    let d = w.me.pos.dist(&carrier).unwrap();
    assert!((groups::STANDOFF_MIN..=groups::STANDOFF_MAX).contains(&d), "{d} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("carry: out of range of CarrierTest (") && e.ends_with("away); moving closer")), "{:?}", bot.events);
    // Hit: it fights back.
    w.ents.get_mut(&3).unwrap().pos = Pos { x: w.me.pos.x + 30.0, ..w.me.pos };
    let mut hit = vec![];
    for _ in 0..10 {
        t += Duration::from_millis(300);
        w.combat.attackers.insert(3, t);
        hit.extend(bot.tick(&w, &r, None, t));
    }
    assert!(hit.contains(&nix_native::cmd::attack(3)), "{hit:?} {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.ends_with("carry: attacked; fighting back")), "{:?}", bot.events);
}

#[test]
fn the_carry_groups_spot_is_the_carriers_level() {
    groups::set_carry(true);
    temp_data();
    let hotan = town::towns().iter().find(|t| t.key == "KT").unwrap().arrival;
    let data = &leveling::data().spots;
    let own = Spots::default().spot(data, 88, &hotan, &hotan, &hotan).unwrap();
    let low = Spots::default().spot(data, 78, &hotan, &hotan, &hotan).unwrap();
    assert_ne!(own.key, low.key);
    let (wa, mut a) = leveler("CarryLeadTest", 88, hotan);
    let (wb, mut b) = leveler("CarryMemberTest", 78, hotan);
    a.profile.home_town = Some("KT".into());
    b.profile.home_town = Some("KT".into());
    let r = RefView::new(refs::empty());
    let t0 = Instant::now();
    groups::report(report("CarryLeadTest", 88, "KT"), t0);
    groups::report(report("CarryMemberTest", 78, "KT"), t0);
    let mut t = t0 + groups::REPLAN + Duration::from_secs(1);
    // The plan is process-wide (another test's bots report to it too): up to two replans.
    for _ in 0..150 {
        a.tick(&wa, &r, None, t);
        b.tick(&wb, &r, None, t);
        t += Duration::from_millis(500);
        if a.group.as_ref().is_some_and(|v| v.carry) && a.spots.current.is_some() && b.spots.current.as_ref().map(|p| &p.key) == a.spots.current.as_ref().map(|p| &p.key) {
            break;
        }
    }
    assert!(a.group.as_ref().is_some_and(|v| v.lead && v.carry && v.min == 78), "{:?}", a.group);
    let pa = a.spots.current.clone().expect("carrier's spot");
    assert_eq!(pa.key, own.key, "the carrier's own level: {pa:?}");
    let pb = b.spots.current.clone().expect("carried member's spot");
    assert_eq!(pb.key, pa.key, "the carried go to the carrier's spot");
    assert!(a.events.iter().any(|e| e.contains("carry: carrying CarryMemberTest")), "{:?}", a.events);
    assert!(b.events.iter().any(|e| e.contains("carry: carried by CarryLeadTest at")), "{:?}", b.events);
}

#[test]
fn carry_groups_are_off_by_default_and_pairs_form() {
    // CARRY_ON is process-wide: this checks the plain function, not the switch other tests set.
    let people = [p("big", 88), p("low", 78), p("mid", 84)];
    let g = groups::regroup_with(&[], &people, false);
    assert!(g.iter().all(|g| !g.carry), "{g:?}");
}

// ───────────────────────────── leaders wait for the partner ─────────────────────────────

fn pick_at(key: &str) -> leveling::Pick {
    let spot = leveling::Spot { pos: Pos { region: 1, x: 0.0, y: 0.0, z: 0.0 }, level: 20, low: 20, high: 20, spawns: 6 };
    leveling::Pick { spot, key: key.into(), score: 0.0 }
}

#[test]
fn members_walking_to_the_leaders_spot_are_away() {
    let mut pl = Planner::default();
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    pl.report(Report { spot: Some(pick_at("lead-spot")), arrived: true, ..report("WaitA", 22, "CH") }, at(0));
    pl.report(Report { spot: Some(pick_at("lead-spot")), ..report("WaitB", 20, "CH") }, at(0));
    let v = pl.view("WaitA", at(30)).unwrap();
    assert!(v.lead);
    assert_eq!(v.away, ["WaitB"], "on the leader's spot, not there yet");
    // Arrived: nobody away.
    pl.report(Report { spot: Some(pick_at("lead-spot")), arrived: true, ..report("WaitB", 20, "CH") }, at(31));
    assert!(pl.view("WaitA", at(31)).unwrap().away.is_empty());
    // Another spot (not following yet), or dead: not walking to the leader's spot.
    pl.report(Report { spot: Some(pick_at("own-spot")), ..report("WaitB", 20, "CH") }, at(32));
    assert!(pl.view("WaitA", at(32)).unwrap().away.is_empty());
    pl.report(Report { spot: Some(pick_at("lead-spot")), alive: false, ..report("WaitB", 20, "CH") }, at(33));
    assert!(pl.view("WaitA", at(33)).unwrap().away.is_empty());
}

/// A group leader at the level 1 spot by Jangan, its place set here (not reported to the
/// process-wide plan): the group's lowest level `min`, `away` walking to its spot.
///
/// One such test at a time, and its claim on the spot goes with it: spots are claimed for the whole
/// process, and a claim of the other test would move this leader off as crowded.
fn leader_at_its_spot(name: &'static str) -> (World, Bot, Alone) {
    static ONE: Mutex<()> = Mutex::new(());
    let alone = Alone(name, ONE.lock().unwrap_or_else(|e| e.into_inner()));
    temp_data();
    let jangan = town::towns().iter().find(|t| t.key == "CH").unwrap().arrival;
    let pick = Spots::default().spot(&leveling::data().spots, 1, &jangan, &jangan, &jangan).unwrap();
    let (w, mut bot) = leveler(name, 12, pick.spot.pos);
    bot.profile.party.level_groups = false;
    bot.profile.town.enabled = false;
    bot.profile.center = Some(pick.spot.pos);
    bot.center = pick.spot.pos;
    bot.group = Some(view(true, &[name, "WalkingMate"], 1, 1));
    (w, bot, alone)
}

struct Alone(&'static str, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Drop for Alone {
    fn drop(&mut self) {
        leveling::release(self.0);
    }
}

#[test]
fn the_leader_does_not_move_while_a_member_walks_and_does_after_three_minutes() {
    let (w, mut bot, _alone) = leader_at_its_spot("WaitLeadTest");
    let start = bot.center;
    let r = RefView::new(refs::empty());
    let t0 = Instant::now();
    let tick = |bot: &mut Bot, from: u64, to: u64| {
        let mut s = from;
        while s <= to {
            bot.tick(&w, &r, None, t0 + Duration::from_secs(s));
            s += 2;
        }
    };
    // The level 1 spot is the group's while its highest is level 1.
    tick(&mut bot, 0, 10);
    assert_eq!(bot.center, start, "{:?}", bot.events);
    // The group's highest is level 10 now (the level 1 spot is out of its window), and the member
    // is still walking to the spot: the leader keeps it...
    bot.group = Some(View { away: vec!["WalkingMate".into()], ..view(true, &["WaitLeadTest", "WalkingMate"], 10, 10) });
    tick(&mut bot, 12, groups::LEADER_WAIT.as_secs() - 4);
    assert_eq!(bot.center, start, "{:?}", bot.events);
    // ...until LEADER_WAIT after its last move.
    tick(&mut bot, groups::LEADER_WAIT.as_secs(), groups::LEADER_WAIT.as_secs() + 10);
    assert_ne!(bot.center, start, "{:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("group level 10: hunting moves to a level ") && e.contains("; level window)")), "{:?}", bot.events);
}

#[test]
fn the_leader_moves_at_once_when_the_member_is_there() {
    let (w, mut bot, _alone) = leader_at_its_spot("NoWaitLeadTest");
    let start = bot.center;
    let r = RefView::new(refs::empty());
    let t0 = Instant::now();
    for s in (0..=10).step_by(2) {
        bot.tick(&w, &r, None, t0 + Duration::from_secs(s));
    }
    assert_eq!(bot.center, start);
    bot.group = Some(view(true, &["NoWaitLeadTest", "WalkingMate"], 10, 10));
    for s in (12..=20).step_by(2) {
        bot.tick(&w, &r, None, t0 + Duration::from_secs(s));
    }
    assert_ne!(bot.center, start, "{:?}", bot.events);
}

#[test]
fn group_members_wait_at_their_own_points_around_the_spot() {
    temp_data();
    let jangan = town::towns().iter().find(|t| t.key == "CH").unwrap().arrival;
    let center = Pos { x: 900.0, z: 900.0, ..jangan };
    let names = ["AnchA", "AnchB", "AnchC", "AnchD"];
    let mut points = vec![];
    for n in names {
        let (w, mut bot) = leveler(n, 30, center);
        bot.center = center;
        bot.profile.center = Some(center);
        // Alone: the center itself.
        assert_eq!(bot.anchor(&w), center);
        bot.group = Some(view(n == "AnchA", &names, 30, 30));
        let a = bot.anchor(&w);
        let d = a.dist(&center).unwrap();
        assert!((d - bot.profile.radius * 0.5).abs() < 1.0, "{n}: {d}");
        points.push(a);
    }
    // Spread out: no two members share a point.
    for i in 0..points.len() {
        for j in i + 1..points.len() {
            assert!(points[i].dist(&points[j]).unwrap() > 50.0, "{i} {j}: {points:?}");
        }
    }
}
