//! SPEC §1 acceptance tests: party membership (party_logic.rs) through `party::Party::tick`.

use std::time::{Duration, Instant};

use nix_native::{
    cmd::Frame,
    party::{self, Application, Party, PartySettings},
    party_logic,
    refs::{self, ItemRef, RefView},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const ME: u32 = 200_001;
const ASPEN: u32 = 200_002;
const BIRCH: u32 = 200_003;
const STRANGER: u32 = 200_004;
const SUIT: u32 = 7000;

fn at(x: f32) -> Pos {
    Pos { region: 25256, x, y: 0.0, z: 450.0 }
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "Cedar".into();
    w.me.level = 30;
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.me.pos = at(100.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w
}

fn refs() -> RefView {
    RefView::new(refs::empty())
}

fn player(name: &str) -> Entity {
    Entity { ref_id: 1907, kind: Kind::Player, pos: at(120.0), name: Some(name.into()), hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None }
}

fn row(id: u32, name: &str) -> Vec<u8> {
    let mut p = vec![0x37];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&(name.len() as u16).to_le_bytes());
    p.extend_from_slice(name.as_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(30);
    p.push(0xAA);
    p.extend_from_slice(&25256u16.to_le_bytes());
    for v in [100i16, 0, 450] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

/// 0x35D6 with the leader (flags 3) or without it (flags 2: the members only).
fn party_info(leader: Option<u32>, options: u8, members: &[(u32, &str)]) -> Vec<u8> {
    let mut p = vec![if leader.is_some() { 3 } else { 2 }];
    if let Some(l) = leader {
        p.extend_from_slice(&l.to_le_bytes());
        p.push(options);
    }
    p.push(members.len() as u8);
    for (id, n) in members {
        p.extend_from_slice(&row(*id, n));
    }
    p
}

/// A listing: (id, leader, members, options, min, max).
type Row<'a> = (u32, &'a str, u8, u8, u8, u8);

fn board(page: u8, pages: u8, rows: &[Row]) -> Vec<u8> {
    let mut p = vec![1, page, pages, rows.len() as u8];
    for (id, leader, members, kind, min, max) in rows {
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&(id + 1000).to_le_bytes());
        p.extend_from_slice(&(leader.len() as u16).to_le_bytes());
        p.extend_from_slice(leader.as_bytes());
        p.push(0);
        p.extend_from_slice(&[*members, *kind, 0, *min, *max]);
        let title: Vec<u16> = "come along".encode_utf16().collect();
        p.extend_from_slice(&(title.len() as u16).to_le_bytes());
        for u in title {
            p.extend_from_slice(&u.to_le_bytes());
        }
    }
    p
}

fn aspen_row(id: u32) -> Row<'static> {
    (id, "Aspen", 2, 3, 1, 90)
}

fn application(a: u32, b: u32, name: &str) -> Vec<u8> {
    let mut p = vec![];
    p.extend_from_slice(&a.to_le_bytes());
    p.extend_from_slice(&b.to_le_bytes());
    p.extend_from_slice(&[0; 12]);
    p.push(0);
    p.extend_from_slice(&row(STRANGER, name));
    p
}

fn invite(from: u32) -> Vec<u8> {
    let mut p = vec![2];
    p.extend_from_slice(&from.to_le_bytes());
    p.push(0);
    p
}

fn joiner() -> PartySettings {
    PartySettings { join_main: true, main_name: "Aspen".into(), ..Default::default() }
}

fn leader_set() -> PartySettings {
    PartySettings { auto_recruit: true, title: "come along".into(), purpose: 0, min: 1, max: 90, exp_share: true, item_share: true, ..Default::default() }
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

fn op(f: &Option<Frame>) -> Option<u16> {
    f.as_ref().map(|f| f.0)
}

#[test]
fn seats_follow_the_experience_share() {
    for o in [1, 3, 7] {
        assert_eq!(party_logic::seats(o), 8, "options {o}");
    }
    for o in [0, 2, 6] {
        assert_eq!(party_logic::seats(o), 4, "options {o}");
    }
}

#[test]
fn main_to_join_needs_joining_and_a_name() {
    assert_eq!(party_logic::main_to_join(&joiner()), Some("Aspen"));
    assert_eq!(party_logic::main_to_join(&PartySettings { join_main: false, ..joiner() }), None);
    assert_eq!(party_logic::main_to_join(&PartySettings { main_name: String::new(), ..joiner() }), None);
}

#[test]
fn may_answer_is_a_click_apart() {
    let t0 = Instant::now();
    assert!(party_logic::may_answer(None, t0));
    assert!(!party_logic::may_answer(Some(t0), ms(t0, 900)));
    assert!(party_logic::may_answer(Some(t0), ms(t0, 2000)));
}

/// 1. No switch on: no command, empty line, whatever the world holds.
#[test]
fn no_switch_on_does_nothing() {
    let r = refs();
    let mut w = world();
    w.ents.insert(ASPEN, player("Aspen"));
    w.apply(0x35D6, &party_info(Some(BIRCH), 0, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    w.apply(0xB588, &board(1, 1, &[aspen_row(5)]), &r);
    w.apply(0x75BF, &application(1, 2, "Elm"), &r);
    w.apply(0x3393, &invite(ASPEN), &r);
    let set = PartySettings { main_name: "Aspen".into(), title: "x".into(), ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    for s in 0..60 {
        assert_eq!(p.tick(&w, &r, &set, t0 + Duration::from_secs(s)), None);
        assert_eq!(p.message, "");
    }
}

/// 3. The main on page 2 of 2.
#[test]
fn the_main_is_found_on_page_two() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)), "page 1 at once");
    w.apply(0xB588, &board(1, 2, &[(9, "Aspenwood", 2, 3, 1, 90)]), &r);
    for n in (100..=2400).step_by(100) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None, "nothing before 2.5 s ({n} ms)");
    }
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::page(2)));
    w.apply(0xB588, &board(2, 2, &[aspen_row(61)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 4900)), None);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 5000)), Some(party::join(61)));
}

