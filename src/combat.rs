//! Fighting: the target, the rotation and the basic attack, the imbue, buff upkeep, and skills held
//! back after the game refused them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    bot::{class_of, Bot, CLASS_ROTATION},
    cmd::{self, Frame},
    gear,
    refs::{RefView, SkillRef},
    world::{cooldown_key, Entity, Kind, World},
};

/// A skill refused "not ready" (0x3005) waits this long before it is pressed again.
pub(crate) const NOT_READY_HOLD: Duration = Duration::from_millis(500);

// ── presses and their answers ──────────────────────────────────────────────

/// A press is judged unanswered no earlier than this (nixxane's): sooner the answer may be on its way.
const JUDGE_AFTER: Duration = Duration::from_millis(700);
/// Silence is judged no later than this: a press older than this unanswered is dropped without a
/// verdict (a skill with a long action time pressed from afar is still running up to its target).
/// Until it is answered or judged, the press is awaited and nothing else is sent in the fight.
const JUDGE_UNTIL: Duration = Duration::from_millis(1500);
/// A refusal stamped later than this after the press is not its answer: the server answers within
/// the round trip, well under a second; 3 s leaves room for a slow link (writer chooses).
const ANSWER_MAX: Duration = Duration::from_secs(3);
/// The hold of a refused pair (or of a skill as a whole): HOLD_FIRST after the first failure,
/// doubling with each further one up to HOLD_MAX (3, 6, 12, 24, 48 s). Writer chooses: a few
/// seconds first, so a refusal for range or sight line costs little; under a minute at most, so a
/// skill the game keeps refusing is tried now and then but never lost for the session.
const HOLD_FIRST: Duration = Duration::from_secs(3);
const HOLD_MAX: Duration = Duration::from_secs(48);
/// 0x0C, the buff is on and cannot be replaced: left alone this long on every target (nixxane's).
const ALREADY_ON_HOLD: Duration = Duration::from_secs(60);
/// Silences of one skill in a row before it is held back like a refusal (one proves nothing).
const SILENCES: u32 = 2;
/// A failing pair is forgotten (its growing wait starts again) only after this long without a new
/// failure; the clean-up runs every CLEAN_EVERY. Writer chooses: much longer than HOLD_MAX, so a
/// pair that still fails keeps its wait.
const FORGET: Duration = Duration::from_secs(600);
const CLEAN_EVERY: Duration = Duration::from_secs(60);

// ── targets ────────────────────────────────────────────────────────────────

/// A monster that hit the character this recently is an attacker (as the kept code elsewhere).
const ATTACKER_WINDOW: Duration = Duration::from_secs(6);
/// An attacker may be taken up to this many times `chase` away (writer chooses: a modest allowance,
/// as an attacker that is hitting comes to the character anyway).
const ATTACKER_REACH: f32 = 1.5;
/// Kill-steal avoidance looks back this far (writer chooses within 5-15 s).
const KS_WINDOW: Duration = Duration::from_secs(10);
/// A target that cannot be damaged (or reached: one behind a wall never loses HP either) is left
/// alone LEFT_ALONE the first time, doubling each time the same monster is given up on again, up to
/// LEFT_ALONE_MAX. Writer chooses: a minute first (a monster only briefly out of reach soon comes
/// back); long at most, as a monster stuck behind a wall stays there, and a crowd of characters
/// otherwise takes a handful of them in turn forever (60 s ran out before the round of them did).
const LEFT_ALONE: Duration = Duration::from_secs(60);
const LEFT_ALONE_MAX: Duration = Duration::from_secs(20 * 60);
/// A pickup begins only with nothing hitting the character this long (as walks in the kept code).
const LOOT_QUIET: Duration = Duration::from_secs(5);

// ── basic attack, imbue, buffs ─────────────────────────────────────────────

/// The basic attack repeats by itself: it is sent again only when no own hit on the target came in
/// for longer than a weapon swing (2 s, the low end of SPEC's 2-3 s: a longer wait cost a
/// single-skill character 7-10% of its kills, and a lost one needs no longer resend) ...
const SWING: Duration = Duration::from_secs(2);
/// ... and not within the time the server needs to start it (writer chooses within 1-3 s).
const BASIC_START: Duration = Duration::from_secs(2);
/// The imbue is renewed this long before its end (writer chooses within 0.25-0.8 s: late enough for
/// its cooldown, which runs as long as the effect, to be over; early enough for two ticks).
const IMBUE_DUE: Duration = Duration::from_millis(600);
/// After sending the imbue, no other before this (more than a server answer, 1-2 s).
const IMBUE_WAIT: Duration = Duration::from_secs(2);
/// Buffs wait this long after the last buff cast or weapon cycle, for the effect to show (writer
/// chooses within 1-3 s).
const BUFF_SPACING: Duration = Duration::from_millis(1500);
/// A buff cast but never seen on the character waits this long from its own last cast (writer
/// chooses within 10-30 s: some effects never show to the client, and must not be cast on a loop).
const BUFF_UNSEEN: Duration = Duration::from_secs(20);
/// An accepted cast of a buff later than this after the bot's own record of it is another cast
/// (a weapon cycle's).
const BUFF_OTHER_CAST: Duration = Duration::from_secs(1);

