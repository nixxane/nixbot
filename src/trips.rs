//! Getting to town and back: the way there by return scroll or on foot, the landing after a scroll or
//! a revive, the revive itself, and the short way back to the hunting spot.

use std::time::{Duration, Instant};

use crate::{
    bot::{Bot, Mode, ROUND_FROM, WALK_INTO_TOWN},
    cmd::{self, Frame},
    nav::Product,
    refs::RefView,
    town,
    town_return::TripReason,
    walk::{Ground, Next, Walk},
    wire::Pos,
    world::World,
};

// ── the return scroll (nixxane's values unless said otherwise) ─────────────

/// Stand-still moves before and while the character still casts: at most this many, this far apart.
const HALTS: u32 = 3;
const HALT_EVERY: Duration = Duration::from_millis(1500);
/// The scroll must have been read within this of the trip's start; no new try after it either.
const READ_WITHIN: Duration = Duration::from_secs(30);
/// Tries in all.
const TRIES: u32 = 3;
/// Accepted, but neither the cast nor a smaller stack shows: the try failed after this.
const ACCEPTED_WAIT: Duration = Duration::from_secs(5);
/// No answer at all: the try failed after this.
const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// Any return cast (or reverse scroll) has had time enough after this.
const CAST_OVER: Duration = Duration::from_secs(90);
/// The server's "reuse delay" refusal of an item use (opensro wire ErrCodeItemReuseDelay): a reverse
/// scroll waits for 20 s out of battle and a while after the last one (2 min, later 30 s; reverselimits.go).
/// Nothing is spent.
const REUSE_DELAY: u8 = 0x5B;
/// A reverse scroll refused so is used again after this.
const REVERSE_AGAIN: Duration = Duration::from_secs(10);
/// No new use of a reverse scroll this long after the first.
const REVERSE_WINDOW: Duration = Duration::from_secs(300);
/// A reason for a trip that could not be made is held this long (town_return hold).
const HOLD_MINUTES: u64 = 10;

// ── revive ─────────────────────────────────────────────────────────────────

/// A revive that brought nothing is sent again after this (writer chooses within 10-30 s: long
/// enough for a slow landing, which a second request would only disturb; short enough that a lost
/// request does not leave the character lying dead for long).
const REVIVE_AGAIN: Duration = Duration::from_secs(20);
/// A revive with no reset after this, the character alive: a party member raised it (nixxane's).
const RAISED_AFTER: Duration = Duration::from_secs(60);

// ── the way back to the waiting place ──────────────────────────────────────

/// Near the waiting place: this share of the radius (a quarter for a group member's own point,
/// nixxane's), never less than NEAR_MIN. Writer chooses 0.4 for the hunt center: well inside the
/// area, so a kill at its edge does not send the character shuffling back, nor does it wait at the
/// edge; NEAR_MIN keeps small radii from asking for a precision moves do not have.
const NEAR_SHARE: f32 = 0.4;
const NEAR_SHARE_GROUP: f32 = 0.25;
const NEAR_MIN: f32 = 30.0;
/// Well outside: farther from the center than twice the radius and at least FAR_MARGIN beyond it
/// (writer chooses: a fight at the edge, up to the chase distance, does not count).
const FAR_MARGIN: f32 = 400.0;
/// A straight step is at most this long (nixxane's).
const STEP: f32 = 400.0;
/// A straight step, and the same route point again, only after SAME_AGAIN; a new turn of the route
/// after NEW_POINT (writer chooses within 2-3.5 s and up to 1.5 s: the server walks by itself, the
/// moves must not flood it).
const SAME_AGAIN: Duration = Duration::from_millis(2500);
const NEW_POINT: Duration = Duration::from_millis(1000);
/// "attackLocked" (a cast or buff under way): wait this long, no harm (nixxane's).
const LOCKED_WAIT: Duration = Duration::from_secs(2);
/// Other refusals of straight steps without arriving: then the character parks (nixxane's).
const REFUSALS: u32 = 3;

/// What trips remember between ticks.
#[derive(Default)]
pub(crate) struct TripState {
    /// The scroll trip under way (cause and text), kept until it lands or ends: `Bot::scroll` goes
    /// as soon as the scroll is spent.
    trip: Option<(TripCause, String)>,
    /// The way back: the last move (point, when), the straight steps' ids, the last receipt
    /// counted, refusals without arriving, and the attackLocked wait.
    last_move: Option<(Pos, Instant)>,
    straight: Vec<u32>,
    counted: u32,
    refused: u32,
    locked_until: Option<Instant>,
}

impl TripState {
    fn arrived(&mut self) {
        self.refused = 0;
        self.locked_until = None;
        self.last_move = None;
    }
}

/// One use of the return scroll: when, the stack (slot, item, quantity before), where it was read,
/// and when the server accepted it.
#[derive(Clone, Debug)]
struct ScrollUse {
    at: Instant,
    slot: u8,
    ref_id: u32,
    qty: u32,
    from: Pos,
    accepted: Option<Instant>,
}

/// A return scroll being used for a trip to town.
pub(crate) struct ScrollTrip {
    cause: TripCause,
    why: String,
    since: Instant,
    halts: u32,
    last_halt: Option<Instant>,
    tries: u32,
    /// The latest use, and whether its fate is still open.
    used: Option<ScrollUse>,
    open: bool,
    /// The game showed the return cast, or the stack went down: no more uses on this trip.
    worked: bool,
    /// The item answer (its stamp) already read for a try.
    reply_used: Option<Instant>,
}

impl ScrollTrip {
    fn new(cause: TripCause, why: &str, w: &World, now: Instant) -> Self {
        ScrollTrip {
            cause,
            why: why.to_string(),
            since: now,
            halts: 0,
            last_halt: None,
            tries: 0,
            used: None,
            open: false,
            worked: false,
            // An answer already there before the trip belongs to something else.
            reply_used: w.combat.item_reply.map(|(t, ..)| t),
        }
    }

    /// The trip is for potions.
    pub(crate) fn for_potions(&self) -> bool {
        self.cause.key() == "potions"
    }

    /// The stack this trip read from went down (or is gone).
    fn spent(&self, w: &World) -> bool {
        self.used.as_ref().is_some_and(|u| w.bag.get(&u.slot).is_none_or(|s| s.ref_id != u.ref_id || s.qty < u.qty))
    }
}

/// The session's first decision: a character that starts in a town does the round first. True once it
/// has been made.
pub(crate) fn at_start(bot: &mut Bot, w: &World, now: Instant) -> bool {
    if w.me.dead || w.combat.teleporting {
        return false;
    }
    if bot.profile.town.enabled && bot.mode == Mode::Hunting {
        if let Some(t) = town::detect_town(&w.me.pos) {
            bot.event(format!("town: the session starts in {}; the town round first", t.name));
            bot.begin_round(w, now);
        }
    }
    true
}

/// The return scroll worked (the cast shows, or the stack went down). The place it was read at is
/// the recall point if a use of this trip was open.
fn scroll_worked(bot: &mut Bot, w: &World, how: &str) {
    let Some(trip) = bot.scroll.as_mut() else { return };
    if trip.worked {
        return;
    }
    trip.worked = true;
    let from = trip.used.as_ref().filter(|_| trip.open).map(|u| u.from);
    trip.open = false;
    if let Some(p) = from {
        bot.save_recall(w, p);
    }
    bot.event(format!("return scroll: {how}; on the way to town"));
}

/// The landing of a return scroll trip: the round in a town, else parked.
fn scroll_landed(bot: &mut Bot, w: &World, now: Instant) {
    bot.scroll = None;
    bot.trips.trip = None;
    bot.revival_trip = false;
    match town::detect_town(&w.me.pos) {
        Some(t) => {
            bot.event(format!("return scroll: landed in {}", t.name));
            bot.begin_round(w, now);
        }
        None => {
            let at = format!("{:04x}:{:.0},{:.0}", w.me.pos.region, w.me.pos.x, w.me.pos.z);
            bot.park(&format!("the return scroll landed outside any known town ({at})"));
        }
    }
}

/// A scroll trip that failed: the reason is held; for potions the character parks, else it hunts on.
fn out_of_reach(bot: &mut Bot, cause: TripCause, why: &str, failed: &str, now: Instant) {
    bot.scroll = None;
    bot.trips.trip = None;
    if let TripCause::Reason(r) = cause {
        bot.trip_reasons.hold(r);
    }
    bot.event(format!("trip to town ({why}): the town is out of reach: {failed}"));
    match cause {
        TripCause::Move => bot.move_failed_now(&format!("the town is out of reach: {failed}"), now),
        TripCause::Gold => {
            bot.deposit_asked = false;
            bot.deposit_trip = false;
        }
        _ => {}
    }
    if cause.key() == "potions" {
        // Hunting without potions kills: parked, as every park for supplies.
        bot.park_supply(&format!("no way to town for potions: {failed}"));
    } else {
        bot.mode = Mode::Hunting;
        bot.target = None;
        bot.event(format!("hunting on; that reason waits {HOLD_MINUTES} minutes"));
    }
}