/// 4. Neither page has the main: a 20 s rest, then page 1.
#[test]
fn no_listing_rests_twenty_seconds() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    w.apply(0xB588, &board(1, 2, &[(9, "Birch", 2, 3, 1, 90)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::page(2)));
    w.apply(0xB588, &board(2, 2, &[(10, "Elm", 2, 3, 1, 90)]), &r);
    let mut next = None;
    for n in (3000..=40_000).step_by(500) {
        if let Some(f) = p.tick(&w, &r, &set, ms(t0, n)) {
            next = Some((f, n));
            break;
        }
        if n == 6000 {
            assert!(p.message.contains("recruiting"), "{}", p.message);
        }
    }
    let (f, n) = next.expect("page 1 again");
    assert_eq!(f, party::page(1));
    assert!(n >= 2500 + 20_000, "rested 20 s after page 2: {n}");
    assert!(n <= 2500 + 23_000, "{n}");
}

/// 5. The main relists under a new number: the second application follows a page request.
#[test]
fn a_relisted_main_gets_the_new_number() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    w.apply(0xB588, &board(1, 1, &[aspen_row(61)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::join(61)));
    let mut frames = vec![];
    for n in (3000..=40_000).step_by(500) {
        if let Some(f) = p.tick(&w, &r, &set, ms(t0, n)) {
            if f.0 == 0x7588 {
                // The main relisted meanwhile.
                w.apply(0xB588, &board(1, 1, &[aspen_row(88)]), &r);
            }
            frames.push((f.clone(), n));
            if f.0 == 0x75BF {
                break;
            }
        }
    }
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert_eq!(frames[0].0, party::page(1));
    assert_eq!(frames[1].0, party::join(88));
    assert!(frames[1].1 >= 2500 + 20_000, "{frames:?}");
}

/// 6. A listing for levels 30-40 and this character at 25: no application, no further page.
#[test]
fn a_level_range_that_leaves_us_out_stops_the_board() {
    let r = refs();
    let mut w = world();
    w.me.level = 25;
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    w.apply(0xB588, &board(1, 1, &[(61, "Aspen", 2, 3, 30, 40)]), &r);
    for n in (2500..=90_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None, "{n}: {}", p.message);
    }
    assert!(p.message.contains("30-40"), "{}", p.message);
    // Level 30: a page for the present number, then the application.
    w.me.level = 30;
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 90_500)), Some(party::page(1)));
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 93_000)), Some(party::join(61)));
}

/// The full listing in tests/party.rs, with the size its options give: 4 of 4 without exp share.
#[test]
fn a_listing_without_exp_share_is_full_at_four() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    p.tick(&w, &r, &set, t0);
    w.apply(0xB588, &board(1, 1, &[(61, "Aspen", 4, 2, 1, 90)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), None);
    assert!(p.message.contains("full"), "{}", p.message);
    let mut p = Party::default();
    let mut w = world();
    p.tick(&w, &r, &set, t0);
    w.apply(0xB588, &board(1, 1, &[(61, "Aspen", 4, 3, 1, 90)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::join(61)), "8 seats with exp share");
}

/// Ticks every half second from `from` to `to` ms; the leave frames and when.
fn leaves(p: &mut Party, w: &World, r: &RefView, set: &PartySettings, t0: Instant, from: u64, to: u64) -> Vec<u64> {
    (from..=to).step_by(500).filter(|n| p.tick(w, r, set, ms(t0, *n)) == Some(party::leave())).collect()
}

/// 7. Led by Birch with Aspen a member: left after a while, not again at once.
#[test]
fn another_leader_is_left_after_a_while() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert!(leaves(&mut p, &w, &r, &set, t0, 0, 7000).is_empty());
    let got = leaves(&mut p, &w, &r, &set, t0, 7500, 15_000);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(leaves(&mut p, &w, &r, &set, t0, got[0] + 500, got[0] + 8000).is_empty());
}

/// 8. Birch leads for 7 s, then Aspen: no leave.
#[test]
fn a_leader_handed_to_the_main_is_kept() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert!(leaves(&mut p, &w, &r, &set, t0, 0, 7000).is_empty());
    let mut lead = vec![9];
    lead.extend_from_slice(&ASPEN.to_le_bytes());
    w.apply(0x3E58, &lead, &r);
    assert!(leaves(&mut p, &w, &r, &set, t0, 7500, 60_000).is_empty());
    assert!(p.message.contains("Aspen's party"), "{}", p.message);
}

/// 9. Members known with Aspen among them, the leader not yet: never a leave.
#[test]
fn no_leader_yet_with_the_main_there_stays() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(None, 3, &[(BIRCH, "Birch"), (ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    assert_eq!(w.social.leader, 0);
    let set = joiner();
    let mut p = Party::default();
    assert!(leaves(&mut p, &w, &r, &set, Instant::now(), 0, 60_000).is_empty());
    // Without the main it is left.
    let mut w = world();
    w.apply(0x35D6, &party_info(None, 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let mut p = Party::default();
    assert!(!leaves(&mut p, &w, &r, &set, Instant::now(), 0, 20_000).is_empty());
}

/// A group of one leaves through `Membership::leave` with the same wait (party.rs solo).
#[test]
fn leaving_waits_also_for_a_group_of_one() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let set = PartySettings { solo: true, ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    let got = leaves(&mut p, &w, &r, &set, t0, 0, 30_000);
    assert!(got.len() >= 2 && got[0] >= 8000 && got[0] <= 15_000 && got[1] - got[0] >= 9500, "{got:?}");
}

/// 10. Invitations.
#[test]
fn the_mains_invitation_is_accepted_once_each() {
    let r = refs();
    let mut w = world();
    w.ents.insert(ASPEN, player("Aspen"));
    w.ents.insert(STRANGER, player("Elm"));
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    // A stranger's: none (the board instead).
    w.apply(0x3393, &invite(STRANGER), &r);
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    // Aspen's, in view: one consent, in preference to the board.
    w.apply(0x3393, &invite(ASPEN), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 500)), Some(party::consent()));
    assert_ne!(p.tick(&w, &r, &set, ms(t0, 2600)), Some(party::consent()));
    // A second invitation by Aspen: one more.
    w.apply(0x3393, &invite(ASPEN), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 3000)), Some(party::consent()));
    // No party within 15 s: a page is asked for.
    let page = (3500..=18_000).step_by(500).find_map(|n| p.tick(&w, &r, &set, ms(t0, n)).filter(|f| f.0 == 0x7588));
    assert!(page.is_some(), "{}", p.message);
    assert!((3500..=18_000).step_by(500).all(|n| p.tick(&w, &r, &set, ms(t0, n + 20_000)) != Some(party::consent())), "the old invitation is not answered again");
}

