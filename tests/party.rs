//! Party play (party.rs): the party and matching packets decode, a member finds the main's listing
//! and applies, a leader accepts an applicant, a dead member accepts a resurrection, a living one
//! raises a fallen member with its best raise, member drops follow item share, and three
//! applications with no join rest ten minutes.

use std::time::{Duration, Instant};

use nix_native::{
    cmd,
    party::{self, Party, PartySettings},
    raise::{Order, Rescue},
    refs::{self, RefView, SkillRef},
    wire::Pos,
    world::{Entity, Kind, World},
};

const ME: u32 = 100_003;
const LEADER: u32 = 100_010;
const HEALER: u32 = 100_011;

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "lanternOak".into();
    w.me.level = 60;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.pos = at(100.0);
    w
}

fn player(name: &str, x: f32, dead: bool) -> Entity {
    Entity {
        ref_id: 1907,
        kind: Kind::Player,
        pos: at(x),
        name: Some(name.into()),
        hp: None,
        dead,
        rarity: 0,
        aux: 0,
        attack_flags: 0,
        gold: 0,
        owner: None,
        owner_gid: None,
    }
}

/// A full member row: mask 0x37 (id, name, level, status, position).
fn row(id: u32, name: &str, level: u8, status: u8) -> Vec<u8> {
    let mut p = vec![0x37];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&(name.len() as u16).to_le_bytes());
    p.extend_from_slice(name.as_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(level);
    p.push(status);
    p.extend_from_slice(&25256u16.to_le_bytes());
    for v in [100i16, 0, 450] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

fn party_info(leader: u32, options: u8, members: &[Vec<u8>]) -> Vec<u8> {
    let mut p = vec![3];
    p.extend_from_slice(&leader.to_le_bytes());
    p.push(options);
    p.push(members.len() as u8);
    for m in members {
        p.extend_from_slice(m);
    }
    p
}

fn board(rows: &[(u32, &str, u8)]) -> Vec<u8> {
    board_page(1, 1, rows)
}

/// Page `page` of `pages`.
fn board_page(page: u8, pages: u8, rows: &[(u32, &str, u8)]) -> Vec<u8> {
    let mut p = vec![1, page, pages, rows.len() as u8];
    for (id, leader, members) in rows {
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&(id + 1000).to_le_bytes());
        p.extend_from_slice(&(leader.len() as u16).to_le_bytes());
        p.extend_from_slice(leader.as_bytes());
        p.push(0);
        p.extend_from_slice(&[*members, 3, 0, 1, 90]);
        let title: Vec<u16> = "EVERYONE IS WELCOME".encode_utf16().collect();
        p.extend_from_slice(&(title.len() as u16).to_le_bytes());
        for u in title {
            p.extend_from_slice(&u.to_le_bytes());
        }
    }
    p
}

/// The hunt waits, with nothing ordered.
fn hold() -> Rescue {
    Rescue { hold: true, ..Default::default() }
}

/// The skills these tests use: a raise in two ranks, and an attack.
fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    for rank in [1u32, 3] {
        let raise = SkillRef { group: 70, level: rank, name: "Raise".into(), target_required: true, targets: 128, range: 150, ..Default::default() };
        r.local.skills.insert(9000 + rank, raise);
    }
    r.local.skills.insert(9100, SkillRef { group: 71, level: 9, name: "Strike".into(), target_required: true, targets: 4, ..Default::default() });
    r
}

#[test]
fn party_packets_decode() {
    let r = refs();
    let mut w = world();
    w.apply(0xB0D5, &[&[1u8][..], &ME.to_le_bytes()].concat(), &r);
    assert_eq!(w.social.self_id, Some(ME));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xAA), row(ME, "lanternOak", 60, 0xAA)]), &r);
    assert_eq!((w.social.leader, w.social.options, w.social.members.len()), (LEADER, 3, 2));
    assert_eq!(w.social.members[0].name, "quietbrook");
    assert_eq!(w.social.members[0].pos.map(|p| p.region), Some(25256));
    // A member update: status only (HP 0 = dead).
    let mut upd = vec![6];
    upd.extend_from_slice(&LEADER.to_le_bytes());
    upd.extend_from_slice(&[0x04, 0xA0]);
    w.apply(0x3E58, &upd, &r);
    assert_eq!(w.social.members[0].status & 15, 0);
    // Someone joins, then leaves; then we leave and the party is gone.
    let mut join = vec![2];
    join.extend_from_slice(&row(HEALER, "hollowfern", 55, 0xAA));
    w.apply(0x3E58, &join, &r);
    assert_eq!(w.social.members.len(), 3);
    let mut left = vec![3];
    left.extend_from_slice(&HEALER.to_le_bytes());
    w.apply(0x3E58, &left, &r);
    assert_eq!(w.social.members.len(), 2);
    let mut gone = vec![3];
    gone.extend_from_slice(&ME.to_le_bytes());
    w.apply(0x3E58, &gone, &r);
    assert!(w.social.members.is_empty() && w.social.leader == 0);
    // The board and a resurrection offer.
    w.apply(0xB588, &board(&[(42, "quietbrook", 3)]), &r);
    assert_eq!(w.matching.rows.len(), 1);
    assert_eq!((w.matching.rows[0].leader.as_str(), w.matching.rows[0].title.as_str()), ("quietbrook", "EVERYONE IS WELCOME"));
    let mut res = vec![4];
    res.extend_from_slice(&HEALER.to_le_bytes());
    w.apply(0x3393, &res, &r);
    assert_eq!(w.social.resurrection, Some((HEALER, false)));
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
}

