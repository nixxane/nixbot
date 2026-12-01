//! SPEC 7: whom a support skill goes to (`support_pick::in_need`).

use std::collections::HashSet;

use nix_native::{
    support::{HealEntry, Member},
    support_pick::{in_need, Bar, Healer},
};

const SKILL: u32 = 77;

/// A healer that may not cast on the gids in `refused`.
struct Caster {
    refused: HashSet<u32>,
}

impl Healer for Caster {
    fn learned(&self, e: &HealEntry) -> u32 {
        e.id
    }
    fn ready(&self, _: u32) -> bool {
        true
    }
    fn may_target(&self, skill: u32, gid: u32) -> bool {
        assert_eq!(skill, SKILL, "asked about the skill in question");
        !self.refused.contains(&gid)
    }
}

fn free() -> Caster {
    Caster { refused: HashSet::new() }
}

fn refusing(gids: &[u32]) -> Caster {
    Caster { refused: gids.iter().copied().collect() }
}

fn me(hp: f32, mp: f32) -> Member {
    Member { me: true, name: "me".into(), gid: 1, hp_pct: hp, mp_pct: mp, alive: true, in_range: true }
}

fn ally(gid: u32, hp: f32, mp: f32) -> Member {
    Member { me: false, name: format!("ally{gid}"), gid, hp_pct: hp, mp_pct: mp, alive: true, in_range: true }
}

fn gid(m: &Option<Member>) -> Option<u32> {
    m.as_ref().map(|m| m.gid)
}

#[test]
fn a_two_low_members_count_two_and_the_lowest_is_the_target() {
    let members = [me(100.0, 100.0), ally(2, 40.0, 100.0), ally(3, 20.0, 100.0)];
    let n = in_need(&members, false, Bar::Hp, 60, SKILL, &free());
    assert_eq!(n.low, 2);
    assert_eq!(gid(&n.target), Some(3));
}

#[test]
fn b_exactly_at_the_threshold_is_not_in_need() {
    let members = [me(100.0, 100.0), ally(2, 60.0, 100.0)];
    let n = in_need(&members, false, Bar::Hp, 60, SKILL, &free());
    assert_eq!(n.low, 0);
    assert_eq!(n.target, None);
    // Just below it is.
    let members = [me(100.0, 100.0), ally(2, 59.9, 100.0)];
    assert_eq!(in_need(&members, false, Bar::Hp, 60, SKILL, &free()).low, 1);
}

#[test]
fn c_a_refused_member_still_counts_and_the_next_lowest_is_the_target() {
    let members = [me(100.0, 100.0), ally(2, 40.0, 100.0), ally(3, 20.0, 100.0)];
    let n = in_need(&members, false, Bar::Hp, 60, SKILL, &refusing(&[3]));
    assert_eq!(n.low, 2, "the refused one is in need all the same");
    assert_eq!(gid(&n.target), Some(2));
}

#[test]
fn d_all_refused_keeps_the_count_without_a_target() {
    let members = [me(100.0, 100.0), ally(2, 40.0, 100.0), ally(3, 20.0, 100.0)];
    let n = in_need(&members, false, Bar::Hp, 60, SKILL, &refusing(&[2, 3]));
    assert_eq!(n.low, 2);
    assert_eq!(n.target, None);
}

#[test]
fn e_the_character_itself_only_with_self_too() {
    let members = [me(10.0, 100.0), ally(2, 100.0, 100.0)];
    let without = in_need(&members, false, Bar::Hp, 60, SKILL, &free());
    assert_eq!((without.low, without.target), (0, None));
    let with = in_need(&members, true, Bar::Hp, 60, SKILL, &free());
    assert_eq!(with.low, 1);
    assert_eq!(gid(&with.target), Some(1));
}

#[test]
fn f_dead_or_out_of_range_members_are_ignored() {
    let mut dead = ally(2, 5.0, 100.0);
    dead.alive = false;
    let mut far = ally(3, 5.0, 100.0);
    far.in_range = false;
    let members = [me(100.0, 100.0), dead, far, ally(4, 50.0, 100.0)];
    let n = in_need(&members, false, Bar::Hp, 60, SKILL, &free());
    assert_eq!(n.low, 1);
    assert_eq!(gid(&n.target), Some(4));
    // A dead character itself does not heal itself either.
    let mut gone = me(5.0, 100.0);
    gone.alive = false;
    assert_eq!(in_need(&[gone], true, Bar::Hp, 60, SKILL, &free()).low, 0);
}

#[test]
fn g_for_mp_only_the_mp_bar_counts() {
    let members = [me(100.0, 100.0), ally(2, 10.0, 90.0), ally(3, 90.0, 30.0)];
    let n = in_need(&members, false, Bar::Mp, 50, SKILL, &free());
    assert_eq!(n.low, 1);
    assert_eq!(gid(&n.target), Some(3));
    let n = in_need(&members, false, Bar::Hp, 50, SKILL, &free());
    assert_eq!(gid(&n.target), Some(2));
}

#[test]
fn h_two_equally_low_members_the_earlier_one() {
    let members = [me(100.0, 100.0), ally(2, 30.0, 100.0), ally(3, 30.0, 100.0)];
    let n = in_need(&members, false, Bar::Hp, 60, SKILL, &free());
    assert_eq!(n.low, 2);
    assert_eq!(gid(&n.target), Some(2));
    let members = [me(100.0, 100.0), ally(3, 30.0, 100.0), ally(2, 30.0, 100.0)];
    assert_eq!(gid(&in_need(&members, false, Bar::Hp, 60, SKILL, &free()).target), Some(3));
}