#[test]
fn no_consent_while_dead_with_a_resurrection_open() {
    let r = refs();
    let mut w = world();
    w.ents.insert(ASPEN, player("Aspen"));
    w.me.dead = true;
    let mut res = vec![4];
    res.extend_from_slice(&ASPEN.to_le_bytes());
    w.apply(0x3393, &res, &r);
    w.apply(0x3393, &invite(ASPEN), &r);
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    for n in (0..10_000).step_by(500) {
        assert_ne!(p.tick(&w, &r, &set, ms(t0, n)), Some(party::consent()), "{n}");
    }
    // Dead with no question open: the invitation is answered.
    let mut w2 = world();
    w2.ents.insert(ASPEN, player("Aspen"));
    w2.me.dead = true;
    w2.apply(0x3393, &invite(ASPEN), &r);
    assert_eq!(Party::default().tick(&w2, &r, &set, t0), Some(party::consent()));
}

/// 11. Joining Aspen with listing and accepting on: never a listing, no answer.
#[test]
fn a_joiner_never_leads() {
    let r = refs();
    let mut w = world();
    w.apply(0x75BF, &application(1, 2, "Elm"), &r);
    let set = PartySettings { auto_recruit: true, auto_accept: true, ..PartySettings { join_main: true, main_name: "Aspen".into(), ..leader_set() } };
    let mut p = Party::default();
    let t0 = Instant::now();
    for n in (0..120_000).step_by(500) {
        let f = p.tick(&w, &r, &set, ms(t0, n));
        assert!(!matches!(op(&f), Some(0x76FF | 0x30FA)), "{n}: {f:?}");
        if op(&f) == Some(0x7588) {
            w.apply(0xB588, &board(1, 1, &[]), &r);
        }
    }
}

/// 12. Named as main itself (in another case), listing on: it lists.
#[test]
fn the_main_itself_lists() {
    let r = refs();
    let w = world();
    let set = PartySettings { join_main: true, main_name: "cedar".into(), ..leader_set() };
    assert_eq!(op(&Party::default().tick(&w, &r, &set, Instant::now())), Some(0x76FF));
    // Named as main with neither switch: nothing, and the line says so.
    let idle = PartySettings { join_main: true, main_name: "Cedar".into(), ..Default::default() };
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &idle, Instant::now()), None);
    assert!(!p.message.is_empty());
}

/// 13. Listing from level 5, 30 s apart, never again once confirmed.
/// A leveling group's levels move on: its listing is changed in place (0x73DC with the listing's
/// id), once, and not again while the range stays.
#[test]
fn a_listing_follows_the_groups_levels() {
    let r = refs();
    let mut w = world();
    w.me.level = 24;
    let set = PartySettings { purpose: 1, min: 20, max: 26, ..leader_set() };
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::register(3, 1, 20, 26, "come along")));
    let mut ack = vec![1];
    ack.extend_from_slice(&77u32.to_le_bytes());
    w.apply(0xB6FF, &ack, &r);
    for n in (500..40_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None, "the same range: nothing to send ({n})");
    }
    // The members level up: the group's range is now 25-31.
    let moved = PartySettings { min: 25, max: 31, ..set.clone() };
    let f = p.tick(&w, &r, &moved, ms(t0, 40_000));
    assert_eq!(f, Some(party::modify(77, 3, 1, 25, 31, "come along")));
    let f = f.unwrap();
    assert_eq!((f.0, &f.1[..4], f.1[10], f.1[11]), (0x73DC, &77u32.to_le_bytes()[..], 25, 31), "the listing's id, then the new levels");
    assert!(p.message.contains("updating the listing to levels 25-31"), "{}", p.message);
    for n in (40_500..120_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &moved, ms(t0, n)), None, "sent once ({n})");
    }
}

#[test]
fn listing_waits_for_level_five_and_its_answer() {
    let r = refs();
    let mut w = world();
    w.me.level = 4;
    let set = PartySettings { purpose: 1, min: 20, max: 40, ..leader_set() };
    let mut p = Party::default();
    let t0 = Instant::now();
    for n in (0..10_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None);
    }
    assert!(p.message.contains("level 4"), "{}", p.message);
    w.me.level = 5;
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 10_000)), Some(party::register(3, 1, 20, 40, "come along")));
    for n in (10_500..40_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None, "{n}");
    }
    assert_eq!(op(&p.tick(&w, &r, &set, ms(t0, 40_000))), Some(0x76FF), "unanswered: again after 30 s");
    let mut ack = vec![1];
    ack.extend_from_slice(&77u32.to_le_bytes());
    w.apply(0xB6FF, &ack, &r);
    for n in (40_500..200_000).step_by(1000) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None, "{n}");
    }
    // Invalid titles and levels are not sent.
    for bad in [
        PartySettings { title: String::new(), ..leader_set() },
        PartySettings { title: "x".repeat(51), ..leader_set() },
        PartySettings { min: 50, max: 40, ..leader_set() },
        PartySettings { min: 0, ..leader_set() },
        PartySettings { max: 91, ..leader_set() },
    ] {
        let w = world();
        let mut p = Party::default();
        assert_eq!(p.tick(&w, &r, &bad, t0), None);
        assert!(p.message.contains("not listing"), "{}", p.message);
    }
    let w = world();
    assert_eq!(op(&Party::default().tick(&w, &r, &PartySettings { title: "x".repeat(50), ..leader_set() }, t0)), Some(0x76FF));
}