/// The main is on the board's second page (a leader with a longer name of the same beginning on the
/// first), gives no answer, and registers again under another number.
#[test]
fn the_mains_listing_is_found_on_a_later_page_and_under_its_new_number() {
    let r = refs();
    let mut w = world();
    let set = PartySettings { join_main: true, main_name: "quietbrook".into(), ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    // Step each half second, answering each page request: the application and when it went.
    let mut t = t0;
    let mut pages = vec![];
    let mut apply = |p: &mut Party, w: &mut World, number: u32| {
        pages.clear();
        for _ in 0..240 {
            t += Duration::from_millis(500);
            match p.tick(w, &r, &set, t) {
                Some((0x7588, n)) => {
                    let rows: &[(u32, &str, u8)] = if n == [1] { &[(90, "quietbrooks", 2)] } else { &[(number, "quietbrook", 2)] };
                    w.apply(0xB588, &board_page(n[0], 2, rows), &r);
                    pages.push(n[0]);
                }
                Some(f) => return (f, pages.clone(), t),
                None => {}
            }
        }
        panic!("no application: {}", p.message);
    };
    let (f, asked, first) = apply(&mut p, &mut w, 51);
    assert_eq!((f, asked), (party::join(51), vec![1, 2]));
    w.apply(0xB5BF, &[1, 2], &r);
    let (f, asked, second) = apply(&mut p, &mut w, 77);
    assert_eq!(f, party::join(77));
    assert!(asked.ends_with(&[2]) && second.duration_since(first) >= Duration::from_secs(20), "{asked:?}");
}

#[test]
fn a_full_listing_is_not_applied_to() {
    let r = refs();
    let mut w = world();
    let set = PartySettings { join_main: true, main_name: "quietbrook".into(), ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    p.tick(&w, &r, &set, t0);
    w.apply(0xB588, &board(&[(42, "quietbrook", 8)]), &r);
    assert_eq!(p.tick(&w, &r, &set, t0 + Duration::from_secs(3)), None);
    assert!(p.message.contains("full") && p.message.contains("quietbrook"), "{}", p.message);
}

#[test]
fn the_leader_accepts_an_applicant_once() {
    let r = refs();
    let mut w = world();
    w.me.name = "quietbrook".into();
    let set = PartySettings { auto_accept: true, exp_share: true, ..Default::default() };
    let mut app = vec![];
    app.extend_from_slice(&7u32.to_le_bytes());
    app.extend_from_slice(&8u32.to_le_bytes());
    app.extend_from_slice(&[0; 12]);
    app.push(0);
    app.extend_from_slice(&row(HEALER, "hollowfern", 55, 0xAA));
    w.apply(0x75BF, &app, &r);
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::answer(7, 8, 1)));
    assert_eq!(p.tick(&w, &r, &set, t0 + Duration::from_secs(2)), None, "one answer per application");
    // An accept list that leaves the applicant out: no answer.
    let mut p = Party::default();
    let picky = PartySettings { accept_names: vec!["pebblemint".into()], ..set };
    assert_eq!(p.tick(&w, &r, &picky, t0), None);
}

