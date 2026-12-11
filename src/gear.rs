//! Buff weapon swap (automatic mode).
//!
//! A buff whose `admit.weaponKinds` the worn weapon (slot 6) does not match is cast by: taking off
//! the shield if the bag weapon is two-handed, wearing that weapon, casting every due buff that
//! needs it, then wearing the combat weapon (and shield) again. Every move is confirmed by the bag
//! (0xB06D) before the next step; anything unconfirmed ends the cycle and restores the combat gear.
//!
//! The restore is only reported done once the bag shows the combat weapon (and shield) in slots
//! 6/7: an unconfirmed restore move is sent again (up to RESTORE_TRIES, with back-off), and after
//! any unconfirmed move the worn gear is looked at again once a late answer could have arrived.

use std::time::{Duration, Instant};

use crate::{
    cmd::{self, Frame},
    refs::{RefView, SkillRef},
    world::World,
};

pub const WEAPON_SLOT: u8 = 6;
pub const OFFHAND_SLOT: u8 = 7;
const MOVE_CONFIRM: Duration = Duration::from_secs(4);
const CAST_CONFIRM: Duration = Duration::from_secs(8);
/// Restore moves sent before giving up; the back-off doubles from RETRY_BASE.
const RESTORE_TRIES: u8 = 3;
const RETRY_BASE: Duration = Duration::from_secs(2);
/// After an unconfirmed move: how long the worn gear must stay right before it counts as worn.
const SETTLE: Duration = Duration::from_secs(2);

pub fn is_weapon(tf: u32) -> bool {
    tf & 0x7E == 0x2C && (tf >> 7) & 15 == 6
}
pub fn is_shield(tf: u32) -> bool {
    tf & 0x1E == 0x0C && (tf >> 7) & 15 == 4
}
pub fn weapon_kind(tf: u32) -> u8 {
    ((tf >> 11) & 31) as u8
}
/// Dark staff, staff (EU), sword, blade, one-handed sword, dagger.
pub fn one_handed(kind: u8) -> bool {
    matches!(kind, 10 | 15 | 2 | 3 | 7 | 13)
}

/// What a skill asks of the worn gear.
#[derive(Debug, PartialEq, Eq)]
pub enum Need {
    /// Any weapon will do.
    Any,
    /// A primary weapon of one of these kinds.
    Weapon(Vec<u8>),
    /// Required items the weapon cycle cannot provide (armour, a shield, a bare hand); nothing is swapped for these.
    Other,
}

/// The reqi item kind for the primary weapon slot (OpenSRO press-admission.ts reqiCase: kind 6 "primary").
const REQI_PRIMARY: u32 = 6;

pub fn need(s: &SkillRef) -> Need {
    if let Some(r) = &s.required_items {
        // The server judges only the pairs when there are any (OpenSRO press-admission.ts equipmentRefusal and
        // reqiRefusal): one matching pair is enough, or every pair under `all`. Only weapon pairs can be met by
        // wearing another weapon; a pair for armour or a shield could be met by what is already worn.
        let mut kinds: Vec<u8> = vec![];
        for (kind, value) in &r.pairs {
            if *kind != REQI_PRIMARY || matches!(*value, 0 | 1 | 255) || *value > 31 {
                return Need::Other;
            }
            if !kinds.contains(&(*value as u8)) {
                kinds.push(*value as u8);
            }
        }
        // Under `all` two different weapon kinds can never both be worn.
        // Five pairs under `all` are refused whatever is worn (OpenSRO press-admission.ts reqiRefusal).
        return if kinds.is_empty() || (r.all && (kinds.len() > 1 || r.pairs.len() >= 5)) { Need::Other } else { Need::Weapon(kinds) };
    }
    let k: Vec<u8> = s.weapon_kinds.iter().copied().filter(|k| *k != 255 && *k != 1).collect();
    if k.is_empty() { Need::Any } else { Need::Weapon(k) }
}

/// The weapon kinds a skill needs, or None when any weapon (or items the weapon cycle cannot wear) will do.
pub fn needs(s: &SkillRef) -> Option<Vec<u8>> {
    match need(s) {
        Need::Weapon(k) => Some(k),
        _ => None,
    }
}

/// Required items that no weapon swap can meet: the skill is cast with whatever is worn.
pub fn needs_other(s: &SkillRef) -> bool {
    need(s) == Need::Other
}