/// A skill (or a skill on one target) held back: until when, failures counted, the last failure.
#[derive(Clone, Copy, Debug)]
struct Hold {
    until: Instant,
    fails: u32,
    last: Instant,
}

/// A buff cast by the bot (or seen accepted): when, the effect tokens of its group already on then,
/// and whether a new one has shown since.
#[derive(Clone, Debug)]
struct BuffCast {
    at: Instant,
    before: Vec<u32>,
    seen: bool,
}

/// What fighting remembers: the target's state, targets left alone, refused skills, buffs and the
/// imbue as last cast.
#[derive(Default)]
pub(crate) struct CombatState {
    /// Skills held back as a whole, and on one target (skill, target).
    whole: HashMap<u32, Hold>,
    pairs: HashMap<(u32, u32), Hold>,
    /// "Not ready" (0x05): no failure, a short wait.
    not_ready: HashMap<u32, Instant>,
    /// Silent presses in a row per skill.
    silent: HashMap<u32, u32>,
    /// The press (its time) whose fate is known, and the refusal (its stamp) already used.
    judged: Option<Instant>,
    refusal_used: Option<Instant>,
    /// The target's HP watch: target, HP last seen, since when unchanged.
    watch: Option<(u32, Option<u32>, Instant)>,
    /// Targets that could not be damaged: left alone until, give-ups counted.
    left_alone: HashMap<u32, Hold>,
    /// The last basic attack: target, when.
    basic: Option<(u32, Instant)>,
    /// The last imbue sent.
    imbue_sent: Option<Instant>,
    /// The profile's buffs by profile id.
    buff_casts: HashMap<u32, BuffCast>,
    last_clean: Option<Instant>,
}

impl CombatState {
    /// Old entries go; a pair that failed within FORGET keeps its count.
    fn clean(&mut self, now: Instant) {
        if self.last_clean.is_some_and(|t| now.saturating_duration_since(t) < CLEAN_EVERY) {
            return;
        }
        self.last_clean = Some(now);
        let stale = |h: &Hold| now >= h.until && now.saturating_duration_since(h.last) >= FORGET;
        self.whole.retain(|_, h| !stale(h));
        self.pairs.retain(|_, h| !stale(h));
        self.not_ready.retain(|_, t| now < *t);
        // A monster given up on keeps its count FORGET past its wait, so a second give-up doubles.
        self.left_alone.retain(|_, h| now < h.until + FORGET);
    }

    /// The skill worked: every hold and count against it goes, on every target.
    fn forgive(&mut self, skill: u32) {
        self.whole.remove(&skill);
        self.pairs.retain(|(s, _), _| *s != skill);
        self.not_ready.remove(&skill);
        self.silent.remove(&skill);
    }

    /// Mark a cast refusal at `at` as handled outside `CombatState` (e.g. a refused raise).
    pub(crate) fn consume_refusal(&mut self, at: Instant) {
        self.refusal_used = Some(at);
    }
}

fn hold_for(fails: u32) -> Duration {
    let d = HOLD_FIRST.saturating_mul(1u32 << fails.saturating_sub(1).min(16));
    d.min(HOLD_MAX)
}

/// Hold `skill` back after a failure: on `target`, or as a whole (0). `why`: the code or "no answer".
fn fail(bot: &mut Bot, skill: u32, target: u32, why: String, now: Instant) {
    let map_hold = |h: Option<&Hold>| -> Hold {
        let fails = match h {
            Some(h) if now.saturating_duration_since(h.last) < FORGET => h.fails + 1,
            _ => 1,
        };
        Hold { until: now + hold_for(fails), fails, last: now }
    };
    let h = if target == 0 {
        let h = map_hold(bot.combat.whole.get(&skill));
        bot.combat.whole.insert(skill, h);
        h
    } else {
        let h = map_hold(bot.combat.pairs.get(&(skill, target)));
        bot.combat.pairs.insert((skill, target), h);
        h
    };
    let secs = h.until.saturating_duration_since(now).as_secs();
    bot.event(format!("skill {skill} held back for {secs} s{} ({why})", if target != 0 { " for this target" } else { "" }));
}

/// A skill is held back: on this target, or (None) as a whole.
pub(crate) fn held_back(bot: &Bot, skill: u32, target: Option<u32>, now: Instant) -> bool {
    let c = &bot.combat;
    c.whole.get(&skill).is_some_and(|h| now < h.until)
        || c.not_ready.get(&skill).is_some_and(|t| now < *t)
        || target.filter(|g| *g != 0).is_some_and(|g| c.pairs.get(&(skill, g)).is_some_and(|h| now < h.until))
}