fn suited(job: u32) -> (World, RefView) {
    let mut r = refs();
    r.local.items.insert(SUIT, ItemRef { type_flags: 0x3AC | (job << 11), name: "suit".into(), codename: "ITEM_SUIT".into(), params: [0; 4], fields: Default::default() });
    let mut w = world();
    w.bag.insert(8, Slot { ref_id: SUIT, qty: 1, ..Default::default() });
    (w, r)
}

/// 14. Purposes against the job suit.
#[test]
fn the_purpose_must_fit_the_job() {
    let t0 = Instant::now();
    let r = refs();
    let w = world();
    assert_eq!(Party::default().tick(&w, &r, &PartySettings { purpose: 2, ..leader_set() }, t0), None, "no suit, purpose 2");
    let (w, r) = suited(2);
    assert_eq!(op(&Party::default().tick(&w, &r, &PartySettings { purpose: 3, ..leader_set() }, t0)), Some(0x76FF), "job 2, purpose 3");
    let (w, r) = suited(1);
    assert_eq!(Party::default().tick(&w, &r, &PartySettings { purpose: 0, ..leader_set() }, t0), None, "job 1, purpose 0");
    assert_eq!(op(&Party::default().tick(&w, &r, &PartySettings { purpose: 2, ..leader_set() }, t0)), Some(0x76FF), "job 1, purpose 2");
    let (w, r) = suited(3);
    assert_eq!(op(&Party::default().tick(&w, &r, &PartySettings { purpose: 2, ..leader_set() }, t0)), Some(0x76FF), "job 3, purpose 2");
    let w = world();
    let r = refs();
    assert_eq!(op(&Party::default().tick(&w, &r, &PartySettings { purpose: 1, ..leader_set() }, t0)), Some(0x76FF), "no job, purpose 1");
}

fn leading(options: u8, others: &[(u32, &str)]) -> World {
    let r = refs();
    let mut w = world();
    w.apply(0xB0D5, &[&[1u8][..], &ME.to_le_bytes()].concat(), &r);
    let mut members = vec![(ME, "Cedar")];
    members.extend_from_slice(others);
    w.apply(0x35D6, &party_info(Some(ME), options, &members), &r);
    w
}

/// 15. Room under the party's options.
#[test]
fn applicants_need_room() {
    let r = refs();
    let set = PartySettings { auto_accept: true, ..Default::default() };
    let t0 = Instant::now();
    let others = [(BIRCH, "Birch"), (ASPEN, "Aspen"), (300, "Fir")];
    let mut w = leading(0, &others);
    w.apply(0x75BF, &application(7, 8, "Elm"), &r);
    let mut p = Party::default();
    for n in (0..5000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None);
    }
    let mut w = leading(1, &others);
    w.apply(0x75BF, &application(7, 8, "Elm"), &r);
    assert_eq!(Party::default().tick(&w, &r, &set, t0), Some(party::answer(7, 8, 1)));
}

/// 16. An expired application: "no reply" once; a later listing is not held up by it.
#[test]
fn an_expired_application_gets_no_reply_and_does_not_stop_a_listing() {
    let r = refs();
    let mut w = world();
    let mut ack = vec![1];
    ack.extend_from_slice(&5u32.to_le_bytes());
    w.apply(0xB6FF, &ack, &r);
    let t0 = Instant::now();
    w.matching.request = Some(Application { a: 7, b: 8, name: "Elm".into(), expires: t0 });
    let set = PartySettings { auto_accept: true, ..leader_set() };
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 1000)), Some(party::answer(7, 8, 2)));
    for n in (1500..20_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None);
    }
    let mut del = vec![1];
    del.extend_from_slice(&5u32.to_le_bytes());
    w.apply(0xB535, &del, &r);
    assert!(w.matching.request.is_some());
    assert_eq!(op(&p.tick(&w, &r, &set, ms(t0, 20_000))), Some(0x76FF));
    // A fresh application waiting holds the listing back; accepting goes first.
    let mut w = world();
    w.apply(0x75BF, &application(9, 9, "Elm"), &r);
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &set, Instant::now()), Some(party::answer(9, 9, 1)));
    assert_eq!(op(&p.tick(&w, &r, &set, Instant::now() + Duration::from_millis(500))), Some(0x76FF), "the first listing attempt: at once");
}

/// 17. The third application's 20 s are waited out before the rest's line.
#[test]
fn the_rest_begins_after_the_third_wait() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    let mut joins = vec![];
    let mut n = 0;
    while joins.len() < 3 {
        match p.tick(&w, &r, &set, ms(t0, n)) {
            Some(f) if f.0 == 0x7588 => {
                w.apply(0xB588, &board(1, 1, &[aspen_row(61)]), &r);
            }
            Some(f) if f.0 == 0x75BF => joins.push(n),
            _ => {}
        }
        n += 500;
        assert!(n < 200_000);
    }
    let third = joins[2];
    for k in (500..20_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, third + k)), None);
        assert!(p.message.contains("waiting for the answer"), "{k}: {}", p.message);
    }
    assert_eq!(p.tick(&w, &r, &set, ms(t0, third + 20_000)), None);
    assert!(p.message.contains("3 times"), "{}", p.message);
}