/// The game's name for a weapon kind (TID4), with the number for the ones not known by name here.
pub fn kind_name(kind: u8) -> String {
    let n = match kind {
        2 => "sword",
        3 => "blade",
        4 => "spear",
        5 => "glaive",
        6 => "bow",
        7 => "one-handed sword",
        8 => "two-handed sword",
        9 => "axe",
        10 => "dark staff",
        11 => "staff",
        12 => "crossbow",
        13 => "dagger",
        14 => "harp",
        15 => "Cleric rod",
        _ => return format!("weapon kind {kind}"),
    };
    format!("{n} (kind {kind})")
}

fn kinds_text(kinds: &[u8]) -> String {
    kinds.iter().map(|k| kind_name(*k)).collect::<Vec<_>>().join(" or ")
}

/// What the worn weapon (slot 6) is, in words.
pub fn worn_text(w: &World, refs: &RefView) -> String {
    match tf_at(w, refs, WEAPON_SLOT) {
        None if w.bag.contains_key(&WEAPON_SLOT) => "an unknown item".into(),
        None => "nothing".into(),
        Some((_, tf)) if is_weapon(tf) => kind_name(weapon_kind(tf)),
        Some(_) => "not a weapon".into(),
    }
}

/// "needs a <kind>, the worn weapon is a <kind>" when the worn weapon cannot cast the skill.
pub fn mismatch_text(w: &World, refs: &RefView, s: &SkillRef) -> Option<String> {
    let kinds = needs(s).filter(|_| mismatch(w, refs, s))?;
    Some(format!("needs a {}, the worn weapon is a {}", kinds_text(&kinds), worn_text(w, refs)))
}

/// The server refused a skill with 0x0d: in OpenSRO that is WRONG_WEAPON (press-admission.ts).
pub const WRONG_WEAPON: u8 = 0x0d;

/// What the log says about a skill the server refused with the wrong weapon.
pub fn wrong_weapon_text(w: &World, refs: &RefView, s: Option<&SkillRef>) -> String {
    let needed = match s.map(need) {
        Some(Need::Weapon(k)) => format!("needs {}", kinds_text(&k)),
        Some(Need::Other) => "needs items the weapon cycle cannot wear".into(),
        _ => "accepts any weapon".into(),
    };
    format!("wrong weapon (0x0d): {needed}; worn: {}", worn_text(w, refs))
}

/// The bag's weapons, and any slot that could hide one, for the log when no bag weapon fits.
pub fn bag_report(w: &World, refs: &RefView) -> String {
    let mut weapons = vec![];
    let mut unknown = vec![];
    for (slot, s) in w.bag.range(w.equipment_slots..) {
        match refs.item(s.ref_id) {
            None => unknown.push(format!("slot {slot} ref {}", s.ref_id)),
            Some(i) if is_weapon(i.type_flags) => weapons.push(format!("slot {slot} {}", kind_name(weapon_kind(i.type_flags)))),
            // Looks like a weapon (family 6) but its flags are not the ones is_weapon expects.
            Some(i) if (i.type_flags >> 7) & 15 == 6 => weapons.push(format!("slot {slot} flags {:#x}", i.type_flags)),
            Some(_) => {}
        }
    }
    let unread: Vec<String> = w.unread_slots.range(w.equipment_slots..).map(|s| s.to_string()).collect();
    let list = |v: &[String]| if v.len() > 8 { format!("{}, and {} more", v[..8].join(", "), v.len() - 8) } else { v.join(", ") };
    let mut out = format!("worn weapon: {}; bag weapons: {}", worn_text(w, refs), if weapons.is_empty() { "none".into() } else { list(&weapons) });
    if !unknown.is_empty() {
        out += &format!("; bag items with an unknown reference: {}", list(&unknown));
    }
    if !unread.is_empty() {
        out += &format!("; bag slots not readable: {}", unread.join(", "));
    }
    out
}

pub fn tf_at(w: &World, refs: &RefView, slot: u8) -> Option<(u32, u32)> {
    let s = w.bag.get(&slot)?;
    Some((s.ref_id, refs.item(s.ref_id)?.type_flags))
}

/// The worn weapon cannot cast this skill.
pub fn mismatch(w: &World, refs: &RefView, s: &SkillRef) -> bool {
    match (needs(s), tf_at(w, refs, WEAPON_SLOT)) {
        (Some(kinds), Some((_, tf))) if is_weapon(tf) => !kinds.contains(&weapon_kind(tf)),
        _ => false,
    }
}