/// A parked character, one on its way by scroll or revive, and the landing: true when this tick is
/// over. A landing in town begins the round where the profile has one; a landing by reverse scroll
/// is noted (`Bot::last_reverse`, and at the spot `Bot::recall_arrival`).
pub(crate) fn waits(bot: &mut Bot, w: &World, now: Instant) -> bool {
    match bot.mode.clone() {
        Mode::Parked(_) => true,
        // Death is the kept rules' in every other mode.
        _ if w.me.dead => false,
        Mode::Recalling { since, resets, revived: true } => {
            if w.combat.resets > resets {
                bot.revival_trip = true;
                match town::detect_town(&w.me.pos).filter(|_| bot.profile.town.enabled) {
                    Some(t) => {
                        bot.event(format!("revive: up in {}; the town round", t.name));
                        bot.start_round(now);
                    }
                    None => {
                        bot.event("revive: up at the return point; back to the hunting spot".into());
                        bot.mode = Mode::Hunting;
                        bot.start_walk(w, now);
                    }
                }
                return true;
            }
            if now.saturating_duration_since(since) >= RAISED_AFTER {
                bot.event(format!("revive: no landing in {} s and alive: a party member raised it; hunting on", RAISED_AFTER.as_secs()));
                bot.mode = Mode::Hunting;
                return false;
            }
            true
        }
        Mode::Recalling { since, resets, revived: false } => {
            if w.combat.resets > resets {
                scroll_landed(bot, w, now);
                return true;
            }
            // During the cast only this runs (the kept tick returns while channel 11 is on).
            if w.combat.teleporting {
                scroll_worked(bot, w, "the return cast started");
            }
            if now.saturating_duration_since(since) >= CAST_OVER {
                let (cause, why) = bot.trips.trip.clone().or_else(|| bot.scroll.as_ref().map(|s| (s.cause, s.why.clone()))).unwrap_or((TripCause::Test, String::new()));
                if let Some(t) = town::detect_town(&w.me.pos) {
                    bot.scroll = None;
                    bot.trips.trip = None;
                    bot.event(format!("return scroll: no landing in {} s, but in {}: the round", CAST_OVER.as_secs(), t.name));
                    bot.begin_round(w, now);
                } else {
                    out_of_reach(bot, cause, &why, &format!("the return scroll was used, but the character did not arrive within {} s", CAST_OVER.as_secs()), now);
                }
                return true;
            }
            false
        }
        Mode::Reversing { since, resets } => {
            // A refusal names no item: one seen now may be a potion's. The wait is 90 s.
            let reset = w.combat.resets > resets && !w.combat.teleporting;
            let timed_out = now.saturating_duration_since(since) >= CAST_OVER;
            if !reset && !timed_out {
                return true;
            }
            match bot.last_reverse.as_mut() {
                Some(r) => r.2 = Some(now),
                None => bot.last_reverse = Some((2, None, Some(now))),
            }
            bot.mode = Mode::Hunting;
            let inside = w.me.pos.dist(&bot.center).is_some_and(|d| d <= bot.profile.radius);
            if inside {
                bot.event(format!("reverse return scroll: {} at the hunting spot", if reset { "landed" } else { "taken as landed" }));
                if bot.regular(w) {
                    bot.recall_arrival = Some((bot.center, now));
                }
            } else {
                bot.event(format!("reverse return scroll: {} outside the hunting area; walking back", if reset { "landed" } else { "no landing seen" }));
                bot.start_walk(w, now);
            }
            true
        }
        _ => false,
    }
}

/// The reverse scroll again: refused for its reuse delay, every REVERSE_AGAIN in a town or where no
/// walk leads to the spot (a dungeon); and there too when a use brought no landing in CAST_OVER,
/// instead of parking. Up to REVERSE_WINDOW after the first use, then `waits` decides as before.
pub(crate) fn reverse_again(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
    let Mode::Reversing { since, resets } = bot.mode else { return None };
    if w.me.dead || w.combat.teleporting || w.combat.resets > resets {
        return None;
    }
    let no_walk = w.me.pos.dist(&bot.center).is_none();
    let waited = now.saturating_duration_since(since);
    let refused = w.combat.item_reply.and_then(|(t, ok, code)| (t >= since && !ok).then_some(code));
    let delayed = refused == Some(REUSE_DELAY) && waited >= REVERSE_AGAIN && (no_walk || town::detect_town(&w.me.pos).is_some());
    if !delayed && !(no_walk && waited >= CAST_OVER) {
        return None;
    }
    // The first use, unless the tries noted are an earlier scroll's.
    let first = bot.reverse_tries.filter(|(_, last)| *last == since).map_or(since, |(first, _)| first);
    if now.saturating_duration_since(first) >= REVERSE_WINDOW {
        return None;
    }
    let (slot, tf) = town::reverse_scroll(w, refs)?;
    if first == since || !delayed {
        bot.event(match refused {
            Some(REUSE_DELAY) => "reverse return scroll: not yet (the server wants 20 s out of battle and a wait between uses); trying again until it works".into(),
            Some(code) => format!("reverse return scroll: refused ({code:#04x}); trying again"),
            None => "reverse return scroll: no landing seen; trying again".to_string(),
        });
    }
    bot.reverse_tries = Some((first, now));
    bot.mode = Mode::Reversing { since: now, resets };
    bot.item_sent = Some(now);
    let choice = bot.last_reverse.map_or(2, |r| r.0);
    Some(cmd::use_reverse(slot, tf, choice))
}

/// The revive at the return point, due now (and sent again when it does nothing).
pub(crate) fn revive(bot: &mut Bot, w: &World, now: Instant) -> Option<Frame> {
    if !may_revive(bot.revive_sent, now) {
        return None;
    }
    let again = bot.revive_sent.is_some();
    let (since, resets) = match bot.mode {
        Mode::Recalling { since, resets, revived: true } if again => (since, resets),
        _ => (now, w.combat.resets),
    };
    bot.revive_sent = Some(now);
    bot.last_revive = Some(now);
    bot.walk = None;
    bot.mode = Mode::Recalling { since, resets, revived: true };
    bot.event(if again {
        format!("dead: nothing came of the revive in {} s; revive at return point again", REVIVE_AGAIN.as_secs())
    } else {
        "dead: revive at return point".into()
    });
    Some(cmd::revive(1))
}

/// A revive sent at `sent` (None: none yet) may be sent (again) now.
pub(crate) fn may_revive(sent: Option<Instant>, now: Instant) -> bool {
    sent.is_none_or(|s| now.saturating_duration_since(s) >= REVIVE_AGAIN)
}

/// Why a trip to town begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TripCause {
    Reason(TripReason),
    /// The test switch.
    Test,
    /// Gold for the storage character.
    Gold,
    /// Leveling's move to another town.
    Move,
    /// Leveling's gear.
    Gear,
    /// No way out of where it is.
    Stuck,
}

impl TripCause {
    /// The trip's key ("potions" parks when the town is out of reach).
    pub(crate) fn key(self) -> &'static str {
        match self {
            TripCause::Reason(TripReason::Potions) => "potions",
            TripCause::Reason(TripReason::BagFull) => "full",
            TripCause::Reason(TripReason::PetFull) => "pet full",
            TripCause::Reason(TripReason::Ammunition) => "ammunition",
            TripCause::Reason(TripReason::WeaponBroken) => "weapon",
            TripCause::Reason(TripReason::GearWorn) => "gear worn",
            TripCause::Reason(TripReason::NoExperience) => "no experience",
            TripCause::Reason(TripReason::Periodic) => "periodic",
            TripCause::Test => "test",
            TripCause::Gold => "gold",
            TripCause::Move => "move",
            TripCause::Gear => "gear",
            TripCause::Stuck => "stuck",
        }
    }
}

/// Go to town. `why`: the text of the cause. Without a way there a reason is held back, or for potions
/// the character parks (`Bot::park_supply`).
pub(crate) fn to_town(bot: &mut Bot, w: &World, refs: &RefView, cause: TripCause, why: &str, now: Instant) {
    bot.event(format!("going to town: {why}"));
    bot.revival_trip = false;
    if town::detect_town(&w.me.pos).is_some() {
        bot.begin_round(w, now);
        return;
    }
    // Near the return point's town the game refuses a scroll: walk in along the routes.
    let home = bot.home_key(w).and_then(|k| town::towns().iter().find(|t| t.key == k));
    if let Some(t) = home.filter(|t| w.me.pos.dist(&t.arrival).is_some_and(|d| d <= WALK_INTO_TOWN)) {
        match Walk::start_routed(t.arrival, &w.me.pos, &format!("{} (for the town round)", t.name), now, ROUND_FROM) {
            Ok(walk) => {
                let d = w.me.pos.dist(&t.arrival).map(|d| d.round()).unwrap_or(0.0);
                bot.event(format!("town: walking into {} ({d} away)", t.name));
                bot.walk = Some(walk);
                bot.round_after_walk = true;
                bot.mode = Mode::Hunting;
                bot.target = None;
                return;
            }
            Err(e) => bot.event(format!("town: cannot walk into {} ({e}); by return scroll", t.name)),
        }
    }
    if bot.return_scroll(w, refs).is_some() {
        bot.mode = Mode::Recalling { since: now, resets: w.combat.resets, revived: false };
        bot.target = None;
        bot.walk = None;
        bot.travel = None;
        bot.scroll = Some(ScrollTrip::new(cause, why, w, now));
        bot.trips.trip = Some((cause, why.to_string()));
        return;
    }
    // Only potions to drink make it a park: a trip for cure pills alone waits as the others do.
    if cause.key() == "potions" && town::short_of_potions(&bot.profile.town, w, refs) {
        bot.event(format!("no return scroll and no walk into town for: {why}"));
        bot.park_supply("no return scroll for the trip to town for potions");
    } else {
        if let TripCause::Reason(r) = cause {
            bot.trip_reasons.hold(r);
        }
        bot.event(format!("no way to town (no return scroll): {why}; hunting on, tried again in {HOLD_MINUTES} minutes"));
    }
}