/// A living monster hit the character within `window`.
pub(crate) fn being_hit(w: &World, now: Instant, window: Duration) -> bool {
    w.combat.attackers.iter().any(|(g, t)| now.saturating_duration_since(*t) <= window && w.ents.get(g).is_some_and(|e| e.kind == Kind::Monster && !e.dead))
}

/// Look at what became of the last press (`Bot::last_skill`): accepted, refused ("not ready" is only
/// a short hold, NOT_READY_HOLD) or unanswered.
pub(crate) fn after_press(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) {
    bot.combat.clean(now);
    watch_buffs(bot, w, refs, now);
    let Some((t, skill, target)) = bot.last_skill else { return };
    if bot.combat.judged == Some(t) {
        return;
    }
    let c = &w.combat;
    // Accepted is by the skill's id only: a hit (of the basic attack, or a later stage of an
    // earlier cast) proves nothing about this press.
    let accepted = c.last_cast_accept.filter(|(a, id)| *a >= t && *id == skill).map(|(a, _)| a);
    let refused = c
        .last_cast_refusal
        .filter(|(r, _)| *r >= t && r.saturating_duration_since(t) <= ANSWER_MAX && bot.combat.refusal_used != Some(*r));
    match (accepted, refused) {
        (Some(a), Some((r, _))) if a >= r => {
            bot.combat.judged = Some(t);
            bot.combat.forgive(skill);
        }
        (Some(_), None) => {
            bot.combat.judged = Some(t);
            bot.combat.forgive(skill);
        }
        (_, Some((r, code))) => {
            bot.combat.judged = Some(t);
            bot.combat.refusal_used = Some(r);
            bot.combat.silent.remove(&skill);
            // A refusal of a party buff belongs to that member: the others are not held up.
            let party = bot.party_buff_press.filter(|(pt, _, _)| *pt == t);
            if let Some((_, gid, key)) = party {
                bot.support_buffs.refused(gid, key);
            }
            match code {
                0x0C if party.is_some() => {
                    let (gid, key) = party.map(|(_, g, k)| (g, k)).unwrap_or((0, 0));
                    let mut tokens: Vec<u32> = w.buffs_of(gid).map(|b| b.keys().copied().collect()).unwrap_or_default();
                    tokens.sort_unstable();
                    bot.support_buffs.refused_stacking(gid, key, now, tokens);
                    let who = if gid == w.me.gid { "myself".to_string() } else { w.ents.get(&gid).and_then(|e| e.name.as_deref()).unwrap_or("a member").to_string() };
                    let name = refs.skill(skill).map(|s| s.name.to_string()).unwrap_or_else(|| format!("skill {skill}"));
                    bot.event(format!("party buff: {name} left alone for {who} (0x0c: their buffs do not stack with it) until their buffs change"));
                }
                0x05 => {
                    bot.combat.not_ready.insert(skill, now + NOT_READY_HOLD);
                }
                gear::WRONG_WEAPON => {
                    let why = gear::wrong_weapon_text(w, refs, refs.skill(skill));
                    bot.event(format!("skill {skill} refused: {why}"));
                    fail(bot, skill, target, format!("{code:#04x}"), now);
                }
                0x0C => {
                    let h = bot.combat.whole.get(&skill).copied();
                    bot.combat.whole.insert(skill, Hold { until: now + ALREADY_ON_HOLD, fails: h.map(|h| h.fails).unwrap_or(0), last: h.map(|h| h.last).unwrap_or(now) });
                    bot.event(format!("skill {skill} held back for {} s (0x0c: already on)", ALREADY_ON_HOLD.as_secs()));
                }
                _ => fail(bot, skill, target, format!("{code:#04x}"), now),
            }
        }
        (None, None) => {
            let age = now.saturating_duration_since(t);
            // Its target died or left before an answer: nothing to judge.
            if target_gone(w, target) {
                bot.combat.judged = Some(t);
                return;
            }
            if age < JUDGE_AFTER {
                return;
            }
            if age > JUDGE_UNTIL {
                bot.combat.judged = Some(t);
                return;
            }
            // Waiting for its own cast: nothing can be said yet.
            if bot.busy_until.is_some_and(|b| now < b) {
                return;
            }
            bot.combat.judged = Some(t);
            if w.combat.ready_at.get(&cooldown_key(refs, skill)).is_some_and(|r| now < *r) {
                // Its cooldown runs: it was cast.
                bot.combat.silent.remove(&skill);
                return;
            }
            let n = bot.combat.silent.entry(skill).or_default();
            *n += 1;
            if *n >= SILENCES {
                bot.combat.silent.remove(&skill);
                fail(bot, skill, target, "no answer".into(), now);
            }
        }
    }
}

fn target_gone(w: &World, target: u32) -> bool {
    target != 0 && target != w.me.gid && w.ents.get(&target).is_none_or(|e| e.dead)
}