/// A bag weapon of one of these kinds (lowest slot).
pub fn pick(w: &World, refs: &RefView, kinds: &[u8]) -> Option<u8> {
    pick_where(w, refs, kinds, &|_| true)
}

/// `pick`, among the bag weapons whose reference `allow`s it (the town round leaves out what an item rule sells or stores).
pub fn pick_where(w: &World, refs: &RefView, kinds: &[u8], allow: &dyn Fn(u32) -> bool) -> Option<u8> {
    w.bag.range(w.equipment_slots..).find_map(|(slot, s)| {
        let tf = refs.item(s.ref_id)?.type_flags;
        (is_weapon(tf) && kinds.contains(&weapon_kind(tf)) && allow(s.ref_id)).then_some(*slot)
    })
}

fn free_slot(w: &World) -> Option<u8> {
    (w.equipment_slots..w.inventory_slots).find(|s| !w.bag.contains_key(s))
}

fn slot_of(w: &World, ref_id: u32) -> Option<u8> {
    w.bag.iter().find(|(_, s)| s.ref_id == ref_id).map(|(k, _)| *k)
}

#[derive(Debug)]
enum Step {
    Equip,
    Cast,
    Restore,
}

#[derive(Debug)]
pub struct Swap {
    /// What to wear again: combat weapon ref, off-hand ref.
    home_weapon: u32,
    home_offhand: Option<u32>,
    /// The buff weapon (ref) and the buffs to cast with it.
    weapon: u32,
    buffs: Vec<u32>,
    step: Step,
    /// A move in flight: (source, destination, ref expected at destination, sent).
    pending: Option<(u8, u8, u32, Instant)>,
    /// A cast in flight: (skill, sent).
    casting: Option<(u32, Instant)>,
    started: Instant,
    pub note: String,
    /// Something went wrong in the cycle: an unconfirmed move, the buff weapon gone, or a refused cast.
    failed: bool,
    /// What the log calls this ("weapon cycle", "weapon guard").
    pub label: &'static str,
    /// A move went unanswered: the bag may still change, so the result is looked at again.
    unconfirmed: bool,
    restore_tries: u8,
    retry_at: Option<Instant>,
    settle_until: Option<Instant>,
}

pub enum Tick {
    Send(Frame),
    Wait,
    /// The cycle is over. `worn`: the bag shows the combat weapon (and shield) in slots 6/7.
    /// `failed`: a move went unconfirmed, the buff weapon was gone or a cast was refused (the caller holds the cycle off).
    Done { note: String, worn: bool, failed: bool },
}

/// The combat weapon (and off-hand, if any) is in slots 6/7.
pub fn home_worn(w: &World, weapon: u32, offhand: Option<u32>) -> bool {
    w.bag.get(&WEAPON_SLOT).map(|s| s.ref_id) == Some(weapon) && offhand.is_none_or(|o| w.bag.get(&OFFHAND_SLOT).map(|s| s.ref_id) == Some(o))
}

impl Swap {
    /// Start a cycle for these due buffs (all needing a weapon of `kinds`), or why it cannot start.
    pub fn start(w: &World, refs: &RefView, kinds: &[u8], buffs: Vec<u32>, now: Instant) -> Result<Swap, String> {
        let (home_weapon, home_tf) = tf_at(w, refs, WEAPON_SLOT).ok_or("no weapon worn")?;
        if !is_weapon(home_tf) {
            return Err("slot 6 is not a weapon".into());
        }
        let slot = pick(w, refs, kinds).ok_or_else(|| format!("no bag weapon of kind {kinds:?} for the buffs ({})", bag_report(w, refs)))?;
        let weapon = w.bag[&slot].ref_id;
        let home_offhand = w.bag.get(&OFFHAND_SLOT).map(|s| s.ref_id);
        let buff_tf = refs.item(weapon).map(|r| r.type_flags).unwrap_or(0);
        if home_offhand.is_some() && !one_handed(weapon_kind(buff_tf)) && free_slot(w).is_none() {
            return Err("no free bag slot to take the shield off".into());
        }
        Ok(Swap {
            home_weapon,
            home_offhand,
            weapon,
            buffs,
            step: Step::Equip,
            pending: None,
            casting: None,
            started: now,
            note: String::new(),
            failed: false,
            label: "weapon cycle",
            unconfirmed: false,
            restore_tries: 0,
            retry_at: None,
            settle_until: None,
        })
    }