/// A second walk that finds no way within this long of the last rescue parks (no scroll after
/// scroll from a place the routes cannot leave).
pub(crate) const RESCUE_AGAIN: Duration = Duration::from_secs(30 * 60);

/// A walk to the hunting spot, or a travel's walk, that found no way on from out in the field (a
/// river, a cliff, a map that disagrees with the ground): instead of parking there, a return scroll
/// to town, whose round then sets out for the spot again. Once: a second give-up within
/// RESCUE_AGAIN parks as before, and so does one inside a town or without a way to town. True when
/// the character is on its way to town.
pub(crate) fn walk_rescue(bot: &mut Bot, w: &World, refs: &RefView, why: &str, now: Instant) -> bool {
    if town::detect_town(&w.me.pos).is_some() || bot.walk_rescued.is_some_and(|t| now.saturating_duration_since(t) < RESCUE_AGAIN) {
        return false;
    }
    bot.walk_rescued = Some(now);
    to_town(bot, w, refs, TripCause::Stuck, &format!("no way to the hunting spot from here ({why}): back to town to set out again"), now);
    // By scroll (Recalling), or walking into the home town nearby.
    bot.mode != Mode::Hunting || bot.walk.is_some()
}

/// A trip by return scroll under way (`Bot::scroll`): the scroll's use, then the wait for the town. A
/// scroll that works has made the place it was read at the recall point (`Bot::save_recall`).
pub(crate) fn scroll_step(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
    if w.me.dead {
        return None;
    }
    let trip = bot.scroll.as_ref()?;
    if w.combat.teleporting {
        scroll_worked(bot, w, "the return cast started");
        return None;
    }
    if trip.worked {
        // On the way: the scroll is gone from its stack once channel 11 is off.
        if trip.spent(w) {
            bot.scroll = None;
        }
        return None;
    }
    if trip.open && trip.spent(w) {
        scroll_worked(bot, w, "the scroll left the bag");
        bot.scroll = None;
        return None;
    }
    let (cause, why, since) = (trip.cause, trip.why.clone(), trip.since);
    // The open try's answer.
    if trip.open {
        let u = trip.used.clone()?;
        let reply = w.combat.item_reply.filter(|(t, ..)| *t >= u.at && Some(*t) != trip.reply_used);
        let mut failed: Option<String> = None;
        if let Some((t, ok, code)) = reply {
            let tries = trip.tries;
            let trip = bot.scroll.as_mut()?;
            trip.reply_used = Some(t);
            if ok {
                trip.used.as_mut()?.accepted = Some(now);
            } else {
                failed = Some(format!("refused ({code:#04x})"));
                bot.event(format!("return scroll refused ({code:#04x}), try {tries} of {TRIES}"));
            }
        }
        let trip = bot.scroll.as_ref()?;
        let u = trip.used.clone()?;
        if failed.is_none() {
            match u.accepted {
                Some(a) if now.saturating_duration_since(a) >= ACCEPTED_WAIT => {
                    failed = Some(format!("accepted, but nothing seen for {} s", ACCEPTED_WAIT.as_secs()));
                }
                Some(_) => return None,
                None if now.saturating_duration_since(u.at) >= ANSWER_WAIT => {
                    failed = Some(format!("no answer in {} s", ANSWER_WAIT.as_secs()));
                }
                None => return None,
            }
            if let Some(f) = &failed {
                bot.event(format!("return scroll: {f}, try {} of {TRIES}", trip.tries));
            }
        }
        let trip = bot.scroll.as_mut()?;
        trip.open = false;
        if trip.tries >= TRIES {
            out_of_reach(bot, cause, &why, &format!("the return scroll failed {TRIES} times (last: {})", failed.unwrap_or_default()), now);
            return None;
        }
    }
    let trip = bot.scroll.as_ref()?;
    if now.saturating_duration_since(since) >= READ_WITHIN {
        out_of_reach(bot, cause, &why, &format!("the return scroll could not be read within {} s", READ_WITHIN.as_secs()), now);
        return None;
    }
    // The fight is stopped first: a stand-still move, and again while it still casts.
    let casting = w.combat.action_open || bot.busy_until.is_some_and(|t| now < t);
    let halt_due = trip.halts == 0 || (casting && trip.halts < HALTS && trip.last_halt.is_none_or(|t| now.saturating_duration_since(t) >= HALT_EVERY));
    if halt_due {
        let trip = bot.scroll.as_mut()?;
        trip.halts += 1;
        trip.last_halt = Some(now);
        bot.target = None;
        bot.move_id += 1;
        return Some(cmd::move_to(bot.move_id, w.me.pos));
    }
    if casting || bot.item_sent.is_some() {
        return None;
    }
    let Some((slot, tf)) = bot.return_scroll(w, refs) else {
        out_of_reach(bot, cause, &why, "no return scroll left", now);
        return None;
    };
    let (ref_id, qty) = w.bag.get(&slot).map(|s| (s.ref_id, s.qty)).unwrap_or((0, 1));
    let trip = bot.scroll.as_mut()?;
    trip.tries += 1;
    trip.open = true;
    trip.used = Some(ScrollUse { at: now, slot, ref_id, qty, from: w.me.pos, accepted: None });
    let n = trip.tries;
    // Not an item use the potions wait for (`item_sent` stays as it is).
    bot.event(format!("return scroll: reading it (try {n} of {TRIES})"));
    Some(cmd::use_item(slot, tf))
}

/// A return cast that began at `since` must have ended by now.
pub(crate) fn cast_over(since: Instant, now: Instant) -> bool {
    now.saturating_duration_since(since) >= CAST_OVER
}

fn same_place(a: &Pos, b: &Pos) -> bool {
    a.region == b.region && (a.x - b.x).abs() < 0.5 && (a.z - b.z).abs() < 0.5
}

/// Refusals of the straight steps back: each once; three (other than attackLocked) park.
fn read_refusals(bot: &mut Bot, w: &World, now: Instant) {
    let Some((id, ok, why)) = w.combat.move_receipt.clone() else { return };
    if ok || id <= bot.trips.counted || !bot.trips.straight.contains(&id) {
        return;
    }
    bot.trips.counted = id;
    bot.event(format!("the step back to the hunting spot was refused: {why}"));
    if why == "attackLocked" {
        bot.trips.locked_until = Some(now + LOCKED_WAIT);
        return;
    }
    bot.trips.refused += 1;
    if bot.trips.refused >= REFUSALS {
        bot.trips.arrived();
        bot.park(&format!("cannot step back to the hunting spot: {why} ({REFUSALS} times)"));
    }
}

/// Idle away from where it waits for targets (`Bot::anchor`): the way back, short or by a whole walk.
pub(crate) fn home_step(bot: &mut Bot, w: &World, nav: Option<&Product>, now: Instant) -> Option<Frame> {
    home_step_on(bot, w, nav, now)
}

/// `home_step` on any collision window (tests bring their own `Ground`).
pub(crate) fn home_step_on<G: Ground + ?Sized>(bot: &mut Bot, w: &World, nav: Option<&G>, now: Instant) -> Option<Frame> {
    if w.me.dead || w.combat.teleporting {
        return None;
    }
    read_refusals(bot, w, now);
    if matches!(bot.mode, Mode::Parked(_)) || bot.walk_retry.is_some_and(|t| now < t) {
        return None;
    }
    let anchor = bot.anchor(w);
    let radius = bot.profile.radius;
    let share = if same_place(&anchor, &bot.center) { NEAR_SHARE } else { NEAR_SHARE_GROUP };
    let near = (radius * share).max(NEAR_MIN);
    let far = (radius * 2.0).max(radius + FAR_MARGIN);
    // A place that cannot be compared with the hunt center (a dungeon): it stands, no walk.
    let Some(d) = w.me.pos.dist(&bot.center) else { return None };
    if d > far {
        bot.trips.arrived();
        bot.follower.reset();
        bot.start_walk(w, now);
        return None;
    }
    if w.me.pos.dist(&anchor).is_some_and(|d| d <= near) {
        bot.trips.arrived();
        bot.follower.reset();
        return None;
    }
    let routed = nav.and_then(|n| match bot.follower.next_on(n, &w.me.pos, &anchor, near * 0.5, false, now) {
        Next::Point(p) => Some(p),
        _ => None,
    });
    let straight = routed.is_none();
    let point = routed.unwrap_or_else(|| cmd::toward(&w.me.pos, &anchor, STEP));
    if straight && bot.trips.locked_until.is_some_and(|t| now < t) {
        return None;
    }
    if let Some((p, t)) = bot.trips.last_move {
        // Only a new turn of a route may go sooner.
        let gap = if straight || same_place(&p, &point) { SAME_AGAIN } else { NEW_POINT };
        if now.saturating_duration_since(t) < gap {
            return None;
        }
    }
    bot.move_id += 1;
    bot.trips.last_move = Some((point, now));
    if straight {
        bot.trips.straight.push(bot.move_id);
        if bot.trips.straight.len() > 8 {
            bot.trips.straight.remove(0);
        }
    }
    Some(cmd::move_to(bot.move_id, point))
}

#[cfg(test)]
mod tests {
    //! SPEC 3 where the public API cannot reach: trips for a chosen cause (the kept triggers are
    //! another piece's), `Bot::scroll`, `for_potions`, `cast_over`.