/// 18. The accept list ignores case and names the one left out.
#[test]
fn the_accept_list_ignores_case() {
    let r = refs();
    let set = PartySettings { auto_accept: true, accept_names: vec!["bee".into()], ..Default::default() };
    let mut w = world();
    w.apply(0x75BF, &application(7, 8, "BEE"), &r);
    assert_eq!(Party::default().tick(&w, &r, &set, Instant::now()), Some(party::answer(7, 8, 1)));
    let mut w = world();
    w.apply(0x75BF, &application(7, 8, "cee"), &r);
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &set, Instant::now()), None);
    assert!(p.message.contains("cee"), "{}", p.message);
}

/// 19. A member who does not lead answers no application.
#[test]
fn a_member_answers_no_application() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    w.apply(0x75BF, &application(7, 8, "Elm"), &r);
    let set = PartySettings { auto_accept: true, ..Default::default() };
    let mut p = Party::default();
    let t0 = Instant::now();
    for n in (0..30_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None);
    }
}

/// Listing on and someone else leads: left; accepting alone stays.
#[test]
fn a_lister_leaves_another_leaders_party() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let t0 = Instant::now();
    assert!(!leaves(&mut Party::default(), &w, &r, &leader_set(), t0, 0, 20_000).is_empty());
    let accept = PartySettings { auto_accept: true, ..Default::default() };
    assert!(leaves(&mut Party::default(), &w, &r, &accept, t0, 0, 60_000).is_empty());
    let _ = &mut w;
}

/// A carry party led without exp share is left to be formed again.
#[test]
fn a_led_party_without_needed_exp_share_is_left() {
    let r = refs();
    let w = leading(0, &[(BIRCH, "Birch")]);
    let set = PartySettings { need_exp_share: true, auto_accept: true, ..Default::default() };
    let t0 = Instant::now();
    let mut p = Party::default();
    assert!(!leaves(&mut p, &w, &r, &set, t0, 0, 20_000).is_empty());
    assert!(p.message.contains("exp share"), "{}", p.message);
    let w = leading(1, &[(BIRCH, "Birch")]);
    assert!(leaves(&mut Party::default(), &w, &r, &set, t0, 0, 60_000).is_empty());
}

// ───────────────────────────── findings ─────────────────────────────

/// Ticks every half second from `from` to `to` ms, answering pages with `pages` (page n gets
/// `rows(n)`); every frame, and the distinct state lines in order.
fn run_board(p: &mut Party, w: &mut World, set: &PartySettings, t0: Instant, from: u64, to: u64, pages: u8, rows: &dyn Fn(u8) -> Vec<Row<'static>>) -> (Vec<(Frame, u64)>, Vec<String>) {
    let r = refs();
    let (mut frames, mut lines) = (vec![], vec![]);
    for n in (from..=to).step_by(500) {
        if let Some(f) = p.tick(w, &r, set, ms(t0, n)) {
            if f.0 == 0x7588 {
                let page = f.1[0];
                w.apply(0xB588, &board(page, pages, &rows(page)), &r);
            }
            frames.push((f, n));
        }
        if lines.last() != Some(&p.message) {
            lines.push(p.message.clone());
        }
    }
    (frames, lines)
}

/// M2: ten minutes without the main on the board: the line changes only when something is known.
#[test]
fn the_line_stays_while_the_board_is_read_again() {
    for pages in [1u8, 3] {
        let mut w = world();
        let mut p = Party::default();
        let (frames, lines) = run_board(&mut p, &mut w, &joiner(), Instant::now(), 0, 600_000, pages, &|_| vec![(9, "Birch", 2, 3, 1, 90)]);
        assert!(frames.len() > 20, "the board is read again and again: {}", frames.len());
        assert_eq!(lines.len(), 2, "{pages} pages: {lines:?}");
        assert!(lines[1].contains("recruiting"), "{lines:?}");
    }
}