/// The last press is only awaited (no answer, not judged, its target still there): nothing else is
/// sent in the fight meanwhile, so a basic attack or another press does not replace its run-up and
/// a refusal is not blamed on the wrong skill. The imbue runs beside other casts and holds nothing.
pub(crate) fn awaited(bot: &Bot, w: &World, now: Instant) -> bool {
    bot.last_skill.is_some_and(|(t, _, g)| {
        bot.combat.judged != Some(t) && bot.combat.imbue_sent != Some(t) && now.saturating_duration_since(t) <= JUDGE_UNTIL && !target_gone(w, g)
    })
}

fn mp_enough(w: &World, sk: &SkillRef) -> bool {
    let cost = sk.mp as u64 + w.me.max_mp as u64 * sk.mp_percent as u64 / 100;
    w.me.mp as u64 >= cost
}

fn off_cooldown(w: &World, refs: &RefView, id: u32, now: Instant) -> bool {
    w.combat.ready_at.get(&cooldown_key(refs, id)).is_none_or(|r| now >= *r)
}

/// A profile entry that can be pressed (learned, not ground, off cooldown, MP enough): the learned
/// id and its reference.
pub(crate) fn pressable<'a>(bot: &Bot, w: &World, refs: &'a RefView, id: u32, group: u32, ground_counts: bool, now: Instant) -> Option<(u32, &'a SkillRef)> {
    let lid = bot.learned(w, refs, id, group)?;
    let sk = refs.skill(lid)?;
    if (ground_counts && sk.ground) || !off_cooldown(w, refs, lid, now) || !mp_enough(w, sk) {
        return None;
    }
    Some((lid, sk))
}

/// The effects of a group on the character: (any without an end, the latest end, their tokens).
fn group_on(w: &World, refs: &RefView, id: u32, group: u32) -> (bool, Option<Instant>, Vec<u32>) {
    let mut endless = false;
    let mut end: Option<Instant> = None;
    let mut tokens = vec![];
    for (token, (sk, until)) in &w.combat.buffs {
        let same = if group == 0 { *sk == id } else { refs.skill(*sk).is_some_and(|s| s.group == group) || *sk == id };
        if !same {
            continue;
        }
        tokens.push(*token);
        match until {
            None => endless = true,
            Some(u) => end = Some(end.map_or(*u, |e| e.max(*u))),
        }
    }
    (endless, end, tokens)
}

/// A profile entry's group; one given as 0 is the reference's, so any level of it counts.
fn group_of(refs: &RefView, learned: u32, group: u32) -> u32 {
    if group != 0 {
        group
    } else {
        refs.skill(learned).map(|s| s.group).unwrap_or(0)
    }
}

/// The profile's imbue, when it is due.
pub(crate) fn imbue(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
    let (id, group) = bot.profile.imbue?;
    let (lid, _) = pressable(bot, w, refs, id, group, false, now)?;
    let group = group_of(refs, lid, group);
    if held_back(bot, lid, None, now) || bot.combat.imbue_sent.is_some_and(|t| now.saturating_duration_since(t) < IMBUE_WAIT) {
        return None;
    }
    let (endless, end, _) = group_on(w, refs, lid, group);
    let due = !endless && end.is_none_or(|e| e.saturating_duration_since(now) <= IMBUE_DUE);
    if !due {
        return None;
    }
    // A press beside any cast: it counts for castGapMs and is judged, but leaves the busy time alone.
    bot.combat.imbue_sent = Some(now);
    bot.last_press = Some(now);
    bot.last_skill = Some((now, lid, 0));
    Some(cmd::skill(lid, None))
}

/// What buff upkeep comes to.
pub(crate) enum Buffs {
    /// Too early for any.
    Wait,
    Cast(Frame),
    /// None to cast with the worn weapon; those that need another: (skill, weapon kinds).
    OtherWeapon(Vec<(u32, Vec<u8>)>),
}

/// Which of the profile's buffs showed since their last cast; a cast the bot did not make itself
/// (a weapon cycle's, seen as an accept) counts from then. Run on every free tick, so an effect
/// that shows and ends while buffs wait is not missed.
fn watch_buffs(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) {
    for (id, group, _) in bot.profile.buffs.clone() {
        let Some(lid) = bot.learned(w, refs, id, group) else { continue };
        let group = group_of(refs, lid, group);
        let (_, _, tokens) = group_on(w, refs, lid, group);
        if let Some((at, acc)) = w.combat.last_cast_accept {
            let same = acc == lid || refs.skill(acc).is_some_and(|s| group != 0 && s.group == group);
            if same && at <= now && bot.combat.buff_casts.get(&id).is_none_or(|c| at > c.at + BUFF_OTHER_CAST) {
                bot.combat.buff_casts.insert(id, BuffCast { at, before: tokens.clone(), seen: false });
            }
        }
        if let Some(c) = bot.combat.buff_casts.get_mut(&id) {
            if !c.seen && tokens.iter().any(|t| !c.before.contains(t)) {
                c.seen = true;
            }
        }
    }
}