#[test]
fn a_dead_member_accepts_a_resurrection_from_the_party() {
    let r = refs();
    let mut w = world();
    w.me.dead = true;
    w.ents.insert(HEALER, player("hollowfern", 120.0, false));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(HEALER, "hollowfern", 55, 0xAA), row(ME, "lanternOak", 60, 0xA0)]), &r);
    let mut res = vec![4];
    res.extend_from_slice(&HEALER.to_le_bytes());
    w.apply(0x3393, &res, &r);
    assert!(Party::helper_near(&w), "a living member in view: wait for the resurrection");
    let set = PartySettings { accept_res: true, ..Default::default() };
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &set, Instant::now()), Some(party::consent()));
    // Not while the bot takes the town revive for supplies (bot.rs supply_revive).
    let mut p = Party::default();
    p.decline_res = Some("the town revive restocks the potions".into());
    assert_eq!(p.tick(&w, &r, &set, Instant::now()), None);
    // Not from a stranger.
    let mut w2 = world();
    w2.me.dead = true;
    w2.ents.insert(HEALER, player("stranger", 120.0, false));
    w2.apply(0x3393, &res, &r);
    assert_eq!(Party::default().tick(&w2, &r, &set, Instant::now()), None);
}

#[test]
fn it_walks_to_a_body_out_of_reach_casts_and_walks_back() {
    let r = refs();
    let mut w = world();
    w.combat.learned = vec![9003];
    w.ents.insert(LEADER, player("quietbrook", 450.0, true));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xA0), row(ME, "lanternOak", 60, 0xAA)]), &r);
    let set = PartySettings { auto_res: true, res_radius: 600.0, ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    let raise = |p: &mut Party, w: &World, t: Instant| p.resurrect(w, &r, &set, &at(100.0), None, false, true, t);
    // 350 away, reach 145: the trip starts (no collision map here, so it holds instead of moving).
    assert_eq!(raise(&mut p, &w, t0), hold());
    assert!(p.notices.len() == 1 && p.notices[0].contains("quietbrook"), "{:?}", p.notices);
    // In range: cast.
    w.me.pos = at(330.0);
    assert!(matches!(raise(&mut p, &w, t0 + Duration::from_secs(2)).order, Some(Order::Raise { gid: LEADER, .. })));
    // After the cast, back toward the spot; arrived, the hunt is free again.
    assert_eq!(raise(&mut p, &w, t0 + Duration::from_secs(9)), hold());
    w.me.pos = at(105.0);
    assert_eq!(raise(&mut p, &w, t0 + Duration::from_secs(12)), Rescue::default());
}

/// Two raises learned and a better one not, beside an attack; the corpse lies beyond the lesser one's
/// range.
#[test]
fn the_best_learned_raise_is_cast_and_held_while_another_member_gets_the_next() {
    let mut r = refs();
    let raise = |group, mastery_level, range| SkillRef { group, level: 1, mastery_level, name: "Raise".into(), target_required: true, targets: 128, range, action_ms: 2000, ..Default::default() };
    r.local.skills.insert(5001, raise(90, 20, 60));
    r.local.skills.insert(5002, raise(91, 50, 180));
    r.local.skills.insert(5003, raise(92, 80, 220));
    let mut w = world();
    w.combat.learned = vec![5001, 5002, 9100];
    w.ents.insert(LEADER, player("quietbrook", 230.0, true));
    w.ents.insert(HEALER, player("hollowfern", 150.0, false));
    let party = |healer: u8| party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xA0), row(HEALER, "hollowfern", 55, healer), row(ME, "lanternOak", 60, 0xAA)]);
    w.apply(0x35D6, &party(0xAA), &r);
    let set = PartySettings { auto_res: true, res_radius: 600.0, ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    let at_ms = |p: &mut Party, w: &World, ms: u64| p.resurrect(w, &r, &set, &at(100.0), None, false, true, t0 + Duration::from_millis(ms));
    let better = |gid| Some(Order::Raise { gid, select: cmd::select(gid), skill: cmd::skill(5002, Some(gid)) });
    assert_eq!(at_ms(&mut p, &w, 0).order, better(LEADER));
    // The cast's 2 s and half a second more.
    assert_eq!(at_ms(&mut p, &w, 2400), hold());
    assert_eq!(at_ms(&mut p, &w, 2600), Rescue::default());
    // Another member dies meanwhile: cast on; the first not again before the window.
    w.ents.insert(HEALER, player("hollowfern", 150.0, true));
    w.apply(0x35D6, &party(0xA0), &r);
    assert_eq!(at_ms(&mut p, &w, 5000).order, better(HEALER));
    let window = party::RES_WINDOW.as_millis() as u64;
    assert_eq!(at_ms(&mut p, &w, window - 500).order, None);
    assert_eq!(at_ms(&mut p, &w, window + 500).order, better(LEADER));
}