/// M2: a listing never confirmed is retried with the same line.
#[test]
fn the_line_stays_while_a_listing_is_retried() {
    let r = refs();
    let w = world();
    let mut p = Party::default();
    let t0 = Instant::now();
    let (mut sent, mut lines) = (0, Vec::<String>::new());
    for n in (0..=600_000).step_by(500) {
        if op(&p.tick(&w, &r, &leader_set(), ms(t0, n))) == Some(0x76FF) {
            sent += 1;
        }
        if lines.last() != Some(&p.message) {
            lines.push(p.message.clone());
        }
    }
    assert!(sent >= 19, "{sent}");
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// M2: applying again after 20 s with no answer does not change the line twice per round.
#[test]
fn the_line_changes_once_per_application() {
    let mut w = world();
    let mut p = Party::default();
    let (frames, lines) = run_board(&mut p, &mut w, &joiner(), Instant::now(), 0, 60_000, 1, &|_| vec![aspen_row(61)]);
    assert_eq!(frames.iter().filter(|(f, _)| f.0 == 0x75BF).count(), 3);
    assert_eq!(lines.len(), 2, "looking, then applied: {lines:?}");
}

/// S1: a page after the first that is never answered counts as read: the rest, then page 1.
#[test]
fn an_unanswered_page_counts_as_read() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    w.apply(0xB588, &board(1, 2, &[(9, "Birch", 2, 3, 1, 90)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::page(2)));
    // No answer to page 2.
    let next = (3000..=40_000).step_by(500).find_map(|n| p.tick(&w, &r, &set, ms(t0, n)).map(|f| (f, n)));
    let (f, n) = next.expect("page 1 after the rest");
    assert_eq!(f, party::page(1));
    assert!(n >= 5000 + 20_000, "{n}");
}

/// A re-read starts at page 1; a listing that moved is found by that scan.
#[test]
fn a_reread_starts_at_page_one_and_finds_a_moved_listing() {
    let mut w = world();
    let mut p = Party::default();
    let t0 = Instant::now();
    // Round 1: Aspen on page 2 of 3.
    let (frames, _) = run_board(&mut p, &mut w, &joiner(), t0, 0, 6000, 3, &|n| if n == 2 { vec![aspen_row(61)] } else { vec![] });
    let got: Vec<Frame> = frames.into_iter().map(|(f, _)| f).collect();
    assert_eq!(got, vec![party::page(1), party::page(2), party::join(61)]);
    // Round 2: Aspen moved to page 1 under a new number: page 1 first, and the application at once.
    let (frames, _) = run_board(&mut p, &mut w, &joiner(), t0, 6500, 30_000, 3, &|n| if n == 1 { vec![aspen_row(62)] } else { vec![] });
    let got: Vec<Frame> = frames.into_iter().map(|(f, _)| f).collect();
    assert_eq!(got, vec![party::page(1), party::join(62)]);
    // Round 3: moved to page 3: the scan goes on to it.
    let (frames, _) = run_board(&mut p, &mut w, &joiner(), t0, 30_500, 60_000, 3, &|n| if n == 3 { vec![aspen_row(63)] } else { vec![] });
    let got: Vec<Frame> = frames.into_iter().map(|(f, _)| f).collect();
    assert_eq!(got, vec![party::page(1), party::page(2), party::page(3), party::join(63)]);
}

/// The board is read afresh at once after leaving, clearing a rest that was running.
#[test]
fn the_board_is_fresh_after_leaving() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    w.apply(0xB588, &board(1, 1, &[]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), None, "the 20 s rest begins");
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let left = (3000..=15_000).step_by(500).find(|n| p.tick(&w, &r, &set, ms(t0, *n)) == Some(party::leave())).expect("left");
    w.apply(0x3E58, &[1], &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, left + 500)), Some(party::page(1)), "within the old rest");
    assert!(left + 500 < 22_500);
}

/// After the main's party, the board at once, clearing the 20 s after an application.
#[test]
fn the_board_is_fresh_after_the_mains_party() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    p.tick(&w, &r, &set, t0);
    w.apply(0xB588, &board(1, 1, &[aspen_row(61)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::join(61)));
    w.apply(0x35D6, &party_info(Some(ASPEN), 3, &[(ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 3000)), None);
    w.apply(0x3E58, &[1], &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 3500)), Some(party::page(1)));
    // New settings likewise clear the 20 s.
    let mut w = world();
    let mut p = Party::default();
    p.tick(&w, &r, &set, t0);
    w.apply(0xB588, &board(1, 1, &[aspen_row(61)]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::join(61)));
    let other = PartySettings { main_name: "Birch".into(), ..joiner() };
    assert_eq!(p.tick(&w, &r, &other, ms(t0, 3000)), Some(party::page(1)));
}

/// An accepted invitation's wait ends in the party: its dissolving brings the board at once.
#[test]
fn the_invitation_wait_ends_in_the_party() {
    let r = refs();
    let mut w = world();
    w.ents.insert(ASPEN, player("Aspen"));
    w.apply(0x3393, &invite(ASPEN), &r);
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::consent()));
    w.apply(0x35D6, &party_info(Some(ASPEN), 3, &[(ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 1000)), None);
    w.apply(0x3E58, &[1], &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2000)), Some(party::page(1)));
}

/// A resurrection offered earlier does not block an invitation while alive.
#[test]
fn a_past_offer_does_not_block_an_invitation_while_alive() {
    let r = refs();
    let mut w = world();
    w.ents.insert(ASPEN, player("Aspen"));
    let mut res = vec![4];
    res.extend_from_slice(&ASPEN.to_le_bytes());
    w.apply(0x3393, &res, &r);
    w.apply(0x3393, &invite(ASPEN), &r);
    assert_eq!(Party::default().tick(&w, &r, &joiner(), Instant::now()), Some(party::consent()));
}

/// Answers 1.5 s apart: invitations, a "no reply" and a yes.
#[test]
fn answers_are_a_click_apart() {
    let r = refs();
    let t0 = Instant::now();
    // Two invitations a second apart.
    let mut w = world();
    w.ents.insert(ASPEN, player("Aspen"));
    w.apply(0x3393, &invite(ASPEN), &r);
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &joiner(), t0), Some(party::consent()));
    w.apply(0x3393, &invite(ASPEN), &r);
    assert_eq!(p.tick(&w, &r, &joiner(), ms(t0, 1000)), None);
    assert_eq!(p.tick(&w, &r, &joiner(), ms(t0, 1400)), None);
    assert_eq!(p.tick(&w, &r, &joiner(), ms(t0, 1500)), Some(party::consent()));
    // A "no reply", then a yes.
    let set = PartySettings { auto_accept: true, ..Default::default() };
    let mut w = world();
    w.matching.request = Some(Application { a: 1, b: 1, name: "Elm".into(), expires: t0 });
    let mut p = Party::default();
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 100)), Some(party::answer(1, 1, 2)));
    w.matching.request = Some(Application { a: 2, b: 2, name: "Elm".into(), expires: t0 + Duration::from_secs(60) });
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 1500)), None);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 1600)), Some(party::answer(2, 2, 1)));
    // A yes, then a "no reply".
    w.matching.request = Some(Application { a: 3, b: 3, name: "Elm".into(), expires: t0 });
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 3000)), None);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 3100)), Some(party::answer(3, 3, 2)));
}