/// The profile's buffs: the next one due (`gear::mismatch` and `gear::needs` tell which need another
/// weapon; those only with the profile's buff swap on).
pub(crate) fn buffs(bot: &mut Bot, w: &World, refs: &RefView, now: Instant) -> Buffs {
    watch_buffs(bot, w, refs, now);
    if bot.last_buff.is_some_and(|t| now.saturating_duration_since(t) < BUFF_SPACING) || awaited(bot, w, now) {
        return Buffs::Wait;
    }
    let list = bot.profile.buffs.clone();
    let mut other = vec![];
    for (id, group, refresh) in list {
        let Some(lid) = bot.learned(w, refs, id, group) else { continue };
        let Some(sk) = refs.skill(lid) else { continue };
        let group = group_of(refs, lid, group);
        if sk.ground {
            continue;
        }
        if gear::needs_other(sk) {
            bot.note_unswappable(refs, lid);
        }
        let (endless, end, tokens) = group_on(w, refs, lid, group);
        let wanted = !endless && end.is_none_or(|e| e.saturating_duration_since(now) <= Duration::from_secs(refresh));
        if !wanted {
            continue;
        }
        if bot.combat.buff_casts.get(&id).is_some_and(|c| !c.seen && now.saturating_duration_since(c.at) < BUFF_UNSEEN) {
            continue;
        }
        let ready = off_cooldown(w, refs, lid, now);
        if gear::mismatch(w, refs, sk) {
            if bot.profile.buff_swap && ready {
                if let Some(kinds) = gear::needs(sk) {
                    other.push((lid, kinds));
                }
            }
            continue;
        }
        if !ready || !mp_enough(w, sk) || held_back(bot, lid, None, now) {
            continue;
        }
        let target = sk.target_required.then_some(w.me.gid);
        let (action, name) = (sk.action_ms, sk.name.to_string());
        // Recorded without a target, so that a refusal holds the buff back as a whole.
        bot.press(lid, 0, action, now);
        bot.last_buff = Some(now);
        bot.combat.buff_casts.insert(id, BuffCast { at: now, before: tokens, seen: false });
        bot.note(now, format!("buff {lid} {name}"));
        return Buffs::Cast(cmd::skill(lid, target));
    }
    Buffs::OtherWeapon(other)
}

/// What fighting wants of the tick.
pub(crate) enum Fight {
    /// The tick is used up, with these commands (maybe none).
    Busy(Vec<Frame>),
    /// There is nothing to fight.
    Idle,
}

/// The character's own looting (`Bot::looter`), the target (`Bot::target`) and the attack on it.
/// `carried`: a carried member loots nothing, and lets go of a target that is not hitting it, which
/// ends the tick.
pub(crate) fn fight(bot: &mut Bot, w: &World, refs: &RefView, carried: bool, now: Instant) -> Fight {
    if let Some(g) = bot.target {
        let state = match w.ents.get(&g) {
            None => Some("gone"),
            Some(e) if e.dead => Some("dead"),
            _ => None,
        };
        if let Some(s) = state {
            bot.note(now, format!("target {g:#x} {s}: dropped"));
            bot.target = None;
            bot.combat.watch = None;
        }
    }
    if let Some(f) = loot(bot, w, refs, carried, now) {
        return Fight::Busy(f);
    }
    if carried {
        if let Some(g) = bot.target.filter(|g| !hitting(w, *g, now)) {
            bot.note(now, format!("carried: target {g:#x} is not hitting; let go"));
            bot.target = None;
            bot.combat.watch = None;
            return Fight::Busy(vec![]);
        }
    }
    let Some(g) = pick_target(bot, w, refs, carried, now) else {
        // A carried member is here only while hit: one it may not take ends the tick, no walk home.
        return if carried { Fight::Busy(vec![]) } else { Fight::Idle };
    };
    Fight::Busy(attack(bot, w, refs, g, now))
}

/// Pickups around the fight: Some (frames, maybe none) when the tick is used up.
fn loot(bot: &mut Bot, w: &World, refs: &RefView, carried: bool, now: Instant) -> Option<Vec<Frame>> {
    if bot.looter.looting() {
        let (busy, f) = bot.looter.tick(w, refs, &bot.profile.pickup, now);
        // A frame handed over as it ends is sent all the same.
        if busy || f.is_some() {
            return Some(f.into_iter().collect());
        }
    }
    if carried || being_hit(w, now, LOOT_QUIET) || (bot.profile.pickup.after_kill_only && bot.target.is_some()) {
        return None;
    }
    let f = bot.looter.begin(w, refs, &bot.profile.pickup, &bot.center, bot.profile.radius, now)?;
    if let Some(g) = bot.target.take() {
        bot.note(now, format!("target {g:#x} dropped for a pickup"));
        bot.combat.watch = None;
    }
    Some(vec![f])
}