#[test]
fn every_invitation_counts_also_over_a_dissolved_party() {
    let r = refs();
    let mut w = world();
    let mut invite = vec![2];
    invite.extend_from_slice(&LEADER.to_le_bytes());
    invite.push(0);
    w.apply(0x3393, &invite, &r);
    assert_eq!((w.social.invitation, w.social.invitation_seq), (Some((2, LEADER)), 1));
    w.apply(0x3E58, &[1], &r);
    w.apply(0x3393, &invite, &r);
    assert_eq!(w.social.invitation_seq, 2, "{:?}", w.last_errors);
}

#[test]
fn member_drops_follow_item_share() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(LEADER, 1, &[row(LEADER, "quietbrook", 70, 0xAA), row(ME, "lanternOak", 60, 0xAA)]), &r);
    assert!(party::owns_drop(&w, ME));
    assert!(!party::owns_drop(&w, LEADER), "exp share only: the leader's drops are the leader's");
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xAA), row(ME, "lanternOak", 60, 0xAA)]), &r);
    assert!(party::owns_drop(&w, LEADER));
    assert!(!party::owns_drop(&w, 555));
}

#[test]
fn the_deck_summary_shows_leader_size_and_the_fallen() {
    let r = refs();
    let mut w = world();
    let s = party::summary(&w, None);
    assert_eq!(s["inParty"], false);
    w.apply(0xB0D5, &[&[1u8][..], &ME.to_le_bytes()].concat(), &r);
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xA0), row(ME, "lanternOak", 60, 0xAA), row(HEALER, "hollowfern", 55, 0xAA)]), &r);
    let s = party::summary(&w, Some(&Party::default()));
    assert_eq!((s["inParty"].clone(), s["leader"].clone(), s["lead"].clone()), (true.into(), "quietbrook".into(), false.into()));
    assert_eq!((s["size"].as_u64(), s["cap"].as_u64(), s["down"].as_u64()), (Some(3), Some(8), Some(1)));
    assert_eq!(s["itemShare"], true);
}

#[test]
fn the_highest_tier_rebirth_wins_over_a_higher_rank_number() {
    // C_06 (rank 6, mastery 72) revives up to level 82; D_04 (rank 4, mastery 89) up to 99.
    let mut r = refs();
    let tier = |level, mastery_level, group| SkillRef { group, level, mastery_level, name: "Resurrection".into(), target_required: true, targets: 178, range: 150, ..Default::default() };
    r.local.skills.insert(1588, tier(6, 72, 301));
    r.local.skills.insert(19877, tier(4, 89, 800));
    let mut w = world();
    w.combat.learned = vec![1588, 19877];
    w.ents.insert(LEADER, player("quietbrook", 200.0, true));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 90, 0xA0), row(ME, "lanternOak", 90, 0xAA)]), &r);
    let set = PartySettings { auto_res: true, res_radius: 600.0, ..Default::default() };
    let got = Party::default().resurrect(&w, &r, &set, &at(100.0), None, false, true, Instant::now());
    assert_eq!(got.order, Some(Order::Raise { gid: LEADER, select: cmd::select(LEADER), skill: cmd::skill(19877, Some(LEADER)) }));
}

#[test]
fn a_resurrection_offer_is_answered_once() {
    let r = refs();
    let mut w = world();
    w.me.dead = true;
    w.ents.insert(HEALER, player("hollowfern", 120.0, false));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(HEALER, "hollowfern", 55, 0xAA), row(ME, "lanternOak", 60, 0xA0)]), &r);
    let mut res = vec![4];
    res.extend_from_slice(&HEALER.to_le_bytes());
    w.apply(0x3393, &res, &r);
    let set = PartySettings { accept_res: true, ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::consent()));
    // Dead again later with no new offer: no answer to the old one.
    assert_eq!(p.tick(&w, &r, &set, t0 + Duration::from_secs(20)), None);
    // A new offer is answered.
    w.apply(0x3393, &res, &r);
    assert_eq!(p.tick(&w, &r, &set, t0 + Duration::from_secs(21)), Some(party::consent()));
}

