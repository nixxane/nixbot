//! A walk along a corridor of the route graph: when a point of it is passed, what is done about one
//! out of reach, and the planning wait; and walking only near a place.

use std::time::{Duration, Instant};

use crate::{
    nav::Avoid,
    walk::{Follower, Ground, Next, Source, Walk},
    wire::Pos,
};

/// A waypoint short of the destination counts as passed this near (writer's choice within 40 to
/// 75): one on a rock edge out of reach is passed from beside it, and on stairs that fold back the
/// other flight (100 and more away) is not.
pub(crate) const WAYPOINT_PASSED: f32 = 60.0;
/// A local plan towards a waypoint ends at most this far from it: the kept follower counts its
/// last point as reached 7 short of it, and the waypoint must then count as passed.
const WAYPOINT_AIM: f32 = 40.0;
/// Towards the destination a plan may end this much inside the walk's `stop` (the follower's 7, and
/// a unit to spare).
const STOP_MARGIN: f32 = 8.0;
/// A leg's end (an arbitrary point up to 2400 away, maybe inside a rock) is reached this near
/// (writer's choice: "a few hundred units at most").
const LEG_NEAR: f32 = 150.0;
/// The tiles a plan to get near a place may look at (as the follower's other plans).
const NEAR_NODES: usize = 60000;
/// Waypoints left out in a row at most ("a couple"); a waypoint passed starts the count anew.
const OMIT_IN_A_ROW: u32 = 2;
/// The wait for a checked corridor beyond the check's own limit, so that a last-moment result is
/// still used.
const WAIT_SLACK: Duration = Duration::from_secs(10);

/// The points to walk to get near `to` (within `arrival`), as `Ground::plan` answers.
pub(crate) fn plan_near<G: Ground + ?Sized>(nav: &G, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid]) -> Option<Vec<Pos>> {
    let arrival = if arrival.is_finite() { arrival.max(0.0) } else { 0.0 };
    nav.plan(from, to, arrival, avoid, NEAR_NODES)
}

/// The next point towards the end of a straight leg, which need not be reached exactly.
pub(crate) fn towards_leg_end<G: Ground + ?Sized>(follower: &mut Follower, nav: &G, pose: &Pos, end: &Pos, now: Instant) -> Next {
    follower.next_on(nav, pose, end, LEG_NEAR, true, now)
}

/// How long to wait for a corridor. `check`: it is checked against the game's collision first;
/// `unchecked`: the wait without a check.
pub(crate) fn wait(check: bool, unchecked: Duration) -> Duration {
    if check {
        crate::route_check::longest() + WAIT_SLACK
    } else {
        unchecked
    }
}

/// The line for the log while it is awaited.
pub(crate) fn waiting_note(area: &str, check: bool) -> String {
    let area = if area.is_empty() { "the route data" } else { area };
    if check {
        format!("route: planning a corridor in {area}, checked against the game map first")
    } else {
        format!("route: planning a corridor in {area} (not checked against the game map)")
    }
}

/// A corridor point the walk is on its way to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Goal {
    Waypoint,
    /// The end of the walk, which is to come within `stop` of it.
    Destination { stop: f32 },
}

/// The point counts as passed this far away.
pub(crate) fn passed(goal: Goal, distance: f32) -> bool {
    if !distance.is_finite() {
        return false;
    }
    match goal {
        Goal::Waypoint => distance <= WAYPOINT_PASSED,
        Goal::Destination { stop } => distance <= stop,
    }
}

/// How far from it a local plan may end (0: exactly there).
pub(crate) fn aim(goal: Goal) -> f32 {
    match goal {
        Goal::Waypoint => WAYPOINT_AIM,
        Goal::Destination { stop } if stop.is_finite() => (stop - STOP_MARGIN).max(0.0),
        Goal::Destination { .. } => 0.0,
    }
}

/// How many corridor points the walk has left out.
#[derive(Debug, Clone, Default)]
pub(crate) struct Omitted {
    /// In a row, since the last waypoint passed.
    in_a_row: u32,
    /// In all, this walk.
    total: u32,
}

impl Omitted {
    /// A point was passed.
    pub(crate) fn passed(&mut self) {
        self.in_a_row = 0;
    }
}

/// The current corridor point cannot be reached: go on to the next one, when that is allowed, with a
/// note for the log. False: it is not.
pub(crate) fn leave_out(walk: &mut Walk, last: bool, now: Instant) -> bool {
    if last {
        return false;
    }
    let Source::Nav(c) = &mut walk.source else { return false };
    // Never the destination, never past it, and only a couple in a row.
    if c.index + 1 >= c.points.len() || c.omitted.in_a_row >= OMIT_IN_A_ROW {
        return false;
    }
    let left = c.points[c.index];
    c.index += 1;
    c.omitted.in_a_row += 1;
    c.omitted.total += 1;
    c.trail = None;
    let (index, count) = (c.index, c.points.len());
    walk.follower.reset();
    walk.sent_at = None;
    walk.retry_at = None;
    walk.progress_at = now;
    walk.notes.push(format!(
        "route: waypoint {index} of {count} ({:.0}, {:.0} in {:#06x}) is out of reach; going on to waypoint {} from here",
        left.x,
        left.z,
        left.region,
        index + 1
    ));
    true
}