/// The monster hit the character within ATTACKER_WINDOW. Only a monster in view is an attacker: a
/// game id can be reused (by a player) within the window.
fn hitting(w: &World, g: u32, now: Instant) -> bool {
    w.combat.attackers.get(&g).is_some_and(|t| now.saturating_duration_since(*t) < ATTACKER_WINDOW)
        && w.ents.get(&g).is_some_and(|e| e.kind == Kind::Monster)
}

fn left_alone(bot: &Bot, g: u32, now: Instant) -> bool {
    bot.combat.left_alone.get(&g).is_some_and(|h| now < h.until)
}

/// Trap, dimension or tomb pillar: non-moving monster (`immobile`), or a monster whose codename
/// or display name has a `pillar` or `trap` token/word.
pub(crate) fn is_pillar(e: &Entity, refs: &RefView) -> bool {
    if e.kind != Kind::Monster {
        return false;
    }
    if e.immobile {
        return true;
    }
    let obj = refs.obj(e.ref_id);
    if obj.is_some_and(|o| o.codename.split('_').any(|tok| tok.eq_ignore_ascii_case("PILLAR") || tok.eq_ignore_ascii_case("TRAP"))) {
        return true;
    }
    let name = e.name.as_deref().or_else(|| obj.map(|o| &*o.name)).unwrap_or("");
    name.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("pillar") || w.eq_ignore_ascii_case("trap"))
}

fn name_excluded(exclude: &[String], e: &Entity, refs: &RefView) -> bool {
    if exclude.is_empty() {
        return false;
    }
    let obj = refs.obj(e.ref_id);
    let name = e.name.as_deref().or_else(|| obj.map(|o| &*o.name)).unwrap_or("").to_lowercase();
    let code = obj.map(|o| o.codename.to_lowercase()).unwrap_or_default();
    exclude.iter().any(|x| !x.is_empty() && (name.contains(x.as_str()) || code.contains(x.as_str())))
}

/// The nearest living attacker within reach (whatever its class, level, area, flag or other hits).
fn nearest_attacker(bot: &Bot, w: &World, refs: &RefView, except: Option<u32>, now: Instant) -> Option<u32> {
    let reach = bot.profile.chase * ATTACKER_REACH;
    w.combat
        .attackers
        .keys()
        .filter(|g| Some(**g) != except && hitting(w, **g, now) && !left_alone(bot, **g, now))
        .filter_map(|g| {
            let e = w.ents.get(g).filter(|e| !e.dead)?;
            if bot.profile.skip_pillars && is_pillar(e, refs) {
                return None;
            }
            let d = w.me.pos.dist(&e.pos).filter(|d| *d <= reach)?;
            Some((d, *g))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, g)| g)
}

/// The nearest monster the profile allows as a new target.
fn nearest_candidate(bot: &Bot, w: &World, refs: &RefView, now: Instant) -> Option<u32> {
    let p = &bot.profile;
    let recent = |m: &HashMap<u32, Instant>, g: &u32| m.get(g).is_some_and(|t| now.saturating_duration_since(*t) < KS_WINDOW);
    w.ents
        .iter()
        .filter(|(g, e)| e.kind == Kind::Monster && !e.dead && e.attack_flags & 0x10 != 0 && !left_alone(bot, **g, now))
        .filter(|(_, e)| !(p.skip_pillars && is_pillar(e, refs)) && !name_excluded(&p.exclude, e, refs))
        .filter(|(_, e)| p.classes.is_empty() || p.classes.get(class_of(e)) == Some(&true))
        .filter(|(_, e)| {
            let level = refs.obj(e.ref_id).map(|o| o.level as u32).unwrap_or(0);
            (p.level_min == 0 || level >= p.level_min) && (p.level_max == 0 || level <= p.level_max)
        })
        .filter(|(g, _)| !p.avoid_ks || !recent(&w.combat.others_hits, g) || recent(&w.combat.my_hits, g))
        .filter_map(|(g, e)| {
            // In the area around the hunt center, and within chase of the character.
            bot.center.dist(&e.pos).filter(|d| *d <= p.radius)?;
            let d = w.me.pos.dist(&e.pos).filter(|d| *d <= p.chase)?;
            Some((d, *g))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, g)| g)
}

fn take_target(bot: &mut Bot, w: &World, refs: &RefView, g: u32, now: Instant) {
    bot.target = Some(g);
    bot.combat.watch = Some((g, w.ents.get(&g).and_then(|e| e.hp), now));
    let name = bot.name(w, refs, g);
    bot.event(format!("target: {name} ({g:#x})"));
}