#[test]
fn three_applications_with_no_join_rest_ten_minutes() {
    let r = refs();
    let mut w = world();
    let set = PartySettings { join_main: true, main_name: "quietbrook".into(), ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    let s = |n: u64| t0 + Duration::from_secs(n);
    let listed = board(&[(42, "quietbrook", 3)]);
    // Three rounds of page, apply, no answer (nobody accepts).
    let mut t = 0;
    for _ in 0..3 {
        assert_eq!(p.tick(&w, &r, &set, s(t)), Some(party::page(1)));
        w.apply(0xB588, &listed, &r);
        assert_eq!(p.tick(&w, &r, &set, s(t + 3)), Some(party::join(42)));
        t += 25;
    }
    // Then a rest: one message, nothing sent for 10 minutes.
    assert_eq!(p.tick(&w, &r, &set, s(t)), None);
    assert!(p.message.contains("3 times with no join"), "{}", p.message);
    let note = p.message.clone();
    for k in [30, 300, 590] {
        assert_eq!(p.tick(&w, &r, &set, s(t + k)), None);
        assert_eq!(p.message, note);
    }
    assert_eq!(p.tick(&w, &r, &set, s(t + 601)), Some(party::page(1)), "tries again after the rest");
    // New settings start afresh: another main is looked for at once.
    let mut q = Party::default();
    let mut t = 0;
    for _ in 0..3 {
        q.tick(&w, &r, &set, s(t));
        w.apply(0xB588, &listed, &r);
        q.tick(&w, &r, &set, s(t + 3));
        t += 25;
    }
    assert_eq!(q.tick(&w, &r, &set, s(t)), None);
    let other = PartySettings { main_name: "hollowfern".into(), ..set.clone() };
    assert_eq!(q.tick(&w, &r, &other, s(t + 1)), Some(party::page(1)));
    // Joining resets the count: three more applications are allowed afterwards.
    let mut j = Party::default();
    for t in [0, 25] {
        j.tick(&w, &r, &set, s(t));
        w.apply(0xB588, &listed, &r);
        j.tick(&w, &r, &set, s(t + 3));
    }
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xAA), row(ME, "lanternOak", 60, 0xAA)]), &r);
    assert_eq!(j.tick(&w, &r, &set, s(40)), None);
    // The party dissolves.
    w.apply(0x3E58, &[1], &r);
    assert_eq!(j.tick(&w, &r, &set, s(60)), Some(party::page(1)));
    w.apply(0xB588, &listed, &r);
    assert_eq!(j.tick(&w, &r, &set, s(63)), Some(party::join(42)), "the count started again");
}

/// One caster per corpse: the living member in view with the lowest id goes first,
/// the next in line only CASTER_STEP later if the corpse is still down.
#[test]
fn only_the_first_in_line_casts_and_the_next_steps_in_later() {
    let r = refs();
    let mut w = world();
    w.combat.learned = vec![9003];
    w.ents.insert(LEADER, player("quietbrook", 200.0, true));
    // A living member with a lower id than ours (100_003), in view.
    const FIRST: u32 = 100_001;
    w.ents.insert(FIRST, player("hollowfern", 120.0, false));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xA0), row(FIRST, "hollowfern", 60, 0xAA), row(ME, "lanternOak", 60, 0xAA)]), &r);
    let set = PartySettings { auto_res: true, res_radius: 600.0, ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    let raise = |p: &mut Party, w: &World, t: Instant| p.resurrect(w, &r, &set, &at(100.0), None, false, true, t);
    assert_eq!(raise(&mut p, &w, t0), Rescue::default(), "hollowfern casts first");
    assert_eq!(raise(&mut p, &w, t0 + Duration::from_secs(11)), Rescue::default());
    assert!(matches!(raise(&mut p, &w, t0 + party::CASTER_STEP).order, Some(Order::Raise { gid: LEADER, .. })), "still down: our turn");
    // The first in line out of view: we are first.
    w.ents.remove(&FIRST);
    assert!(matches!(raise(&mut Party::default(), &w, t0).order, Some(Order::Raise { .. })));
}

#[test]
fn no_cast_at_low_hp_or_with_two_monsters_on_us() {
    let r = refs();
    let mut w = world();
    w.combat.learned = vec![9003];
    w.ents.insert(LEADER, player("quietbrook", 200.0, true));
    w.apply(0x35D6, &party_info(LEADER, 3, &[row(LEADER, "quietbrook", 70, 0xA0), row(ME, "lanternOak", 60, 0xAA)]), &r);
    let set = PartySettings { auto_res: true, res_radius: 600.0, ..Default::default() };
    let now = Instant::now();
    let raise = |p: &mut Party, w: &World| p.resurrect(w, &r, &set, &at(100.0), None, false, true, now);
    w.me.hp = 500;
    let mut p = Party::default();
    assert_eq!(raise(&mut p, &w), Rescue::default());
    assert!(p.raising.contains("HP 50%"), "{}", p.raising);
    w.me.hp = 1000;
    for g in [7001, 7002] {
        w.ents.insert(g, Entity { kind: Kind::Monster, ..player("mob", 110.0, false) });
        w.combat.attackers.insert(g, now);
    }
    assert_eq!(raise(&mut Party::default(), &w), Rescue::default());
    w.combat.attackers.remove(&7002);
    assert!(matches!(raise(&mut Party::default(), &w).order, Some(Order::Raise { .. })), "one attacker is fine");
}