/// An application answered "joined" is a join: the count starts again, and the line says so.
#[test]
fn an_accepted_application_is_a_join() {
    for accepted in [true, false] {
        let r = refs();
        let mut w = world();
        let set = joiner();
        let mut p = Party::default();
        let t0 = Instant::now();
        let mut joins = 0;
        let mut n = 0;
        while joins < 3 {
            match op(&p.tick(&w, &r, &set, ms(t0, n))) {
                Some(0x7588) => {
                    w.apply(0xB588, &board(1, 1, &[aspen_row(61)]), &r);
                }
                Some(0x75BF) => joins += 1,
                _ => {}
            }
            n += 500;
        }
        if accepted {
            w.apply(0xB5BF, &[1, 1], &r);
        } else {
            w.apply(0xB5BF, &[1, 2], &r);
        }
        p.tick(&w, &r, &set, ms(t0, n));
        if accepted {
            assert!(p.message.contains("accepted"), "{}", p.message);
        }
        // 20 s later: a fourth round, or the rest.
        let f = (0..=25_000).step_by(500).find_map(|k| p.tick(&w, &r, &set, ms(t0, n + 500 + k)));
        if accepted {
            assert_eq!(f, Some(party::page(1)), "{}", p.message);
        } else {
            assert_eq!(f, None);
            assert!(p.message.contains("3 times"), "{}", p.message);
        }
    }
}

/// Level 0 (not known yet) passes a listing's range.
#[test]
fn an_unknown_level_is_let_through() {
    let r = refs();
    let mut w = world();
    w.me.level = 0;
    let mut p = Party::default();
    let t0 = Instant::now();
    p.tick(&w, &r, &joiner(), t0);
    w.apply(0xB588, &board(1, 1, &[(61, "Aspen", 2, 3, 30, 40)]), &r);
    assert_eq!(p.tick(&w, &r, &joiner(), ms(t0, 2500)), Some(party::join(61)));
}

/// A joiner that leads its own party (known by the id alone) leaves it, the main a member or not.
#[test]
fn a_joiners_own_party_is_left() {
    let r = refs();
    for members in [vec![(ASPEN, "Aspen"), (BIRCH, "Birch")], vec![(BIRCH, "Birch")]] {
        let mut w = world();
        w.apply(0xB0D5, &[&[1u8][..], &ME.to_le_bytes()].concat(), &r);
        w.apply(0x35D6, &party_info(Some(ME), 3, &members), &r);
        let got = leaves(&mut Party::default(), &w, &r, &joiner(), Instant::now(), 0, 15_000);
        assert_eq!(got.len(), 1, "{members:?}: {got:?}");
    }
}

/// A lister in a party whose leader is not known yet: no leave, and no listing.
#[test]
fn a_lister_waits_for_the_leader() {
    let r = refs();
    let mut w = world();
    w.apply(0x35D6, &party_info(None, 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let mut p = Party::default();
    let t0 = Instant::now();
    for n in (0..60_000).step_by(500) {
        let f = p.tick(&w, &r, &leader_set(), ms(t0, n));
        assert!(f.is_none(), "{n}: {f:?}");
    }
}

/// A right party clears the wrong-party wait: joining and leading.
#[test]
fn a_right_moment_clears_the_wait() {
    let r = refs();
    let t0 = Instant::now();
    // Joining: Birch leads 7 s, Aspen one step, Birch again.
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    let mut p = Party::default();
    let set = joiner();
    assert!(leaves(&mut p, &w, &r, &set, t0, 0, 7000).is_empty());
    let lead = |w: &mut World, id: u32| {
        let mut b = vec![9];
        b.extend_from_slice(&id.to_le_bytes());
        w.apply(0x3E58, &b, &r);
    };
    lead(&mut w, ASPEN);
    assert!(leaves(&mut p, &w, &r, &set, t0, 7500, 7500).is_empty());
    lead(&mut w, BIRCH);
    assert!(leaves(&mut p, &w, &r, &set, t0, 8000, 17_500).is_empty(), "the wait starts again");
    assert!(!leaves(&mut p, &w, &r, &set, t0, 18_000, 20_000).is_empty());
    // Leading: Birch leads 7 s, we lead one step, Birch again.
    let mut w = world();
    w.apply(0xB0D5, &[&[1u8][..], &ME.to_le_bytes()].concat(), &r);
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let mut p = Party::default();
    let set = leader_set();
    assert!(leaves(&mut p, &w, &r, &set, t0, 0, 7000).is_empty());
    lead(&mut w, ME);
    p.tick(&w, &r, &set, ms(t0, 7500));
    lead(&mut w, BIRCH);
    assert!(leaves(&mut p, &w, &r, &set, t0, 8000, 17_500).is_empty(), "the wait starts again");
    assert!(!leaves(&mut p, &w, &r, &set, t0, 18_000, 20_000).is_empty());
}

/// An application that waits holds the listing back, whoever it is from.
#[test]
fn which_applications_hold_a_listing_back() {
    let r = refs();
    let t0 = Instant::now();
    let set = PartySettings { auto_accept: true, accept_names: vec!["bee".into()], ..leader_set() };
    // Not on the accept list, left for the player: no listing while it waits; once expired, "no
    // reply", then the listing.
    let mut w = world();
    w.matching.request = Some(Application { a: 1, b: 1, name: "cee".into(), expires: t0 + Duration::from_secs(10) });
    let mut p = Party::default();
    for n in (0..10_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &set, ms(t0, n)), None, "{n}");
    }
    assert!(p.message.contains("cee"), "{}", p.message);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 10_000)), Some(party::answer(1, 1, 2)));
    assert_eq!(op(&p.tick(&w, &r, &set, ms(t0, 10_500))), Some(0x76FF));
    // A listed applicant waiting for the answer gap: no listing meanwhile.
    let mut w = world();
    w.matching.request = Some(Application { a: 1, b: 1, name: "Elm".into(), expires: t0 });
    let mut p = Party::default();
    let open = PartySettings { accept_names: vec![], ..set };
    assert_eq!(p.tick(&w, &r, &open, ms(t0, 100)), Some(party::answer(1, 1, 2)));
    w.matching.request = Some(Application { a: 2, b: 2, name: "Elm".into(), expires: t0 + Duration::from_secs(60) });
    assert_eq!(p.tick(&w, &r, &open, ms(t0, 600)), None, "the applicant waits: no listing");
    assert_eq!(p.tick(&w, &r, &open, ms(t0, 1600)), Some(party::answer(2, 2, 1)));
    assert_eq!(op(&p.tick(&w, &r, &open, ms(t0, 2100))), Some(0x76FF));
}