    pub fn tick(&mut self, w: &World, refs: &RefView, now: Instant) -> Tick {
        // A move waits for the bag to show the item at its destination.
        if let Some((src, dst, expect, at)) = self.pending {
            if w.bag.get(&dst).is_some_and(|s| s.ref_id == expect) {
                self.pending = None;
            } else if now.duration_since(at) > MOVE_CONFIRM {
                self.pending = None;
                self.unconfirmed = true;
                self.failed = true;
                if matches!(self.step, Step::Restore) {
                    // Send it again (after a back-off), never claim the gear is on.
                    self.restore_tries += 1;
                    let what = if dst == OFFHAND_SLOT { "combat shield" } else { "combat weapon" };
                    if self.restore_tries >= RESTORE_TRIES {
                        return Tick::Done {
                            note: format!("{}{what} still not worn: move {src}→{dst} not confirmed {} times", self.prefix(), self.restore_tries),
                            worn: false,
                            failed: true,
                        };
                    }
                    let wait = RETRY_BASE * (1 << (self.restore_tries - 1));
                    self.retry_at = Some(now + wait);
                    self.note = format!("restore move {src}→{dst} not confirmed (try {} of {RESTORE_TRIES}, again in {}s)", self.restore_tries, wait.as_secs());
                    return Tick::Wait;
                }
                self.note = format!("move {src}→{dst} not confirmed");
                self.step = Step::Restore;
            } else {
                return Tick::Wait;
            }
        }
        if let Some(why) = crate::gear_budget::cut_short(self.started, matches!(self.step, Step::Restore), now) {
            self.note = why;
            self.step = Step::Restore;
        }
        match self.step {
            Step::Equip => {
                let buff_tf = refs.item(self.weapon).map(|r| r.type_flags).unwrap_or(0);
                // A two-handed buff weapon: take the shield off first.
                if !one_handed(weapon_kind(buff_tf)) && w.bag.contains_key(&OFFHAND_SLOT) {
                    let Some(free) = free_slot(w) else {
                        self.step = Step::Restore;
                        return Tick::Wait;
                    };
                    return self.send_move(w, OFFHAND_SLOT, free, now);
                }
                if w.bag.get(&WEAPON_SLOT).map(|s| s.ref_id) != Some(self.weapon) {
                    let Some(src) = slot_of(w, self.weapon).filter(|s| *s >= w.equipment_slots) else {
                        self.note = "buff weapon gone from the bag".into();
                        self.failed = true;
                        self.step = Step::Restore;
                        return Tick::Wait;
                    };
                    return self.send_move(w, src, WEAPON_SLOT, now);
                }
                self.step = Step::Cast;
                Tick::Wait
            }
            Step::Cast => {
                if let Some((id, at)) = self.casting {
                    let accepted = w.combat.last_cast_accept.is_some_and(|(t, s)| t >= at && s == id);
                    let refusal = w.combat.last_cast_refusal.filter(|(t, _)| *t >= at);
                    let refused = refusal.is_some();
                    self.failed |= refused;
                    if refusal.is_some_and(|(_, c)| c == WRONG_WEAPON) && !self.note.contains("wrong weapon") {
                        let why = wrong_weapon_text(w, refs, refs.skill(id));
                        self.note = if self.note.is_empty() { format!("skill {id} refused: {why}") } else { format!("{}; skill {id} refused: {why}", self.note) };
                    }
                    let action = refs.skill(id).map(|s| s.action_ms as u64).unwrap_or(1000);
                    if accepted && now.duration_since(at) < Duration::from_millis(action + 300) {
                        return Tick::Wait; // let the cast finish before changing weapons
                    }
                    if !accepted && !refused && now.duration_since(at) < CAST_CONFIRM {
                        return Tick::Wait;
                    }
                    self.casting = None;
                }
                match self.buffs.first().copied() {
                    Some(id) => {
                        self.buffs.remove(0);
                        self.casting = Some((id, now));
                        let target = refs.skill(id).filter(|s| s.target_required).map(|_| w.me.gid);
                        Tick::Send(cmd::skill(id, target))
                    }
                    None => {
                        self.step = Step::Restore;
                        Tick::Wait
                    }
                }
            }
            Step::Restore => {
                if self.retry_at.is_some_and(|t| now < t) {
                    return Tick::Wait;
                }
                self.retry_at = None;
                if w.bag.get(&WEAPON_SLOT).map(|s| s.ref_id) != Some(self.home_weapon) {
                    // A two-handed combat weapon: a shield still worn comes off first.
                    let home_tf = refs.item(self.home_weapon).map(|r| r.type_flags).unwrap_or(0);
                    let shield_on = tf_at(w, refs, OFFHAND_SLOT).is_some_and(|(r, tf)| is_shield(tf) && Some(r) != self.home_offhand);
                    if is_weapon(home_tf) && !one_handed(weapon_kind(home_tf)) && shield_on {
                        let Some(free) = free_slot(w) else {
                            return Tick::Done { note: format!("{}combat weapon still not worn: no free bag slot to take the shield off", self.prefix()), worn: false, failed: true };
                        };
                        return self.send_move(w, OFFHAND_SLOT, free, now);
                    }
                    let Some(src) = slot_of(w, self.home_weapon).filter(|s| *s != WEAPON_SLOT) else {
                        return Tick::Done { note: format!("{}combat weapon still not worn: not found in the bag", self.prefix()), worn: false, failed: true };
                    };
                    return self.send_move(w, src, WEAPON_SLOT, now);
                }
                let mut shield_note = "";
                if let Some(off) = self.home_offhand {
                    if w.bag.get(&OFFHAND_SLOT).map(|s| s.ref_id) != Some(off) {
                        match slot_of(w, off).filter(|s| *s != OFFHAND_SLOT) {
                            Some(src) => return self.send_move(w, src, OFFHAND_SLOT, now),
                            None => {
                                shield_note = "; its shield is not in the bag";
                                self.failed = true;
                            }
                        }
                    }
                }
                // After an unanswered move the bag may still change: it must stay right a moment.
                if self.unconfirmed {
                    match self.settle_until {
                        None => {
                            self.settle_until = Some(now + SETTLE);
                            return Tick::Wait;
                        }
                        Some(t) if now < t => return Tick::Wait,
                        _ => {}
                    }
                }
                let what = if self.home_offhand.is_some() && shield_note.is_empty() { "combat weapon back in slot 6, shield in slot 7" } else { "combat weapon back in slot 6" };
                let note = if self.note.is_empty() && !self.buffs_cycle() {
                    format!("{what}{shield_note}")
                } else if self.note.is_empty() {
                    format!("buffs cast; {what}{shield_note}")
                } else {
                    format!("{}; {what}{shield_note}", self.note)
                };
                Tick::Done { note, worn: true, failed: self.failed }
            }
        }
    }