    use super::*;
    use crate::{
        alerts::{Monitor, Obs, Settings},
        profile::Profile,
        refs::{self, ItemRef},
        world::Slot,
    };

    const RETURN: u32 = 61;
    const HP: u32 = 8;
    const TF_RETURN: u32 = 0x09EC;
    const TF_HP: u32 = 0x08EC;
    const SLOT: u8 = 21;

    type Frames = Vec<Frame>;

    fn temp_data() {
        crate::paths::test_data_dir("unit-trips");
        // SAFETY: every test of this crate sets the same value.
        unsafe { std::env::set_var("NIX_NAVDATA", "0") };
    }

    /// A hunting spot far from every town (tests/town.rs uses it the same way).
    fn spot() -> Pos {
        Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 }
    }

    fn hotan() -> Pos {
        Pos { region: 23687, x: 1138.0, y: 250.0, z: 153.0 }
    }

    fn refs() -> RefView {
        let mut r = RefView::new(refs::empty());
        r.local.items.insert(HP, ItemRef { type_flags: TF_HP, name: "HP potion".into(), codename: "".into(), params: [300, 0, 0, 0], fields: Default::default() });
        r.local.items.insert(RETURN, ItemRef { type_flags: TF_RETURN, name: "Return scroll".into(), codename: "".into(), params: [5000, 1, 0, 0], fields: Default::default() });
        r
    }

    fn world(at: Pos) -> World {
        temp_data();
        let mut w = World::default();
        w.me.gid = 100_020;
        w.me.name = "TripUnitTest".into();
        w.me.level = 30;
        w.me.hp = 1000;
        w.me.max_hp = 1000;
        w.me.mp = 1000;
        w.me.max_mp = 1000;
        w.me.pos = at;
        w.equipment_slots = 13;
        w.inventory_slots = 45;
        w.bag.insert(20, Slot { ref_id: HP, qty: 15, ..Default::default() });
        w.bag.insert(SLOT, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
        w
    }

    fn bot(center: Pos) -> Bot {
        let mut p = Profile::default();
        p.center = Some(center);
        p.hp_pct = Some(60);
        p.mp_pct = None;
        p.normal_attack = false;
        p.travel = false;
        Bot::with_center(p, center)
    }

    fn scroll_use() -> Frame {
        cmd::use_item(SLOT, TF_RETURN)
    }

    fn moves(f: &[Frame]) -> usize {
        f.iter().filter(|x| x.0 == 0x0009).count()
    }

    fn uses(f: &[Frame]) -> usize {
        f.iter().filter(|x| **x == scroll_use()).count()
    }

    /// Ticks every `ms` from `*t` for `n` ticks; every frame.
    fn run(bot: &mut Bot, w: &World, r: &RefView, t: &mut Instant, ms: u64, n: usize) -> Frames {
        let mut out = vec![];
        for _ in 0..n {
            *t += Duration::from_millis(ms);
            out.extend(bot.tick(w, r, None, *t));
        }
        out
    }

    const POTIONS: TripCause = TripCause::Reason(TripReason::Potions);
    const FULL: TripCause = TripCause::Reason(TripReason::BagFull);

    // ── 3.2 ──

    #[test]
    fn the_first_decision() {
        let (w, t) = (world(hotan()), Instant::now());
        let mut b = bot(spot());
        b.profile.town.enabled = true;
        assert!(at_start(&mut b, &w, t));
        assert_eq!(b.mode, Mode::Town, "{:?}", b.events);
        // Outside a town: none.
        let w = world(spot());
        let mut b = bot(spot());
        b.profile.town.enabled = true;
        assert!(at_start(&mut b, &w, t));
        assert_eq!(b.mode, Mode::Hunting);
        // The round off: none.
        let w = world(hotan());
        let mut b = bot(spot());
        assert!(at_start(&mut b, &w, t));
        assert_eq!(b.mode, Mode::Hunting);
        // Dead at the start: not decided until alive (then in town after the revive: the round).
        let mut w = world(spot());
        w.me.dead = true;
        let mut b = bot(spot());
        b.profile.town.enabled = true;
        assert!(!at_start(&mut b, &w, t));
        w.me.dead = false;
        w.combat.teleporting = true;
        assert!(!at_start(&mut b, &w, t));
        w.combat.teleporting = false;
        w.me.pos = hotan();
        assert!(at_start(&mut b, &w, t));
        assert_eq!(b.mode, Mode::Town);
    }

    // ── 3.3 ──

    #[test]
    fn to_town_by_scroll_from_the_spot() {
        let r = refs();
        let w = world(spot());
        let mut b = bot(spot());
        b.revival_trip = true;
        let t0 = Instant::now();
        to_town(&mut b, &w, &r, FULL, "the bag is full (44 of 45)", t0);
        assert!(matches!(b.mode, Mode::Recalling { revived: false, .. }), "{:?}", b.mode);
        assert!(b.scroll.is_some() && !b.revival_trip && b.walk.is_none() && b.target.is_none());
        assert!(b.events.iter().any(|e| e.contains("the bag is full (44 of 45)")), "{:?}", b.events);
    }

    #[test]
    fn to_town_near_the_home_town_walks_in() {
        let r = refs();
        // South of Hotan's arrival point: within WALK_INTO_TOWN of it, not inside the town.
        let at = Pos { z: 153.0 - 4800.0, ..hotan() };
        assert!(town::detect_town(&at).is_none());
        let w = world(at);
        let mut b = bot(at);
        let t0 = Instant::now();
        to_town(&mut b, &w, &r, FULL, "full", t0);
        assert!(b.walk.is_some() && b.round_after_walk, "{:?}", b.events);
        assert_eq!(b.mode, Mode::Hunting);
        assert!(b.scroll.is_none());
        assert!(b.tick(&w, &r, None, t0 + Duration::from_millis(200)).iter().all(|f| *f != scroll_use()));
    }

    #[test]
    fn to_town_without_a_scroll() {
        let r = refs();
        let mut w = world(spot());
        w.bag.remove(&SLOT);
        let t0 = Instant::now();
        let mut b = bot(spot());
        // 15 HP potions in the bag, at their low mark.
        b.profile.town.supplies = vec![town::Supply { kind: "hp", ref_id: HP, low: 15, target: 200 }];
        to_town(&mut b, &w, &r, POTIONS, "HP potions low", t0);
        assert!(matches!(b.mode, Mode::Parked(_)) && b.supply_parked, "{:?}", b.mode);
        let mut b = bot(spot());
        to_town(&mut b, &w, &r, FULL, "full", t0);
        assert_eq!(b.mode, Mode::Hunting);
        assert!(b.events.iter().any(|e| e.contains("10 minutes")), "{:?}", b.events);
    }

    #[test]
    fn a_potions_trip_for_cure_pills_alone_waits_without_a_scroll() {
        let r = refs();
        let mut w = world(spot());
        w.bag.remove(&SLOT);
        let t0 = Instant::now();
        let mut b = bot(spot());
        // HP potions above their low mark; cure pills wanted and none in the bag.
        b.profile.town.supplies = vec![town::Supply { kind: "hp", ref_id: HP, low: 5, target: 200 }, town::Supply { kind: "cure", ref_id: 58, low: 10, target: 100 }];
        assert_eq!(town::low_supply(&b.profile.town, &w, &r).map(|x| x.kind), Some("cure"));
        to_town(&mut b, &w, &r, POTIONS, "cure pills low", t0);
        assert_eq!(b.mode, Mode::Hunting, "{:?}", b.events);
        assert!(!b.supply_parked);
        assert!(b.events.iter().any(|e| e.contains("hunting on") && e.contains("10 minutes")), "{:?}", b.events);
        // The potions reason is held: no trip for it again at once.
        let mut s = b.profile.town.clone();
        s.enabled = true;
        let rules = town::ItemRules { settings: &s, by_item: &b.profile.pickup.rules };
        let c = town::Ctx { w: &w, refs: &r, nav: None, s: &s, rules, now: t0 + Duration::from_secs(1) };
        assert_eq!(b.trip_reasons.due(&c), None);
    }

    #[test]
    fn a_walk_with_no_way_goes_to_town_once_then_parks() {
        let r = refs();
        let w = world(spot());
        let mut b = bot(spot());
        let t0 = Instant::now();
        assert!(walk_rescue(&mut b, &w, &r, "no walkable route", t0));
        assert!(matches!(b.mode, Mode::Recalling { revived: false, .. }) && b.scroll.is_some(), "{:?}", b.mode);
        assert_eq!(b.trips.trip.as_ref().map(|t| t.0), Some(TripCause::Stuck));
        assert!(b.events.iter().any(|e| e.contains("no way to the hunting spot from here (no walkable route)")), "{:?}", b.events);
        // Back out and stuck again soon after: no second scroll (the caller parks).
        b.mode = Mode::Hunting;
        b.scroll = None;
        b.trips.trip = None;
        assert!(!walk_rescue(&mut b, &w, &r, "no walkable route", t0 + RESCUE_AGAIN - Duration::from_secs(1)));
        assert_eq!(b.mode, Mode::Hunting);
        assert!(b.scroll.is_none());
        // Long after: rescued again.
        assert!(walk_rescue(&mut b, &w, &r, "no walkable route", t0 + RESCUE_AGAIN + Duration::from_secs(1)));
        // Inside a town: none.
        let mut b = bot(spot());
        assert!(!walk_rescue(&mut b, &world(hotan()), &r, "no walkable route", t0));
        assert_eq!(b.mode, Mode::Hunting);
        // No return scroll: none.
        let mut w = world(spot());
        w.bag.remove(&SLOT);
        let mut b = bot(spot());
        assert!(!walk_rescue(&mut b, &w, &r, "no walkable route", t0));
        assert_eq!(b.mode, Mode::Hunting);
    }

    #[test]
    fn short_of_potions_counts_drinks_only() {
        let r = refs();
        let w = world(spot());
        let hp = |low| town::Supply { kind: "hp", ref_id: HP, low, target: 200 };
        let cure = town::Supply { kind: "cure", ref_id: 58, low: 10, target: 100 };
        let mut s = town::TownSettings { enabled: true, supplies: vec![hp(5), cure], ..Default::default() };
        assert!(!town::short_of_potions(&s, &w, &r), "cure pills alone");
        s.supplies[0] = hp(15);
        assert!(town::short_of_potions(&s, &w, &r), "HP potions at their low mark");
        // A broke leveler buys none: never short (low_supply is off for it too).
        s.leveling = true;
        let mut poor = world(spot());
        poor.me.gold = town::LEVELING_POTION_GOLD - 1;
        assert!(!town::short_of_potions(&s, &poor, &r));
    }

    // ── 3.4 ──

    /// A trip begun at `t` from the spot, for `cause`.
    fn trip(cause: TripCause, t: Instant) -> (World, RefView, Bot) {
        let r = refs();
        let w = world(spot());
        let mut b = bot(spot());
        to_town(&mut b, &w, &r, cause, "a test trip", t);
        assert!(b.scroll.is_some());
        (w, r, b)
    }

    #[test]
    fn the_character_halts_then_reads() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(FULL, t0);
        let f = b.tick(&w, &r, None, t0 + Duration::from_millis(200));
        assert_eq!(f, vec![cmd::move_to(b.move_id, w.me.pos)]);
        assert_eq!(b.tick(&w, &r, None, t0 + Duration::from_millis(400)), vec![scroll_use()]);
        // Unanswered and HP low: a potion all the same.
        w.me.hp = 300;
        assert_eq!(b.tick(&w, &r, None, t0 + Duration::from_millis(600)), vec![cmd::use_item(20, TF_HP)]);
    }

    #[test]
    fn a_casting_character_is_halted_three_times_at_most() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(FULL, t0);
        w.combat.action_open = true;
        let mut t = t0;
        let f = run(&mut b, &w, &r, &mut t, 200, 50);
        assert_eq!(moves(&f), 3, "{f:?}");
        assert_eq!(uses(&f), 0);
        w.combat.action_open = false;
        assert_eq!(run(&mut b, &w, &r, &mut t, 200, 1), vec![scroll_use()]);
    }

    #[test]
    fn casting_past_thirty_seconds_puts_the_town_out_of_reach() {
        for (cause, parked) in [(FULL, false), (POTIONS, true)] {
            let t0 = Instant::now();
            let (mut w, r, mut b) = trip(cause, t0);
            w.combat.action_open = true;
            let mut t = t0;
            let f = run(&mut b, &w, &r, &mut t, 500, 58);
            assert!(matches!(b.mode, Mode::Recalling { .. }), "29 s: {:?}", b.events);
            let f2 = run(&mut b, &w, &r, &mut t, 500, 4);
            assert_eq!(uses(&f) + uses(&f2), 0);
            assert_eq!(matches!(b.mode, Mode::Parked(_)), parked, "{:?} {:?}", b.mode, b.events);
            if !parked {
                assert_eq!(b.mode, Mode::Hunting);
            }
            assert!(b.scroll.is_none());
            assert!(b.events.iter().any(|e| e.contains("a test trip") && e.contains("30 s")), "{:?}", b.events);
        }
    }

    #[test]
    fn three_refusals_then_out_of_reach() {
        // The world stamps answers with the real clock: the test's clock is behind it.
        let t0 = Instant::now() - Duration::from_secs(5);
        let (mut w, r, mut b) = trip(POTIONS, t0);
        let mut t = t0;
        run(&mut b, &w, &r, &mut t, 200, 1);
        assert_eq!(run(&mut b, &w, &r, &mut t, 200, 1), vec![scroll_use()]);
        for n in 2..=3 {
            w.apply(0xB5BD, &[2, 0x0F], &r);
            assert_eq!(run(&mut b, &w, &r, &mut t, 200, 1), vec![scroll_use()], "try {n}: {:?}", b.events);
        }
        w.apply(0xB5BD, &[2, 0x0F], &r);
        let f = run(&mut b, &w, &r, &mut t, 200, 5);
        assert_eq!(uses(&f), 0);
        assert!(matches!(b.mode, Mode::Parked(_)), "{:?}", b.events);
        let lines: Vec<&String> = b.events.iter().filter(|e| e.contains("refused (0x0f), try")).collect();
        assert_eq!(lines.len(), 3, "one line per refusal: {:?}", b.events);
        assert!(lines.iter().enumerate().all(|(i, l)| l.contains(&format!("try {} of 3", i + 1))), "{lines:?}");
        assert!(b.events.iter().any(|e| e.contains("a test trip") && e.contains("out of reach")), "{:?}", b.events);
    }

    #[test]
    fn an_unanswered_scroll_is_not_read_again_for_ten_seconds() {
        let t0 = Instant::now();
        let (w, r, mut b) = trip(FULL, t0);
        let mut t = t0;
        let f = run(&mut b, &w, &r, &mut t, 200, 2);
        assert_eq!(uses(&f), 1);
        let f = run(&mut b, &w, &r, &mut t, 200, 48);
        assert_eq!(uses(&f), 0, "9.6 s");
        let f = run(&mut b, &w, &r, &mut t, 200, 3);
        assert_eq!(uses(&f), 1, "{:?}", b.events);
    }

    #[test]
    fn accepted_but_nothing_seen_is_another_try_after_five_seconds() {
        let t0 = Instant::now() - Duration::from_secs(5);
        let (mut w, r, mut b) = trip(FULL, t0);
        let mut t = t0;
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 2)), 1);
        w.combat.item_reply = Some((Instant::now(), true, 0));
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 20)), 0, "4 s");
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 7)), 1);
    }

    #[test]
    fn a_smaller_stack_is_on_the_way_and_the_recall_point_is_where_it_was_read() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(FULL, t0);
        b.profile.leveling.on = true;
        let read_at = w.me.pos;
        let mut t = t0;
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 2)), 1);
        // The character is moved a little meanwhile: the recall point is where it read.
        w.me.pos.x += 30.0;
        w.bag.insert(SLOT, Slot { ref_id: RETURN, qty: 2, ..Default::default() });
        let f = run(&mut b, &w, &r, &mut t, 200, 100);
        assert_eq!(uses(&f), 0);
        assert!(matches!(b.mode, Mode::Recalling { revived: false, .. }), "{:?}", b.events);
        assert!(b.scroll.is_none());
        assert_eq!(b.profile.recall, Some(read_at));
    }

    #[test]
    fn the_cast_showing_is_the_same_and_without_an_open_use_saves_nothing() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(POTIONS, t0);
        b.profile.leveling.on = true;
        let read_at = w.me.pos;
        let mut t = t0;
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 2)), 1);
        w.combat.teleporting = true;
        run(&mut b, &w, &r, &mut t, 200, 1);
        assert_eq!(b.profile.recall, Some(read_at));
        // Through the cast the trip stays set; it is for potions.
        run(&mut b, &w, &r, &mut t, 200, 10);
        assert!(b.scroll.as_ref().is_some_and(|s| s.for_potions()));
        // Channel 11 off again with the stack smaller: no longer set, still on the way.
        w.combat.teleporting = false;
        w.bag.insert(SLOT, Slot { ref_id: RETURN, qty: 2, ..Default::default() });
        let f = run(&mut b, &w, &r, &mut t, 200, 1);
        assert_eq!(uses(&f), 0);
        assert!(b.scroll.is_none());
        assert!(matches!(b.mode, Mode::Recalling { revived: false, .. }));

        // A use judged failed (no answer in 10 s, the next read waiting for a cast): the cast
        // showing now is no use of this trip's, and nothing is saved.
        let (mut w, r, mut b) = trip(FULL, t0);
        b.profile.leveling.on = true;
        let mut t = t0;
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 2)), 1);
        w.combat.action_open = true;
        let f = run(&mut b, &w, &r, &mut t, 200, 55);
        assert_eq!(uses(&f), 0);
        assert!(b.events.iter().any(|e| e.contains("no answer in 10 s")), "{:?}", b.events);
        w.combat.teleporting = true;
        run(&mut b, &w, &r, &mut t, 200, 2);
        assert_eq!(b.profile.recall, None);

        // Channel 11 with no use of this trip sent: nothing saved.
        let (mut w, r, mut b) = trip(FULL, t0);
        b.profile.leveling.on = true;
        w.combat.teleporting = true;
        let mut t = t0;
        run(&mut b, &w, &r, &mut t, 200, 3);
        assert_eq!(b.profile.recall, None);
        assert!(b.scroll.is_some());
    }

    #[test]
    fn a_potion_trip_whose_stack_went_down_is_no_longer_a_potion_trip() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(POTIONS, t0);
        let mut t = t0;
        run(&mut b, &w, &r, &mut t, 200, 2);
        assert!(b.scroll.as_ref().is_some_and(|s| s.for_potions()));
        w.bag.insert(SLOT, Slot { ref_id: RETURN, qty: 2, ..Default::default() });
        run(&mut b, &w, &r, &mut t, 200, 1);
        assert!(b.scroll.is_none());
        assert!(matches!(b.mode, Mode::Recalling { revived: false, .. }));
        // A death now is an ordinary one.
        w.me.dead = true;
        w.me.hp = 0;
        run(&mut b, &w, &r, &mut t, 200, 1);
        assert!(!b.supply_revive);
    }

    #[test]
    fn a_landing_ends_the_trip() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(FULL, t0);
        let mut t = t0;
        run(&mut b, &w, &r, &mut t, 200, 2);
        w.combat.teleporting = true;
        run(&mut b, &w, &r, &mut t, 200, 5);
        assert!(b.scroll.is_some());
        // Landed in Hotan: a reset, alive; the round.
        w.combat.resets += 1;
        w.combat.teleporting = false;
        w.me.pos = hotan();
        t += Duration::from_millis(200);
        assert!(waits(&mut b, &w, t));
        assert!(b.scroll.is_none());
        assert_eq!(b.mode, Mode::Town);
        assert!(!b.revival_trip);
    }

    #[test]
    fn cast_over_and_may_revive() {
        let t = Instant::now();
        assert!(!cast_over(t, t + Duration::from_secs(89)));
        assert!(cast_over(t, t + Duration::from_secs(90)));
        // A start later than now (a real-clock stamp) is no panic.
        assert!(!cast_over(t + Duration::from_secs(5), t));
        assert!(may_revive(None, t));
        assert!(!may_revive(Some(t), t + Duration::from_secs(5)));
        assert!(may_revive(Some(t), t + Duration::from_secs(31)));
        assert!(!may_revive(Some(t + Duration::from_secs(5)), t));
    }

    // ── 3.6 ──

    #[test]
    fn landings_after_a_revive() {
        let t0 = Instant::now();
        // In Hotan with the round on: the round.
        let mut w = world(spot());
        let mut b = bot(spot());
        b.profile.town.enabled = true;
        w.me.dead = true;
        assert!(revive(&mut b, &w, t0).is_some());
        w.me.dead = false;
        w.combat.resets += 1;
        w.me.pos = hotan();
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(3)));
        assert_eq!(b.mode, Mode::Town);
        assert!(b.revival_trip);
        // The round off, far off: hunting and walking back.
        let mut w = world(spot());
        let mut b = bot(spot());
        assert!(revive(&mut b, &w, t0).is_some());
        w.combat.resets += 1;
        w.me.pos = hotan();
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(3)));
        assert_eq!(b.mode, Mode::Hunting);
        assert!(b.walk.is_some() && b.revival_trip, "{:?}", b.events);
    }

    #[test]
    fn a_return_scroll_landing_in_the_wild_parks() {
        let t0 = Instant::now();
        let (mut w, _, mut b) = trip(FULL, t0);
        w.combat.resets += 1;
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(10)));
        assert!(matches!(b.mode, Mode::Parked(_)), "{:?}", b.mode);
        assert!(b.events.iter().any(|e| e.contains("outside any known town")), "{:?}", b.events);
    }

    #[test]
    fn raised_by_a_member_without_a_reset_hunts_on() {
        let t0 = Instant::now();
        let mut w = world(spot());
        let mut b = bot(spot());
        w.me.dead = true;
        revive(&mut b, &w, t0);
        w.me.dead = false;
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(30)), "an alive character waits for the landing");
        assert!(!waits(&mut b, &w, t0 + Duration::from_secs(61)));
        assert_eq!(b.mode, Mode::Hunting);
        assert_eq!(b.events.iter().filter(|e| e.contains("party member")).count(), 1);
        assert!(!waits(&mut b, &w, t0 + Duration::from_secs(62)));
        assert_eq!(b.events.iter().filter(|e| e.contains("party member")).count(), 1, "said once");
    }

    #[test]
    fn reverse_landings() {
        let t0 = Instant::now();
        // Inside the radius: hunting, no walk; a regular leveler marks its arrival.
        let mut w = world(spot());
        let mut b = bot(spot());
        b.profile.leveling.on = true;
        b.profile.leveling.regular_from = 1;
        b.mode = Mode::Reversing { since: t0, resets: 0 };
        b.last_reverse = Some((2, None, None));
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(2)), "no reset yet");
        w.combat.resets = 1;
        w.combat.teleporting = true;
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(3)), "still teleporting");
        w.combat.teleporting = false;
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(4)));
        assert_eq!(b.mode, Mode::Hunting);
        assert!(b.walk.is_none());
        assert_eq!(b.last_reverse.and_then(|r| r.2), Some(t0 + Duration::from_secs(4)));
        assert!(b.recall_arrival.is_some());
        // Outside: the walk.
        let mut w = world(Pos { x: 2000.0, ..spot() });
        let mut b = bot(spot());
        b.mode = Mode::Reversing { since: t0, resets: 0 };
        w.combat.resets = 1;
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(4)));
        assert!(b.walk.is_some() && b.recall_arrival.is_none());
        // No reset in 90 s: taken as landed.
        let w = world(spot());
        let mut b = bot(spot());
        b.mode = Mode::Reversing { since: t0, resets: 0 };
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(89)));
        assert!(matches!(b.mode, Mode::Reversing { .. }));
        waits(&mut b, &w, t0 + Duration::from_secs(90));
        assert_eq!(b.mode, Mode::Hunting);
        // Dead while reversing: the death rules run (waits does not hold the tick).
        let mut w = world(spot());
        let mut b = bot(spot());
        b.mode = Mode::Reversing { since: t0, resets: 0 };
        w.me.dead = true;
        assert!(!waits(&mut b, &w, t0 + Duration::from_secs(1)));
        let r = refs();
        b.tick(&w, &r, None, t0 + Duration::from_secs(1));
        assert!(b.events.iter().any(|e| e.contains("dead: died")), "{:?}", b.events);
        assert_eq!(b.tick(&w, &r, None, t0 + Duration::from_secs(7)), vec![cmd::revive(1)]);
    }

    /// The status line raises the hunting-stopped alert (alerts.rs) as any park does.
    fn alerted(status: &str) -> bool {
        let s = Settings { webhook: Some("https://discord.com/api/webhooks/1/x".into()), ..Default::default() };
        let o = Obs { name: "TripUnitTest".into(), phase: "world".into(), bot: Some(status.into()), ..Default::default() };
        Monitor::default().check("a", "acc", false, &o, &s, Instant::now()).post.iter().any(|p| p.contains("stopped hunting"))
    }

    #[test]
    fn a_scroll_trip_that_never_lands() {
        let r = refs();
        for (cause, parked) in [(FULL, false), (POTIONS, true)] {
            let t0 = Instant::now();
            let (mut w, _, mut b) = trip(cause, t0);
            let mut t = t0;
            run(&mut b, &w, &r, &mut t, 200, 2);
            w.combat.teleporting = true;
            // The kept tick runs only `waits` while channel 11 is on.
            let mut t = t0 + Duration::from_secs(1);
            while t < t0 + Duration::from_secs(89) {
                t += Duration::from_secs(1);
                b.tick(&w, &r, None, t);
            }
            assert!(matches!(b.mode, Mode::Recalling { revived: false, .. }), "89 s: {:?}", b.events);
            b.tick(&w, &r, None, t0 + Duration::from_secs(91));
            if parked {
                let st = b.status(&w, &r);
                assert!(st.starts_with("parked (") && !st.starts_with("parked (inventory full"), "{st}");
                assert!(b.supply_parked);
                assert!(alerted(&st), "{st}");
            } else {
                assert_eq!(b.mode, Mode::Hunting, "{:?}", b.events);
                assert!(b.events.iter().any(|e| e.contains("10 minutes")), "{:?}", b.events);
            }
            assert!(b.events.iter().any(|e| e.contains("did not arrive")), "{:?}", b.events);
        }
    }

    #[test]
    fn no_landing_in_ninety_seconds_but_in_a_town_is_the_round() {
        let t0 = Instant::now();
        let (mut w, _, mut b) = trip(POTIONS, t0);
        w.me.pos = hotan();
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(91)));
        assert_eq!(b.mode, Mode::Town);
    }

    // ── 3.7 ──

    #[test]
    fn the_revive_is_sent_again_when_nothing_comes_of_it() {
        let r = refs();
        let mut w = world(spot());
        w.me.dead = true;
        w.me.hp = 0;
        let mut b = bot(spot());
        let t0 = Instant::now();
        b.tick(&w, &r, None, t0);
        let mut sent = vec![];
        let mut t = t0;
        while t < t0 + Duration::from_secs(40) {
            t += Duration::from_secs(1);
            if b.tick(&w, &r, None, t).contains(&cmd::revive(1)) {
                sent.push(t.duration_since(t0).as_secs());
            }
        }
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(sent[0] <= 7 && sent[1] - sent[0] >= 10 && sent[1] - sent[0] <= 30, "{sent:?}");
        // The resend keeps the first one's start.
        assert!(matches!(b.mode, Mode::Recalling { since, revived: true, .. } if since == t0 + Duration::from_secs(sent[0])), "{:?}", b.mode);
        assert_eq!(b.revive_sent, Some(t0 + Duration::from_secs(sent[1])));
        assert_eq!(b.events.iter().filter(|e| e.contains("revive at return point")).count(), 2);
    }

    // ── 3.8 ──

    fn home(at: Pos, center: Pos, radius: f32) -> (World, Bot) {
        let mut w = world(at);
        w.bag.clear();
        let mut b = bot(center);
        b.profile.radius = radius;
        b.profile.hp_pct = None;
        (w, b)
    }

    #[test]
    fn home_near_between_far() {
        let t = Instant::now();
        let c = spot();
        let (w, mut b) = home(Pos { x: c.x + 300.0, ..c }, c, 300.0);
        let f = home_step(&mut b, &w, None, t).expect("a move");
        let (_, p) = &f;
        let x = i16::from_le_bytes([p[8], p[9]]) as f32;
        assert!(x < c.x + 300.0, "toward the center: {f:?}");
        let (w, mut b) = home(Pos { x: c.x + 20.0, ..c }, c, 300.0);
        assert!(home_step(&mut b, &w, None, t).is_none());
        // Ten radii out: the whole walk, no straight move.
        let (w, mut b) = home(Pos { x: c.x + 3000.0, ..c }, c, 300.0);
        assert!(home_step(&mut b, &w, None, t).is_none());
        assert!(b.walk.is_some(), "{:?}", b.events);
        // A straight step is 400 at most.
        let (w, mut b) = home(Pos { x: c.x + 550.0, ..c }, c, 300.0);
        let (_, p) = home_step(&mut b, &w, None, t).expect("a move");
        let x = i16::from_le_bytes([p[8], p[9]]) as f32;
        assert!((x - (c.x + 150.0)).abs() < 1.5, "{x}");
        // walk_retry holds every move.
        let (w, mut b) = home(Pos { x: c.x + 300.0, ..c }, c, 300.0);
        b.walk_retry = Some(t + Duration::from_secs(5));
        assert!(home_step(&mut b, &w, None, t).is_none());
        assert!(home_step(&mut b, &w, None, t + Duration::from_secs(5)).is_some());
    }

    #[test]
    fn a_group_member_waits_at_its_own_point() {
        let t = Instant::now();
        let c = spot();
        let (mut w, mut b) = home(c, c, 300.0);
        b.profile.leveling.on = true;
        w.social.members = vec![
            crate::party::Member { id: 1, name: "TripUnitTest".into(), ..Default::default() },
            crate::party::Member { id: 2, name: "Other".into(), ..Default::default() },
        ];
        let anchor = b.anchor(&w);
        assert!(anchor.dist(&c).is_some_and(|d| d > 100.0), "{anchor:?}");
        assert!(home_step(&mut b, &w, None, t).is_some(), "at the center: to its point");
        w.me.pos = Pos { x: anchor.x + 20.0, ..anchor };
        let mut b2 = bot(c);
        b2.profile.radius = 300.0;
        b2.profile.leveling.on = true;
        assert!(home_step(&mut b2, &w, None, t).is_none());
        // 100 from its point: outside the quarter radius (75), though a lone hunter 100 from the
        // center would stay.
        w.me.pos = Pos { x: anchor.x + 100.0, ..anchor };
        let mut b3 = bot(c);
        b3.profile.radius = 300.0;
        b3.profile.leveling.on = true;
        assert!(home_step(&mut b3, &w, None, t).is_some());
        let (w, mut alone) = home(Pos { x: c.x + 100.0, ..c }, c, 300.0);
        assert!(home_step(&mut alone, &w, None, t).is_none());
    }

    #[test]
    fn moves_do_not_flood() {
        let t0 = Instant::now();
        let c = spot();
        let (mut w, mut b) = home(Pos { x: c.x + 650.0, ..c }, c, 300.0);
        assert!(home_step(&mut b, &w, None, t0).is_some());
        let first = b.move_id;
        // The same point a second later: not; 2.5 s: again.
        assert!(home_step(&mut b, &w, None, t0 + Duration::from_secs(1)).is_none());
        assert!(home_step(&mut b, &w, None, t0 + Duration::from_millis(2600)).is_some());
        assert_eq!(b.move_id, first + 1);
        // Moved on: a new straight step is still a straight step, 2.5 s apart (not 1.6 s).
        w.me.pos.x -= 300.0;
        assert!(home_step(&mut b, &w, None, t0 + Duration::from_millis(4200)).is_none());
        assert!(home_step(&mut b, &w, None, t0 + Duration::from_millis(5200)).is_some());
        assert_eq!(b.move_id, first + 2);
    }

    /// A collision window with a fixed route to wherever it is asked.
    struct Route(Vec<Pos>);

    impl Ground for Route {
        fn serial(&self) -> u64 {
            1
        }
        fn local(&self, p: &Pos) -> Option<(f32, f32)> {
            Some((p.x, p.z))
        }
        fn plan(&self, _from: &Pos, _to: &Pos, _arrival: f32, _avoid: &[crate::nav::Avoid], _max: usize) -> Option<Vec<Pos>> {
            Some(self.0.clone())
        }
        fn leg_point(&self, _from: &Pos, to: &Pos, _length: f32) -> Option<Pos> {
            Some(*to)
        }
        fn detour(&self, _from: &Pos, _goal: &Pos, _length: f32, _radius: f32) -> Option<Pos> {
            None
        }
    }

    fn sent_to(f: &Frame) -> (f32, f32) {
        (i16::from_le_bytes([f.1[8], f.1[9]]) as f32, i16::from_le_bytes([f.1[12], f.1[13]]) as f32)
    }

    #[test]
    fn routed_steps_follow_the_route_and_their_refusals_do_not_count() {
        let t0 = Instant::now();
        let c = spot();
        let (mut w, mut b) = home(Pos { x: c.x + 600.0, ..c }, c, 300.0);
        let route = Route(vec![Pos { x: c.x + 500.0, z: c.z + 100.0, ..c }, Pos { x: c.x + 300.0, z: c.z + 100.0, ..c }, c]);
        let f = home_step_on(&mut b, &w, Some(&route), t0).expect("a routed step");
        assert_eq!(sent_to(&f), (c.x + 500.0, c.z + 100.0), "the route's point, not a straight step");
        // The same route point a second later: not.
        assert!(home_step_on(&mut b, &w, Some(&route), t0 + Duration::from_secs(1)).is_none());
        // The character reached it: the next turn 1.6 s after the last move goes at once.
        w.me.pos = Pos { x: c.x + 500.0, z: c.z + 100.0, ..c };
        let f = home_step_on(&mut b, &w, Some(&route), t0 + Duration::from_millis(1600)).expect("the next turn");
        assert_eq!(sent_to(&f), (c.x + 300.0, c.z + 100.0));
        // Ten refused routed steps: neither logged nor counted, never parked.
        let mut t = t0 + Duration::from_millis(1600);
        for _ in 0..10 {
            w.combat.move_receipt = Some((b.move_id, false, "collision".into()));
            t += Duration::from_millis(2600);
            home_step_on(&mut b, &w, Some(&route), t);
        }
        assert!(!matches!(b.mode, Mode::Parked(_)));
        assert!(!b.events.iter().any(|e| e.contains("collision")), "{:?}", b.events);
        assert_eq!(b.trips.refused, 0);
    }

    #[test]
    fn a_new_turn_of_a_route_still_waits_a_moment() {
        let t0 = Instant::now();
        let c = spot();
        let (mut w, mut b) = home(Pos { x: c.x + 600.0, ..c }, c, 300.0);
        let route = Route(vec![Pos { x: c.x + 500.0, ..c }, Pos { x: c.x + 300.0, ..c }, c]);
        assert!(home_step_on(&mut b, &w, Some(&route), t0).is_some());
        w.me.pos = Pos { x: c.x + 500.0, ..c };
        assert!(home_step_on(&mut b, &w, Some(&route), t0 + Duration::from_millis(500)).is_none(), "0.5 s: too soon");
        assert!(home_step_on(&mut b, &w, Some(&route), t0 + Duration::from_millis(1000)).is_some());
    }

    #[test]
    fn halts_are_spaced_while_the_character_casts() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(FULL, t0);
        w.combat.action_open = true;
        let mut t = t0;
        let mut at = vec![];
        for _ in 0..50 {
            t += Duration::from_millis(200);
            if moves(&b.tick(&w, &r, None, t)) > 0 {
                at.push(t.duration_since(t0).as_millis());
            }
        }
        assert_eq!(at.len(), 3, "{at:?}");
        assert!(at.windows(2).all(|x| x[1] - x[0] >= 1500), "{at:?}");
    }

    #[test]
    fn no_scroll_while_an_item_use_is_open() {
        let t0 = Instant::now();
        let (mut w, r, mut b) = trip(FULL, t0);
        let mut t = t0;
        run(&mut b, &w, &r, &mut t, 200, 1);
        // A potion's use is unanswered.
        b.item_sent = Some(t);
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 10)), 0);
        w.combat.item_reply = Some((t, true, 0));
        assert_eq!(uses(&run(&mut b, &w, &r, &mut t, 200, 1)), 1);
    }

    #[test]
    fn a_reverse_landing_at_the_spot_marks_the_arrival_for_a_regular_leveler_only() {
        let t0 = Instant::now();
        for regular in [true, false] {
            let mut w = world(spot());
            let mut b = bot(spot());
            b.profile.leveling.on = true;
            b.profile.leveling.regular_from = if regular { 1 } else { 99 };
            b.mode = Mode::Reversing { since: t0, resets: 0 };
            w.combat.resets = 1;
            let at = t0 + Duration::from_secs(4);
            assert!(waits(&mut b, &w, at));
            if regular {
                assert_eq!(b.recall_arrival, Some((spot(), at)));
            } else {
                assert_eq!(b.recall_arrival, None);
            }
        }
    }

    #[test]
    fn a_refused_reverse_scroll_waits_the_ninety_seconds() {
        let t0 = Instant::now();
        let mut w = world(Pos { x: 3000.0, ..spot() });
        let mut b = bot(spot());
        b.mode = Mode::Reversing { since: t0, resets: 0 };
        // A refusal shows (it names no item: it may be a potion's).
        w.combat.item_reply = Some((t0 + Duration::from_millis(300), false, 0x5d));
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(1)));
        assert!(waits(&mut b, &w, t0 + Duration::from_secs(89)));
        assert!(matches!(b.mode, Mode::Reversing { .. }) && b.walk.is_none());
        waits(&mut b, &w, t0 + Duration::from_secs(90));
        assert_eq!(b.mode, Mode::Hunting);
        assert!(b.walk.is_some());
    }

    /// In Hotan with a reverse scroll in slot 22, the spot in a dungeon no walk leads to.
    fn reversing(t0: Instant) -> (World, RefView, Bot) {
        const TF_REVERSE: u32 = 0x19EC;
        let mut r = refs();
        r.local.items.insert(3795, ItemRef { type_flags: TF_REVERSE, name: "Reverse Return Scroll".into(), codename: "".into(), params: [0; 4], fields: Default::default() });
        let mut w = world(hotan());
        w.bag.insert(22, Slot { ref_id: 3795, qty: 5, ..Default::default() });
        let mut b = bot(Pos { region: 32772, x: 0.0, y: 0.0, z: 0.0 });
        b.mode = Mode::Reversing { since: t0, resets: 0 };
        b.last_reverse = Some((3, None, None));
        (w, r, b)
    }

    #[test]
    fn a_reverse_scroll_refused_for_its_delay_is_used_again_until_it_lands() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let (mut w, r, mut b) = reversing(t0);
        let again = cmd::use_reverse(22, 0x19EC, 3);
        w.combat.item_reply = Some((t0 + Duration::from_millis(200), false, REUSE_DELAY));
        assert!(b.tick(&w, &r, None, at(9)).is_empty());
        assert_eq!(b.tick(&w, &r, None, at(10)), vec![again.clone()], "the same choice again");
        assert!(b.tick(&w, &r, None, at(11)).is_empty(), "one use at a time");
        w.combat.item_reply = Some((at(10), false, REUSE_DELAY));
        assert_eq!(b.tick(&w, &r, None, at(20)), vec![again]);
        assert_eq!(b.events.iter().filter(|e| e.contains("trying again")).count(), 1, "said once");
        // Accepted: nothing more is sent, and the landing ends it.
        w.combat.item_reply = Some((at(20), true, 0));
        assert!(b.tick(&w, &r, None, at(32)).is_empty());
        w.me.pos = b.center;
        w.combat.resets = 1;
        assert!(waits(&mut b, &w, at(33)));
        assert_eq!(b.mode, Mode::Hunting);
    }

    #[test]
    fn no_landing_before_a_dungeon_spot_tries_again_and_parks_only_after_the_window() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let (w, r, mut b) = reversing(t0);
        assert!(reverse_again(&mut b, &w, &r, at(89)).is_none());
        for s in [90, 180, 270] {
            assert!(reverse_again(&mut b, &w, &r, at(s)).is_some(), "{s}");
        }
        assert!(reverse_again(&mut b, &w, &r, at(360)).is_none());
        assert!(waits(&mut b, &w, at(360)));
        assert!(matches!(b.mode, Mode::Parked(_)));
        // A later scroll has its own window.
        b.mode = Mode::Reversing { since: at(400), resets: 0 };
        assert!(reverse_again(&mut b, &w, &r, at(490)).is_some());
        // No scroll left, dead or landing: nothing is sent.
        let (mut w, r, mut b) = reversing(t0);
        w.combat.resets = 1;
        assert!(reverse_again(&mut b, &w, &r, at(95)).is_none());
        w.combat.resets = 0;
        w.me.dead = true;
        assert!(reverse_again(&mut b, &w, &r, at(95)).is_none());
        w.me.dead = false;
        w.bag.remove(&22);
        assert!(reverse_again(&mut b, &w, &r, at(95)).is_none());
    }

    #[test]
    fn a_failed_move_or_gold_trip_clears_its_flags() {
        let t0 = Instant::now();
        for cause in [TripCause::Move, TripCause::Gold] {
            let (mut w, r, mut b) = trip(cause, t0);
            b.town_move = Some(crate::bot::TownMove { target: "KT".into(), phase: crate::bot::MovePhase::Recall });
            b.deposit_asked = true;
            b.deposit_trip = true;
            w.combat.action_open = true;
            let mut t = t0;
            run(&mut b, &w, &r, &mut t, 500, 62);
            assert_eq!(b.mode, Mode::Hunting, "{:?}", b.events);
            match cause {
                TripCause::Move => {
                    assert!(b.town_move.is_none());
                    assert!(b.move_failed.contains_key("KT"));
                }
                _ => assert!(!b.deposit_asked && !b.deposit_trip),
            }
        }
    }

    #[test]
    fn a_trip_or_a_revive_does_not_keep_a_walk() {
        let t0 = Instant::now();
        let r = refs();
        let w = world(spot());
        let mut b = bot(Pos { x: 3000.0, ..spot() });
        b.walk = Some(Walk::start(b.center, &w.me.pos, "the hunting spot", t0).unwrap());
        to_town(&mut b, &w, &r, FULL, "full", t0);
        assert!(b.scroll.is_some() && b.walk.is_none());
        let mut w = world(spot());
        w.me.dead = true;
        let mut b = bot(Pos { x: 3000.0, ..spot() });
        b.walk = Some(Walk::start(b.center, &w.me.pos, "the hunting spot", t0).unwrap());
        assert!(revive(&mut b, &w, t0).is_some());
        assert!(b.walk.is_none());
        w.me.dead = true;
        b.walk = Some(Walk::start(b.center, &w.me.pos, "the hunting spot", t0).unwrap());
        assert!(revive(&mut b, &w, t0 + Duration::from_secs(25)).is_some(), "sent again");
        assert!(b.walk.is_none());
    }

    #[test]
    fn a_refused_move_that_is_not_a_step_back_does_not_count() {
        let t0 = Instant::now();
        let c = spot();
        let (mut w, mut b) = home(Pos { x: c.x + 300.0, ..c }, c, 300.0);
        home_step(&mut b, &w, None, t0);
        // A later move of someone else's (a town walk, a weapon-cycle halt) refused.
        w.combat.move_receipt = Some((b.move_id + 5, false, "collision".into()));
        home_step(&mut b, &w, None, t0 + Duration::from_millis(200));
        // And one from before any step back.
        w.combat.move_receipt = Some((0, false, "collision".into()));
        home_step(&mut b, &w, None, t0 + Duration::from_millis(400));
        assert_eq!(b.trips.refused, 0);
        assert!(!b.events.iter().any(|e| e.contains("collision")));
    }

    #[test]
    fn a_place_that_cannot_be_compared_stands() {
        let t0 = Instant::now();
        let c = spot();
        // A dungeon region (bit 15): no distance to the outdoor center.
        let (w, mut b) = home(Pos { region: 0x8001, x: 10.0, y: 0.0, z: 10.0 }, c, 300.0);
        for s in 0..20 {
            assert!(home_step(&mut b, &w, None, t0 + Duration::from_secs(s)).is_none());
        }
        assert!(b.walk.is_none() && b.travel.is_none());
        assert_eq!(b.mode, Mode::Hunting);
    }

    /// Every straight step refused with `why`, ticks every 200 ms for `secs`.
    fn refused(why: &str, secs: u64) -> (Bot, u32) {
        let c = spot();
        let (mut w, mut b) = home(Pos { x: c.x + 300.0, ..c }, c, 300.0);
        let mut t = Instant::now();
        let mut n = 0;
        for _ in 0..secs * 5 {
            t += Duration::from_millis(200);
            if home_step(&mut b, &w, None, t).is_some() {
                n += 1;
                w.combat.move_receipt = Some((b.move_id, false, why.into()));
            }
            if matches!(b.mode, Mode::Parked(_)) {
                break;
            }
        }
        (b, n)
    }

    #[test]
    fn refused_steps_park_after_three_but_attack_locks_never() {
        let (b, n) = refused("collision", 12);
        assert!(matches!(b.mode, Mode::Parked(_)), "{:?}", b.events);
        assert_eq!(n, 3);
        assert_eq!(b.events.iter().filter(|e| e.contains("refused: collision")).count(), 3, "{:?}", b.events);
        let (b, n) = refused("attackLocked", 60);
        assert!(!matches!(b.mode, Mode::Parked(_)));
        assert!(n > 10);
    }

    #[test]
    fn a_refusal_counts_once_however_long_it_stays() {
        let c = spot();
        let (mut w, mut b) = home(Pos { x: c.x + 300.0, ..c }, c, 300.0);
        let t = Instant::now();
        home_step(&mut b, &w, None, t);
        w.combat.move_receipt = Some((b.move_id, false, "collision".into()));
        for i in 1..=10 {
            home_step(&mut b, &w, None, t + Duration::from_millis(200 * i));
        }
        assert_eq!(b.trips.refused, 1);
        assert_eq!(b.events.iter().filter(|e| e.contains("collision")).count(), 1);
        // Arriving forgets the count.
        w.me.pos = c;
        home_step(&mut b, &w, None, t + Duration::from_secs(5));
        assert_eq!(b.trips.refused, 0);
    }
}