/// The target kept, replaced or newly taken.
fn pick_target(bot: &mut Bot, w: &World, refs: &RefView, carried: bool, now: Instant) -> Option<u32> {
    if let Some(g) = bot.target {
        let hp = w.ents.get(&g).and_then(|e| e.hp);
        let (since, seen) = match bot.combat.watch {
            Some((wg, seen, since)) if wg == g => (since, seen),
            _ => (now, hp),
        };
        // A change of HP starts the time afresh; unknown HP is no change.
        let since = if hp.is_some() && hp != seen { now } else { since };
        bot.combat.watch = Some((g, if hp.is_some() { hp } else { seen }, since));
        let limit = Duration::from_secs(bot.profile.target_timeout_s);
        // 0 is no "off": unchanged for 0 s already is the limit.
        if now.saturating_duration_since(since) >= limit {
            let fails = bot.combat.left_alone.get(&g).map_or(0, |h| h.fails) + 1;
            let wait = LEFT_ALONE.saturating_mul(1 << (fails - 1).min(16)).min(LEFT_ALONE_MAX);
            let name = bot.name(w, refs, g);
            bot.event(format!(
                "target: {name} ({g:#x}) HP unchanged for {} s; it cannot be damaged or reached, left alone for {} s",
                bot.profile.target_timeout_s,
                wait.as_secs()
            ));
            bot.combat.left_alone.insert(g, Hold { until: now + wait, fails, last: now });
            bot.target = None;
            bot.combat.watch = None;
        } else if bot.profile.priority_attackers && !hitting(w, g, now) {
            if let Some(a) = nearest_attacker(bot, w, refs, Some(g), now) {
                take_target(bot, w, refs, a, now);
                return Some(a);
            }
            return Some(g);
        } else {
            return Some(g);
        }
    }
    let pick = nearest_attacker(bot, w, refs, None, now).or_else(|| if carried { None } else { nearest_candidate(bot, w, refs, now) })?;
    take_target(bot, w, refs, pick, now);
    Some(pick)
}

/// The rotation for a class: CLASS_ROTATION, else the class's own; an empty or missing one is
/// "normal" with `fallback_to_normal`.
fn rotation(bot: &Bot, class: &str) -> Vec<(u32, u32)> {
    let name = CLASS_ROTATION.iter().find(|(c, _)| *c == class).map(|(_, r)| *r).unwrap_or(class);
    match bot.profile.rotations.get(name).filter(|r| !r.is_empty()) {
        Some(r) => r.clone(),
        None if bot.profile.fallback_to_normal => bot.profile.rotations.get("normal").cloned().unwrap_or_default(),
        None => vec![],
    }
}