/// The job only from a job suit in slot 8.
#[test]
fn the_job_is_only_from_a_suit() {
    let mut r = refs();
    // Slot 8 holds something else whose high bits would read as job 2.
    r.local.items.insert(SUIT, ItemRef { type_flags: (0x3AC ^ 0x80) | (2 << 11), name: "cape".into(), codename: "ITEM_CAPE".into(), params: [0; 4], fields: Default::default() });
    let mut w = world();
    w.bag.insert(8, Slot { ref_id: SUIT, qty: 1, ..Default::default() });
    let t0 = Instant::now();
    assert_eq!(Party::default().tick(&w, &r, &PartySettings { purpose: 3, ..leader_set() }, t0), None);
    assert_eq!(op(&Party::default().tick(&w, &r, &PartySettings { purpose: 0, ..leader_set() }, t0)), Some(0x76FF));
    // A suit elsewhere in the bag is no job.
    let (mut w, r) = suited(2);
    let suit = w.bag.remove(&8).unwrap();
    w.bag.insert(20, suit);
    assert_eq!(Party::default().tick(&w, &r, &PartySettings { purpose: 3, ..leader_set() }, t0), None);
}

/// A leader lists under level 5; a full party never does; a member never does.
#[test]
fn who_may_list() {
    let r = refs();
    let t0 = Instant::now();
    let mut w = leading(3, &[(BIRCH, "Birch")]);
    w.me.level = 3;
    assert_eq!(op(&Party::default().tick(&w, &r, &leader_set(), t0)), Some(0x76FF), "no level floor for a leader");
    let w = leading(0, &[(BIRCH, "Birch"), (ASPEN, "Aspen"), (300, "Fir")]);
    let mut p = Party::default();
    for n in (0..60_000).step_by(500) {
        assert_eq!(p.tick(&w, &r, &leader_set(), ms(t0, n)), None);
    }
    assert!(p.message.contains("full"), "{}", p.message);
    // A member of Birch's party: no listing before leaving.
    let mut w = world();
    w.apply(0x35D6, &party_info(Some(BIRCH), 3, &[(BIRCH, "Birch"), (ME, "Cedar")]), &r);
    let mut p = Party::default();
    for n in (0..9_500).step_by(500) {
        assert_ne!(op(&p.tick(&w, &r, &leader_set(), ms(t0, n))), Some(0x76FF));
    }
}

/// Applies until `count` applications have gone out from `from` ms on (answering pages with Aspen's
/// listing); the time after the last.
fn apply_times(p: &mut Party, w: &mut World, t0: Instant, from: u64, count: usize) -> u64 {
    let r = refs();
    let (mut n, mut sent) = (from, 0);
    while sent < count {
        match op(&p.tick(w, &r, &joiner(), ms(t0, n))) {
            Some(0x7588) => {
                w.apply(0xB588, &board(1, 1, &[aspen_row(61)]), &r);
            }
            Some(0x75BF) => sent += 1,
            _ => {}
        }
        n += 500;
        assert!(n < from + 200_000, "{}", p.message);
    }
    n
}

/// Being found in the main's party is a join: the count of applications and the rest start again.
#[test]
fn the_mains_party_counts_as_a_join() {
    let r = refs();
    let t0 = Instant::now();
    let in_aspens = |w: &mut World| w.apply(0x35D6, &party_info(Some(ASPEN), 3, &[(ASPEN, "Aspen"), (ME, "Cedar")]), &r);
    // Two applications, then the party: three more before the rest.
    let mut w = world();
    let mut p = Party::default();
    let n = apply_times(&mut p, &mut w, t0, 0, 2);
    in_aspens(&mut w);
    p.tick(&w, &r, &joiner(), ms(t0, n));
    w.apply(0x3E58, &[1], &r);
    let n = apply_times(&mut p, &mut w, t0, n + 500, 3);
    // The third's 20 s, then the rest.
    let rest = (n..n + 25_000).step_by(500).find(|k| p.tick(&w, &r, &joiner(), ms(t0, *k)).is_none() && p.message.contains("3 times"));
    assert!(rest.is_some(), "{}", p.message);
    // Found in the main's party during the rest: the rest is over once the party is.
    in_aspens(&mut w);
    let k = rest.unwrap() + 30_000;
    p.tick(&w, &r, &joiner(), ms(t0, k));
    w.apply(0x3E58, &[1], &r);
    assert_eq!(p.tick(&w, &r, &joiner(), ms(t0, k + 500)), Some(party::page(1)));
}

/// The next page is the one after the page asked for, answered or not.
#[test]
fn the_next_page_counts_from_the_page_asked() {
    let r = refs();
    let mut w = world();
    let set = joiner();
    let mut p = Party::default();
    let t0 = Instant::now();
    assert_eq!(p.tick(&w, &r, &set, t0), Some(party::page(1)));
    w.apply(0xB588, &board(1, 3, &[]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 2500)), Some(party::page(2)));
    // Page 2 never answered (the board still shows page 1 of 3): page 3 next, not 2 again.
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 5000)), Some(party::page(3)));
    // Page 3 answered as page 3 of 3: the rest, then page 1.
    w.apply(0xB588, &board(3, 3, &[]), &r);
    assert_eq!(p.tick(&w, &r, &set, ms(t0, 7500)), None);
    assert!(p.message.contains("recruiting"), "{}", p.message);
}