    /// Only put the combat gear back (a cycle cut short by death or travel).
    pub fn restore_only(home_weapon: u32, home_offhand: Option<u32>, now: Instant) -> Swap {
        Swap {
            home_weapon,
            home_offhand,
            weapon: 0,
            buffs: vec![],
            step: Step::Restore,
            pending: None,
            casting: None,
            started: now,
            note: "restoring after an interruption".into(),
            failed: false,
            label: "weapon cycle",
            unconfirmed: false,
            restore_tries: 0,
            retry_at: None,
            settle_until: None,
        }
    }

    /// Wear this weapon (and off-hand) with confirmed moves, nothing else (the weapon guard).
    pub fn wear(weapon: u32, offhand: Option<u32>, now: Instant) -> Swap {
        let mut s = Swap::restore_only(weapon, offhand, now);
        s.note = String::new();
        s.label = "weapon guard";
        s
    }

    /// A cycle that cast buffs (not a plain restore or a guard's wear).
    fn buffs_cycle(&self) -> bool {
        self.weapon != 0
    }

    fn prefix(&self) -> String {
        if self.note.is_empty() { String::new() } else { format!("{}; ", self.note) }
    }

    /// A move is in flight (no other inventory action may start).
    pub fn moving(&self) -> bool {
        self.pending.is_some()
    }

    pub fn home(&self) -> Option<(u32, Option<u32>)> {
        Some((self.home_weapon, self.home_offhand))
    }

    fn send_move(&mut self, w: &World, src: u8, dst: u8, now: Instant) -> Tick {
        let expect = w.bag.get(&src).map(|s| s.ref_id).unwrap_or(0);
        self.pending = Some((src, dst, expect, now));
        self.settle_until = None;
        Tick::Send(cmd::move_item(src, dst))
    }
}