/// Select, the imbue when due, the first skill of the rotation that can be pressed, or the basic
/// attack.
fn attack(bot: &mut Bot, w: &World, refs: &RefView, g: u32, now: Instant) -> Vec<Frame> {
    let mut out = vec![];
    if awaited(bot, w, now) {
        return out;
    }
    if bot.selected != Some(g) {
        out.push(cmd::select(g));
        bot.selected = Some(g);
    }
    if let Some(f) = imbue(bot, w, refs, now) {
        out.push(f);
        return out;
    }
    let class = w.ents.get(&g).map(class_of).unwrap_or("normal");
    for (id, group) in rotation(bot, class) {
        let Some((lid, sk)) = pressable(bot, w, refs, id, group, true, now) else { continue };
        if held_back(bot, lid, Some(g), now) {
            continue;
        }
        let target = sk.target_required.then_some(g);
        // The press belongs to the monster fought, sent with a target or not: a refusal holds it
        // for that monster only, and its death frees the character (`Bot::release_cast`).
        bot.press(lid, g, sk.action_ms, now);
        out.push(cmd::skill(lid, target));
        return out;
    }
    if bot.profile.normal_attack {
        let swinging = w.combat.my_hits.get(&g).is_some_and(|t| now.saturating_duration_since(*t) <= SWING);
        let starting = bot.combat.basic.is_some_and(|(bg, t)| bg == g && now.saturating_duration_since(t) < BASIC_START);
        if !swinging && !starting {
            bot.combat.basic = Some((g, now));
            bot.last_press = Some(now);
            out.push(cmd::attack(g));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    //! What the public API cannot reach: `being_hit` and `held_back` themselves.

    use super::*;
    use crate::{
        profile::Profile,
        refs::{self, SkillRef},
        wire::Pos,
        world::Entity,
    };

    const ME: u32 = 100_003;
    const MOB: u32 = 400_001;
    const BUFF: u32 = 10376;

    fn temp_data() {
        crate::paths::test_data_dir("unit-combat");
        // SAFETY: every test of this crate sets the same value.
        unsafe { std::env::set_var("NIX_NAVDATA", "0") };
    }

    fn world() -> World {
        let mut w = World::default();
        w.me.gid = ME;
        w.me.hp = 100;
        w.me.max_hp = 100;
        w.me.mp = 100;
        w.me.max_mp = 100;
        w.me.pos = Pos { region: 25256, x: 1000.0, y: 0.0, z: 450.0 };
        w.ents.insert(
            MOB,
            Entity { ref_id: 1, kind: Kind::Monster, pos: w.me.pos, name: None, hp: Some(5), dead: false, rarity: 0, aux: 0, attack_flags: 0x10, immobile: false, gold: 0, owner: None, owner_gid: None },
        );
        w
    }

    #[test]
    fn being_hit_needs_a_living_attacker_in_view_within_the_window() {
        temp_data();
        let mut w = world();
        let now = Instant::now();
        w.combat.attackers.insert(MOB, now - Duration::from_secs(3));
        assert!(being_hit(&w, now, Duration::from_secs(5)));
        assert!(!being_hit(&w, now, Duration::from_secs(2)));
        // A stamp later than `now` (the world's real clock) is a hit just now.
        w.combat.attackers.insert(MOB, now + Duration::from_secs(1));
        assert!(being_hit(&w, now, Duration::from_secs(2)));
        w.combat.attackers.insert(MOB, now - Duration::from_secs(3));
        w.ents.get_mut(&MOB).unwrap().dead = true;
        assert!(!being_hit(&w, now, Duration::from_secs(5)));
        w.ents.remove(&MOB);
        assert!(!being_hit(&w, now, Duration::from_secs(5)));
    }

    #[test]
    fn a_refused_buff_with_a_target_is_held_back_as_a_whole() {
        temp_data();
        let mut r = RefView::new(refs::empty());
        r.local.skills.insert(BUFF, SkillRef { group: 672, level: 1, name: "Guard".into(), target_required: true, duration_ms: 60_000, ..Default::default() });
        let mut w = world();
        w.combat.learned = vec![BUFF];
        let mut p = Profile::default();
        p.buffs = vec![(BUFF, 672, 3)];
        let mut bot = Bot::with_center(p, w.me.pos);
        let t0 = Instant::now();
        match buffs(&mut bot, &w, &r, t0) {
            Buffs::Cast(f) => assert_eq!(f, cmd::skill(BUFF, Some(ME))),
            _ => panic!("cast"),
        }
        w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(50), 0x20));
        let t1 = t0 + Duration::from_millis(300);
        after_press(&mut bot, &w, &r, t1);
        assert!(held_back(&bot, BUFF, None, t1));
        assert!(held_back(&bot, BUFF, Some(0), t1));
        assert!(held_back(&bot, BUFF, Some(MOB), t1));
        // Not pressed again at once.
        assert!(!matches!(buffs(&mut bot, &w, &r, t0 + Duration::from_secs(2)), Buffs::Cast(_)));
    }

    #[test]
    fn a_hold_on_one_target_is_no_hold_as_a_whole() {
        temp_data();
        let r = RefView::new(refs::empty());
        let mut w = world();
        let mut bot = Bot::with_center(Profile::default(), w.me.pos);
        let t0 = Instant::now();
        bot.press(BUFF, MOB, 0, t0);
        w.combat.last_cast_refusal = Some((t0 + Duration::from_millis(50), 0x06));
        let t1 = t0 + Duration::from_millis(400);
        after_press(&mut bot, &w, &r, t1);
        assert!(held_back(&bot, BUFF, Some(MOB), t1));
        assert!(!held_back(&bot, BUFF, None, t1));
        assert!(!held_back(&bot, BUFF, Some(0), t1), "target 0 asks about the skill as a whole");
        assert!(!held_back(&bot, BUFF, Some(MOB + 1), t1));
        // "Not ready" holds the skill as a whole, briefly.
        let t2 = t1 + Duration::from_secs(10);
        bot.press(BUFF, MOB, 0, t2);
        w.combat.last_cast_refusal = Some((t2 + Duration::from_millis(50), 0x05));
        after_press(&mut bot, &w, &r, t2 + Duration::from_millis(300));
        assert!(held_back(&bot, BUFF, None, t2 + Duration::from_millis(500)));
        assert!(!held_back(&bot, BUFF, None, t2 + Duration::from_millis(900)));
    }

    #[test]
    fn cleaning_up_keeps_a_failing_pair_and_forgets_an_old_one() {
        temp_data();
        let r = RefView::new(refs::empty());
        let mut w = world();
        let mut bot = Bot::with_center(Profile::default(), w.me.pos);
        let mut t = Instant::now();
        let mut last = Duration::ZERO;
        // Refused every two minutes for an hour: the wait keeps growing to its limit.
        for _ in 0..30 {
            bot.press(BUFF, MOB, 0, t);
            w.combat.last_cast_refusal = Some((t + Duration::from_millis(50), 0x06));
            let judged = t + Duration::from_millis(300);
            after_press(&mut bot, &w, &r, judged);
            let h = bot.combat.pairs[&(BUFF, MOB)];
            let len = h.until.duration_since(judged);
            assert!(len >= last, "{len:?} after {last:?}");
            last = len;
            t += Duration::from_secs(120);
        }
        assert_eq!(last, HOLD_MAX);
        // Quiet for longer than FORGET: gone, so the next failure starts small again.
        t += FORGET + CLEAN_EVERY;
        after_press(&mut bot, &w, &r, t);
        assert!(bot.combat.pairs.is_empty());
    }
}
