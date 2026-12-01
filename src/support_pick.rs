//! Which party member a support skill goes to.

use crate::support::{HealEntry, Member};

/// What the choice needs to know about the character's skills.
pub trait Healer {
    /// The learned skill of an entry (0 = none).
    fn learned(&self, entry: &HealEntry) -> u32;
    /// The skill can be cast now.
    fn ready(&self, skill: u32) -> bool;
    /// The skill may be cast on this member now.
    fn may_target(&self, skill: u32, gid: u32) -> bool;
}

/// Which of a member's bars is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    Hp,
    Mp,
}

/// The members in need of a skill.
#[derive(Debug, Clone, PartialEq)]
pub struct Need {
    /// How many are below the threshold.
    pub low: usize,
    /// The one to cast on.
    pub target: Option<Member>,
}

/// The living members in range whose `bar` is below `below` percent. `self_too`: the character
/// itself counts.
///
/// `low` counts every member in need, those the skill may not go to now included (a group heal is
/// due all the same); `target` is the lowest bar among those it may go to, the earlier in the list
/// on a tie.
pub fn in_need(members: &[Member], self_too: bool, bar: Bar, below: u32, skill: u32, healer: &dyn Healer) -> Need {
    let mut low = 0;
    let mut target: Option<&Member> = None;
    for m in members {
        if !m.alive || !m.in_range || (m.me && !self_too) {
            continue;
        }
        let pct = match bar {
            Bar::Hp => m.hp_pct,
            Bar::Mp => m.mp_pct,
        };
        if !pct.is_finite() || pct >= below as f32 {
            continue;
        }
        low += 1;
        if !healer.may_target(skill, m.gid) {
            continue;
        }
        let lower = |t: &Member| match bar {
            Bar::Hp => pct < t.hp_pct,
            Bar::Mp => pct < t.mp_pct,
        };
        if target.is_none_or(lower) {
            target = Some(m);
        }
    }
    Need { low, target: target.cloned() }
}
