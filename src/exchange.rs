//! Gold storage: one character (the storage character) keeps the fleet's gold, and every other
//! character of this deck hands its gold over by exchange (the game's trade window) on its town
//! trips; with the `items` setting also the items its town round would have put in the warehouse.
//! The rules:
//!
//! - The storage character stands at one point in its town and never hunts or leaves. It accepts
//!   an exchange only from a character this process runs (it announced the gold and items here
//!   first) and on the allow list when one is set; it approves only when its own side is empty and
//!   the partner's side holds exactly what was announced (items by reference and count, a free bag
//!   slot for each). It never puts anything on its side. One exchange at a time.
//! - A depositor at or above the trigger (or with items for it), at the end of its town round,
//!   walks up to the storage character and hands over its items (12 an exchange, no more than the
//!   storage character's free bag slots) and its gold down to the keep amount, then checks its gold
//!   dropped by exactly that much. Anything wrong skips the rest for this trip; gold and items stay
//!   and the next trip tries again. It never parks.
//! - With items on, the storage character takes what it received to its own warehouse when its bag
//!   runs low (bot.rs keeper_trip).
//! - The game sends no bag rows after a swap: each side fills its first free bag slots with the
//!   partner's items in exchange-slot order, then empties its offered slots (`swap_bags`).
//!
//! The protocol is the OpenSRO server's (apps/server, read-only): internal/game/item/wire/exchange.go
//! (frames, opcodes, move types, codes, the 0x3569 list), internal/game/action/exchange.go (request,
//! consent, moves, what may be offered :254-300, confirm, approve, cancel, the swap :458-597) and
//! internal/game/item/exchange/exchange.go (12 slots, a confirmed side is locked).

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::{
    cmd::Frame,
    refs::RefView,
    wire::{Pos, Rd},
    world::{item_body, Kind, Slot, World},
};

// ───────────────────────────── protocol ─────────────────────────────

/// C→S 0x7237 [u32 target gid] (wire/exchange.go:8, action/exchange.go:56).
pub const OP_REQUEST: u16 = 0x7237;
/// S→C 0xB237 [1][u32 partner gid] opened | [2][code] refused (wire/exchange.go:10-12).
pub const OP_REQUEST_RESULT: u16 = 0xB237;
/// S→C 0x3219 [u32 partner gid]: the target's window opens (wire/exchange.go:10-11).
pub const OP_OPENED: u16 = 0x3219;
/// C→S 0x7095 (empty): confirm (lock) our side; 0xB095 [1] | [2][code]; the partner hears 0x37CF.
pub const OP_CONFIRM: u16 = 0x7095;
pub const OP_CONFIRM_RESULT: u16 = 0xB095;
pub const OP_PARTNER_LOCKED: u16 = 0x37CF;
/// C→S 0x734A (empty): approve; 0xB34A [1] | [2][code]. The second approval swaps.
pub const OP_APPROVE: u16 = 0x734A;
pub const OP_APPROVE_RESULT: u16 = 0xB34A;
/// C→S 0x72DB (empty): cancel; 0xB2DB [1]; the partner hears 0x3457 [0x2C].
pub const OP_CANCEL: u16 = 0x72DB;
pub const OP_CANCEL_RESULT: u16 = 0xB2DB;
/// S→C 0x3569 [u32 owner gid][u8 n] n × ([u8 bag slot] to the owner only)[u8 exchange slot][item].
pub const OP_OFFER: u16 = 0x3569;
/// S→C 0x30BB [2][u32 gold]: the partner's gold on the table.
pub const OP_PARTNER_GOLD: u16 = 0x30BB;
/// S→C 0x3272 (empty): the swap is done; 0x3457 [u8 code]: the session failed or was cancelled.
pub const OP_SUCCEEDED: u16 = 0x3272;
pub const OP_FAILED: u16 = 0x3457;
/// The shared proposal opcode: S→C [1][u32 requester gid] asks us (action/exchange.go:47-49, 84),
/// C→S [1][1] accepts, anything else refuses (action/exchange.go:147-175).
pub const OP_PROMPT: u16 = 0x3393;
/// 0x706D move type 0x0D: [0x0D][u32 gold] on the table; 0xB06D [1][0x0D][u32] (wire/exchange.go:13-16).
pub const MOVE_GOLD: u8 = 0x0D;
/// 0x706D move type 4: [4][u8 bag slot] onto the table; 0xB06D [1][4][bag slot][exchange slot].
pub const MOVE_PUT: u8 = 0x04;
/// 0x706D move type 5: [5][u8 exchange slot] back off the table; 0xB06D [1][5][exchange slot]
/// (read when it comes; this bot never takes an item back).
pub const MOVE_TAKE: u8 = 0x05;
/// The exchange window holds 12 items a side (item/exchange/exchange.go:30).
pub const SLOTS: usize = 12;

/// exchangeReach (action/exchange.go:44-45): `Vec3_Length < 320` on an adjacent sector.
pub const REACH: f32 = 320.0;
/// The depositor walks this close (well inside the reach, whatever the heights).
const APPROACH: f32 = 150.0;
/// The exchange gold field is a u32 (wire/itemmove.go:489-493, EncodeExchangePartnerGold30BB).
pub const MAX_CHUNK: u64 = u32::MAX as u64;

/// Refusal and failure codes (wire/exchange.go:55-66).
pub fn code_text(code: u8) -> String {
    match code {
        0 => "cancelled by us".into(),
        0x03 => "no such character (0x03)".into(),
        0x04 => "too far (0x04)".into(),
        0x1E => "busy (0x1E)".into(),
        0x21 => "the exchange window is full (0x21)".into(),
        0x22 => "inventory full (0x22)".into(),
        0x28 => "refused (0x28)".into(),
        0x2B => "cancelled (0x2B)".into(),
        0x2C => "cancelled by the partner (0x2C)".into(),
        0x36 => "the partner's inventory is full (0x36)".into(),
        0x3A => "cannot be traded (0x3A)".into(),
        c => format!("code {c:#04x}"),
    }
}

/// One item on a side of the table (a 0x3569 row).
#[derive(Debug, Clone)]
pub struct Offered {
    /// The bag slot it lies in: only in our own list (the server sends it to the owner only).
    pub bag_slot: Option<u8>,
    /// Its exchange slot (0..12): the swap fills the receiver's bag in this order.
    pub slot: u8,
    pub item: Slot,
}

/// The exchange as the game reports it, for one character (World.exchange). Every frame bumps
/// `seq`, and each answer carries the `seq` it came at, so the bot reads each once.
#[derive(Debug, Clone, Default)]
pub struct ExchangeState {
    pub seq: u64,
    /// 0x3393 [1][u32 gid]: a character asks us to exchange.
    pub prompt: Option<(u64, u32)>,
    /// 0xB237: our request's answer: the partner's gid, or the refusal code.
    pub request_answer: Option<(u64, Result<u32, u8>)>,
    /// The open session's partner (0xB237 [1] or 0x3219) and the seq it opened at.
    pub partner: Option<u32>,
    pub opened: u64,
    /// Our side: the gold the game took onto the table (0xB06D [1][0x0D][u32]) and the items
    /// listed on it (0x3569 with our gid): the count, and the rows as far as they could be read.
    pub own_gold: u64,
    pub own_items: u8,
    pub own_offer: Vec<Offered>,
    /// The partner's side: gold (0x30BB) and items (0x3569 with the partner's gid).
    pub partner_gold: u64,
    pub partner_items: u8,
    pub partner_offer: Vec<Offered>,
    /// 0x37CF: the partner confirmed (locked) its side.
    pub partner_locked: bool,
    /// 0xB095 / 0xB34A answers: 0 = done, else the refusal code.
    pub confirm_answer: Option<(u64, u8)>,
    pub approve_answer: Option<(u64, u8)>,
    /// The session ended: 0x3272 (Ok), 0x3457 [code] or our cancel's 0xB2DB (Err(0)).
    pub ended: Option<(u64, Result<(), u8>)>,
}

impl ExchangeState {
    /// A side's last list could not be read whole: its rows do not match its count.
    pub fn own_unread(&self) -> bool {
        self.own_offer.len() != self.own_items as usize
    }
    pub fn partner_unread(&self) -> bool {
        self.partner_offer.len() != self.partner_items as usize
    }
    fn open(&mut self, partner: u32) {
        self.partner = Some(partner);
        self.opened = self.seq;
        self.own_gold = 0;
        self.own_items = 0;
        self.own_offer.clear();
        self.partner_gold = 0;
        self.partner_items = 0;
        self.partner_offer.clear();
        self.partner_locked = false;
        self.confirm_answer = None;
        self.approve_answer = None;
    }
    fn end(&mut self, r: Result<(), u8>) {
        self.partner = None;
        self.ended = Some((self.seq, r));
    }
    /// The session is gone without an end frame (a teleport, a new world entry).
    pub fn reset(&mut self) {
        self.partner = None;
        self.prompt = None;
    }
}

/// The exchange frames; true when `op` was one of them. 0x3393 is taken only for kind 1
/// (exchange); party invitations and resurrections stay with party.rs.
pub fn apply(w: &mut World, op: u16, p: &[u8], refs: &RefView) -> Result<bool> {
    let mut r = Rd::new(p);
    let me = w.me.gid;
    let x = &mut w.exchange;
    match op {
        OP_PROMPT => {
            if p.first() != Some(&1) || p.len() < 5 {
                return Ok(false);
            }
            r.u8()?;
            x.seq += 1;
            x.prompt = Some((x.seq, r.u32()?));
        }
        OP_REQUEST_RESULT => {
            x.seq += 1;
            if r.u8()? == 1 {
                let gid = r.u32()?;
                x.request_answer = Some((x.seq, Ok(gid)));
                x.open(gid);
            } else {
                x.request_answer = Some((x.seq, Err(p.get(1).copied().unwrap_or(0))));
            }
        }
        OP_OPENED => {
            x.seq += 1;
            let gid = r.u32()?;
            x.open(gid);
        }
        OP_PARTNER_GOLD => {
            x.seq += 1;
            r.u8()?;
            x.partner_gold = r.u32()? as u64;
        }
        OP_OFFER => {
            x.seq += 1;
            let owner = r.u32()?;
            let n = r.u8()?;
            let mine = owner == me;
            // The count first: a list that cannot be read whole (an item without a reference) keeps
            // its old rows, and the count no longer matches them (`own_unread`).
            if mine {
                x.own_items = n;
            } else {
                x.partner_items = n;
            }
            let mut rows = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let bag_slot = if mine { Some(r.u8()?) } else { None };
                let slot = r.u8()?;
                let Some(item) = item_body(&mut r, refs)? else { bail!("an empty item in an exchange list") };
                rows.push(Offered { bag_slot, slot, item });
            }
            if mine {
                x.own_offer = rows;
            } else {
                x.partner_offer = rows;
            }
        }
        OP_PARTNER_LOCKED => {
            x.seq += 1;
            x.partner_locked = true;
        }
        OP_CONFIRM_RESULT | OP_APPROVE_RESULT => {
            x.seq += 1;
            let code = if p.first() == Some(&1) { 0 } else { p.get(1).copied().unwrap_or(0xFF) };
            if op == OP_CONFIRM_RESULT {
                x.confirm_answer = Some((x.seq, code));
            } else {
                x.approve_answer = Some((x.seq, code));
            }
        }
        OP_CANCEL_RESULT => {
            x.seq += 1;
            if p.first() == Some(&1) {
                x.end(Err(0));
            }
        }
        OP_SUCCEEDED => {
            if x.partner.is_some() {
                swap_bags(w);
            }
            let x = &mut w.exchange;
            x.seq += 1;
            x.end(Ok(()));
        }
        OP_FAILED => {
            x.seq += 1;
            x.end(Err(p.first().copied().unwrap_or(0x2B)));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The swap (0x3272): the game sends no bag rows (action/exchange.go commitExchange). The partner's
/// items take our first free bag slots in exchange-slot order while our offered items still hold
/// theirs (grantAll before removeOffered), each in a slot of its own (inventory.go Grant: no
/// stacking); then our offered slots are emptied.
pub fn swap_bags(w: &mut World) {
    let mut incoming = w.exchange.partner_offer.clone();
    incoming.sort_by_key(|o| o.slot);
    for o in incoming {
        let Some(free) = crate::town::open_slots(w).next() else { break };
        let mut item = o.item;
        item.qty = item.qty.max(1);
        w.bag.insert(free, item);
    }
    for o in w.exchange.own_offer.clone() {
        if let Some(b) = o.bag_slot {
            w.bag.remove(&b);
        }
    }
}

/// 0xB06D [1][0x0D][u32 gold]: the game put our gold on the table (world.rs item_move).
pub fn gold_on_table(w: &mut World, gold: u32) {
    w.exchange.seq += 1;
    w.exchange.own_gold = gold as u64;
}

// ───────────────────────────── commands ─────────────────────────────
// The whole set this module sends.

pub fn request(gid: u32) -> Frame {
    (OP_REQUEST, gid.to_le_bytes().to_vec())
}
/// 0x706D [4][u8 bag slot]: a bag item onto the table (wire/itemmove.go:508-513).
pub fn put_item(bag_slot: u8) -> Frame {
    (0x706D, vec![MOVE_PUT, bag_slot])
}
/// 0x706D [0x0D][u32 gold] (wire/itemmove.go:489-493).
pub fn put_gold(gold: u32) -> Frame {
    let mut p = vec![MOVE_GOLD];
    p.extend_from_slice(&gold.to_le_bytes());
    (0x706D, p)
}
pub fn confirm() -> Frame {
    (OP_CONFIRM, vec![])
}
pub fn approve() -> Frame {
    (OP_APPROVE, vec![])
}
pub fn cancel() -> Frame {
    (OP_CANCEL, vec![])
}
/// The answer to an exchange prompt: [1][1] yes; [1][2] no (wire/exchange.go:9).
pub fn answer(yes: bool) -> Frame {
    (OP_PROMPT, vec![1, if yes { 1 } else { 2 }])
}

// ───────────────────────────── settings ─────────────────────────────

/// The deck's gold storage settings (`<data>/gold-storage.json`), the same for every character.
#[derive(Debug, Clone, PartialEq)]
pub struct GoldSettings {
    /// The storage character's name; empty: gold storage is off.
    pub storage: String,
    /// A depositor at or above this much gold deposits on its town trip...
    pub trigger: u64,
    /// ...down to this much.
    pub keep: u64,
    /// The storage character accepts only these names (empty: every character this deck runs).
    pub allow: Vec<String>,
    /// Items too: what a depositor's town round would put in the warehouse (town_round.rs
    /// `for_keeper`) goes to the storage character at the end of the round instead, when it runs in
    /// this process and takes items as the round starts (bot.rs `items_to_keeper`; else the
    /// warehouse takes them); what does not go across stays in the bag for the next trip, as gold
    /// does. Off by default: gold only.
    pub items: bool,
    /// Items on: the storage character takes what it holds to its own warehouse when fewer bag slots
    /// than this are free (12: one full exchange).
    pub keep_free: u64,
}

impl Default for GoldSettings {
    fn default() -> Self {
        GoldSettings { storage: String::new(), trigger: 1_000_000_000, keep: 100_000_000, allow: vec![], items: false, keep_free: SLOTS as u64 }
    }
}

pub fn settings_path() -> Option<PathBuf> {
    crate::paths::data_dir().map(|d| d.join("gold-storage.json"))
}

fn names(s: &str) -> Vec<String> {
    s.split([',', ';', '\n']).map(str::trim).filter(|n| !n.is_empty()).map(String::from).collect()
}

impl GoldSettings {
    pub fn on(&self) -> bool {
        !self.storage.trim().is_empty()
    }
    pub fn is_storage(&self, name: &str) -> bool {
        self.on() && self.storage.trim().eq_ignore_ascii_case(name)
    }
    pub fn from_json(v: &Value) -> GoldSettings {
        let d = GoldSettings::default();
        let n = |k: &str, d: u64| v[k].as_u64().or_else(|| v[k].as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(d);
        GoldSettings {
            storage: v["storage"].as_str().unwrap_or("").trim().to_string(),
            trigger: n("trigger", d.trigger),
            keep: n("keep", d.keep),
            allow: match &v["allow"] {
                Value::String(s) => names(s),
                Value::Array(a) => a.iter().filter_map(Value::as_str).flat_map(names).collect(),
                _ => vec![],
            },
            items: v["items"].as_bool().unwrap_or(false),
            keep_free: n("keepFree", d.keep_free),
        }
    }
    pub fn json(&self) -> Value {
        json!({ "storage": self.storage, "trigger": self.trigger, "keep": self.keep, "allow": self.allow.join(", "), "items": self.items, "keepFree": self.keep_free })
    }
    /// The settings the deck may save: a name the game could have, and a trigger above the keep.
    pub fn check(&self) -> Result<()> {
        let n = self.storage.trim();
        if n.chars().count() > 32 || n.chars().any(|c| c.is_control() || c == ',') {
            bail!("That is not a character name.");
        }
        if self.trigger <= self.keep {
            bail!("The trigger must be above the amount kept.");
        }
        if self.keep_free > 96 {
            bail!("The free bag slots to keep must be 96 or fewer.");
        }
        if self.allow.iter().any(|a| a.chars().count() > 32) {
            bail!("A name on the allow list is too long.");
        }
        Ok(())
    }
}

pub fn load() -> GoldSettings {
    settings_path()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| GoldSettings::from_json(&v))
        .unwrap_or_default()
}

pub fn save(s: &GoldSettings) -> Result<()> {
    save_keeping(s, &Value::Null)
}

/// gold-storage.json as it is, with the fields a newer deck wrote that this build does not know
/// (an empty object when there is none).
pub fn raw() -> Value {
    settings_path()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// The fields of `extra` this build does not know (plain values only, not the dialog's own
/// `characters` and `warning`), kept beside the settings: a deck newer than this nix-fleet sends
/// its settings whole, and they come back unchanged in the status.
pub fn unknown_fields(extra: &Value) -> serde_json::Map<String, Value> {
    let known = GoldSettings::default().json();
    extra
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| known.get(k.as_str()).is_none() && !matches!(k.as_str(), "characters" | "warning") && k.len() <= 64)
        .filter(|(_, v)| v.is_boolean() || v.is_number() || v.as_str().is_some_and(|s| s.len() <= 1024))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The settings whole, as the deck and nix-fleet compare them: load() and the fields this build
/// does not know, as they are in the file.
pub fn settings_json() -> Value {
    let mut doc = unknown_fields(&raw());
    if let Value::Object(known) = load().json() {
        doc.extend(known);
    }
    Value::Object(doc)
}

/// save, keeping `extra`'s fields this build does not know (unknown_fields).
pub fn save_keeping(s: &GoldSettings, extra: &Value) -> Result<()> {
    s.check()?;
    let Some(file) = settings_path() else { bail!("LOCALAPPDATA is not set") };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut doc = unknown_fields(extra);
    if let Value::Object(known) = s.json() {
        doc.extend(known);
    }
    let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&Value::Object(doc))?)?;
    std::fs::rename(&tmp, &file)?;
    Ok(())
}

// ───────────────────────────── this process's registry ─────────────────────────────
// The characters of one deck run in one process (fleet.rs): a depositor says here how much gold
// and which items it is about to hand over, which is both the storage character's allow list by
// default and what it checks; the deck's "Deposit gold now" asks here; the storage character
// says here that it is online and whether it is busy.

/// What a depositor announced for one exchange: the gold, and the items as (reference, quantity).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Manifest {
    pub gold: u64,
    pub items: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Registry {
    /// depositor (lower case) → (storage, what, when).
    announced: HashMap<String, (String, Manifest, Instant)>,
    /// Characters asked from the deck to deposit now (lower case).
    asked: HashSet<String>,
    /// Storage characters of this process (lower case): last seen, whom they exchange with, where
    /// they stand, how many bag slots they have free.
    keepers: HashMap<String, (Instant, Option<String>, Pos, usize)>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(Default::default)
}

const ANNOUNCE_FOR: Duration = Duration::from_secs(300);

/// A gold-only exchange announced.
pub fn announce(depositor: &str, storage: &str, amount: u64, now: Instant) {
    announce_offer(depositor, storage, Manifest { gold: amount, items: vec![] }, now);
}
pub fn announce_offer(depositor: &str, storage: &str, what: Manifest, now: Instant) {
    registry().lock().unwrap().announced.insert(depositor.to_lowercase(), (storage.to_lowercase(), what, now));
}
pub fn withdraw(depositor: &str) {
    registry().lock().unwrap().announced.remove(&depositor.to_lowercase());
}
/// The gold `depositor` announced it hands `storage`, if it did within the last five minutes.
pub fn announced(depositor: &str, storage: &str, now: Instant) -> Option<u64> {
    announced_offer(depositor, storage, now).map(|m| m.gold)
}
/// Everything `depositor` announced it hands `storage`, if it did within the last five minutes.
pub fn announced_offer(depositor: &str, storage: &str, now: Instant) -> Option<Manifest> {
    let r = registry().lock().unwrap();
    r.announced
        .get(&depositor.to_lowercase())
        .filter(|(s, _, at)| *s == storage.to_lowercase() && now.saturating_duration_since(*at) < ANNOUNCE_FOR)
        .map(|(_, what, _)| what.clone())
}
/// The deck's "Deposit gold now" for a character.
pub fn ask_deposit(name: &str) {
    registry().lock().unwrap().asked.insert(name.to_lowercase());
}
pub fn take_ask(name: &str) -> bool {
    registry().lock().unwrap().asked.remove(&name.to_lowercase())
}
pub fn keeper_alive(name: &str, busy_with: Option<String>, at: Pos, free: usize, now: Instant) {
    registry().lock().unwrap().keepers.insert(name.to_lowercase(), (now, busy_with, at, free));
}
/// Where the storage character of this process stands (seen within 10 s): a depositor that does
/// not see it yet walks there (the game shows only nearby players; a town is larger than that).
pub fn keeper_at(storage: &str, now: Instant) -> Option<Pos> {
    let r = registry().lock().unwrap();
    r.keepers.get(&storage.to_lowercase()).filter(|(at, ..)| now.saturating_duration_since(*at) < Duration::from_secs(10)).map(|(_, _, p, _)| *p)
}
/// The storage character's free bag slots (seen within 10 s): an item needs one there (the swap
/// grants each into a slot of its own), so no more items are handed over than this.
pub fn keeper_free(storage: &str, now: Instant) -> Option<usize> {
    let r = registry().lock().unwrap();
    r.keepers.get(&storage.to_lowercase()).filter(|(at, ..)| now.saturating_duration_since(*at) < Duration::from_secs(10)).map(|(.., f)| *f)
}
/// The storage character is exchanging with someone else than `me` (seen within 10 s).
pub fn keeper_busy(storage: &str, me: &str, now: Instant) -> Option<String> {
    let r = registry().lock().unwrap();
    r.keepers
        .get(&storage.to_lowercase())
        .filter(|(at, ..)| now.saturating_duration_since(*at) < Duration::from_secs(10))
        .and_then(|(_, b, ..)| b.clone())
        .filter(|b| !b.eq_ignore_ascii_case(me))
}

// ───────────────────────────── helpers ─────────────────────────────

/// world/geometry.go SamePlaneAdjacent: both outdoors on adjacent sectors, or the same dungeon.
pub fn same_plane_adjacent(a: u16, b: u16) -> bool {
    let dungeon = |r: u16| r & 0x8000 != 0;
    if dungeon(a) || dungeon(b) {
        return a == b;
    }
    let (ax, az, bx, bz) = ((a & 0xff) as i32, ((a >> 8) & 0x7f) as i32, (b & 0xff) as i32, ((b >> 8) & 0x7f) as i32);
    (ax - bx).abs() <= 1 && (az - bz).abs() <= 1
}

/// A player in view by name: (gid, position).
pub fn find_player(w: &World, name: &str) -> Option<(u32, Pos)> {
    w.ents.iter().find(|(_, e)| e.kind == Kind::Player && e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name))).map(|(g, e)| (*g, e.pos))
}

fn player_name(w: &World, gid: u32) -> Option<String> {
    w.ents.get(&gid).filter(|e| e.kind == Kind::Player).and_then(|e| e.name.as_deref()).map(String::from)
}

pub fn gold_text(g: u64) -> String {
    let s = g.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ───────────────────────────── the depositor ─────────────────────────────

/// The whole deposit gives up after this.
pub const DEPOSIT_TIMEOUT: Duration = Duration::from_secs(180);
/// The storage character not in view this long after the deposit starts: no deposit this trip.
const FIND_FOR: Duration = Duration::from_secs(10);
const WALK_FOR: Duration = Duration::from_secs(60);
const MOVE_EVERY: Duration = Duration::from_secs(3);
/// The server keeps a request 30 s (item/exchange/exchange.go:30-32).
const REQUEST_ANSWER: Duration = Duration::from_secs(40);
const BUSY_RETRY: Duration = Duration::from_secs(5);
const STEP_ANSWER: Duration = Duration::from_secs(15);
const LOCK_FOR: Duration = Duration::from_secs(60);
const GOLD_CHECK: Duration = Duration::from_secs(10);

/// An item the depositor hands over: where it lies and what it is. It goes only while that bag
/// slot still holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Handover {
    pub slot: u8,
    pub ref_id: u32,
    pub qty: u32,
    pub name: String,
}

impl Handover {
    fn in_bag(&self, w: &World) -> bool {
        w.bag.get(&self.slot).is_some_and(|s| s.ref_id == self.ref_id && s.qty.max(1) == self.qty.max(1))
    }
}

/// One exchange: what goes onto our side, and the gold before it.
#[derive(Debug, Clone, PartialEq)]
struct Chunk {
    gold: u64,
    items: Vec<Handover>,
    before: u64,
    /// The storage character's free bag slots when it was made.
    room: usize,
}

impl Chunk {
    fn manifest(&self) -> Manifest {
        Manifest { gold: self.gold, items: self.items.iter().map(|i| (i.ref_id, i.qty.max(1))).collect() }
    }
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// "1,000", "3 items" or "1,000 gold and 3 items".
fn handed(gold: u64, items: usize) -> String {
    match (gold, items) {
        (g, 0) => gold_text(g),
        (0, n) => plural(n, "item"),
        (g, n) => format!("{} gold and {}", gold_text(g), plural(n, "item")),
    }
}

/// "1 Leopard Shoulder, 3 Ancient Scroll": counts added up by name, the first five, then how many more.
pub fn item_list<'a>(items: impl IntoIterator<Item = (&'a str, u32)>) -> String {
    let mut sum: Vec<(&str, u32)> = vec![];
    for (n, q) in items {
        match sum.iter_mut().find(|(m, _)| *m == n) {
            Some(e) => e.1 = e.1.saturating_add(q),
            None => sum.push((n, q)),
        }
    }
    let all: Vec<String> = sum.iter().map(|(n, q)| format!("{q} {n}")).collect();
    match all.len() {
        0..=5 => all.join(", "),
        n => format!("{} and {} more", all[..5].join(", "), n - 5),
    }
}

/// `handed` with the items by name.
fn handed_named<'a>(gold: u64, items: impl IntoIterator<Item = (&'a str, u32)>) -> String {
    match (gold, item_list(items)) {
        (g, l) if l.is_empty() => gold_text(g),
        (0, l) => l,
        (g, l) => format!("{} gold and {l}", gold_text(g)),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Find { since: Instant, walking: Option<Instant>, moved: Option<Instant> },
    Wait { until: Instant },
    Request { sent: Instant, gid: u32, chunk: Chunk },
    /// The item `idx` of the chunk was put on the table; `refusals`: World.item_refusals then.
    Items { sent: Instant, idx: usize, refusals: u64, chunk: Chunk },
    Gold { sent: Instant, answers: u64, refusals: u64, chunk: Chunk },
    Confirm { sent: Instant, chunk: Chunk },
    Lock { since: Instant, chunk: Chunk },
    Approve { sent: Instant, chunk: Chunk },
    Check { since: Instant, chunk: Chunk },
}

impl Phase {
    fn chunk(&self) -> Option<&Chunk> {
        match self {
            Phase::Find { .. } | Phase::Wait { .. } => None,
            Phase::Request { chunk, .. }
            | Phase::Items { chunk, .. }
            | Phase::Gold { chunk, .. }
            | Phase::Confirm { chunk, .. }
            | Phase::Lock { chunk, .. }
            | Phase::Approve { chunk, .. }
            | Phase::Check { chunk, .. } => Some(chunk),
        }
    }
}

/// What the depositor does this tick.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Send(Frame),
    Move(Pos),
    Wait,
    /// Finished: a last frame (a cancel), the event line, and the gold handed over.
    Done { send: Option<Frame>, note: String, deposited: u64 },
}

/// One deposit: gold above `keep` (when `gold_due`) and `items` to the storage character, in
/// exchanges of at most u32::MAX gold and 12 items.
#[derive(Debug, Clone)]
pub struct Deposit {
    pub storage: String,
    pub keep: u64,
    pub total: u64,
    pub deposited: u64,
    gold_due: bool,
    /// The items still to hand over (a refused one is dropped for this trip).
    items: Vec<Handover>,
    pub items_total: usize,
    pub items_given: usize,
    /// Exchanges it should take (for the log).
    planned: u64,
    full_noted: bool,
    /// The storage character's free bag slots after our last swap: its own count in the registry
    /// may still be from before it (it ticks on its own), so the smaller of the two counts.
    room_left: Option<usize>,
    /// Exchanges that swapped (the summary; `exchanges` counts the requests).
    swaps: u32,
    started: Instant,
    phase: Phase,
    /// The World.exchange seq read up to.
    seen: u64,
    exchanges: u32,
    too_far: u32,
    busy_noted: bool,
    /// References the game would not put on the table as untradeable (0x3A), for the bot to take:
    /// from then on the warehouse stores them (town_round.rs `Round::tradeable`).
    pub untradeable: Vec<u32>,
    /// Lines for the bot's event log.
    pub notes: Vec<String>,
}

impl Deposit {
    /// A gold deposit down to `keep`.
    pub fn new(storage: &str, gold: u64, keep: u64, now: Instant) -> Deposit {
        Deposit::with_items(storage, gold, keep, true, vec![], now)
    }

    /// The gold above `keep` when `gold_due`, and these items.
    pub fn with_items(storage: &str, gold: u64, keep: u64, gold_due: bool, items: Vec<Handover>, now: Instant) -> Deposit {
        let total = if gold_due { gold.saturating_sub(keep) } else { 0 };
        let all = items.len();
        Deposit {
            storage: storage.to_string(),
            keep,
            total,
            deposited: 0,
            gold_due,
            items_total: all,
            planned: total.div_ceil(MAX_CHUNK).max(all.div_ceil(SLOTS) as u64),
            items,
            items_given: 0,
            full_noted: false,
            room_left: None,
            swaps: 0,
            started: now,
            phase: Phase::Find { since: now, walking: None, moved: None },
            seen: 0,
            exchanges: 0,
            too_far: 0,
            busy_noted: false,
            untradeable: vec![],
            notes: vec![],
        }
    }

    fn done(&mut self, w: &World, cancel: bool, why: &str) -> Act {
        crate::exchange::withdraw(&w.me.name);
        let note = if self.deposited > 0 || self.items_given > 0 {
            format!("gold storage: deposited {} of {} to {}; the rest stays this trip ({why})", handed(self.deposited, self.items_given), handed(self.total, self.items_total), self.storage)
        } else {
            format!("gold storage: no deposit this trip: {why}; trying again next town trip")
        };
        Act::Done { send: (cancel && w.exchange.partner.is_some()).then(cancel_frame), note, deposited: self.deposited }
    }

    pub fn tick(&mut self, w: &World, now: Instant) -> Act {
        let in_session = !matches!(self.phase, Phase::Find { .. } | Phase::Wait { .. } | Phase::Request { .. });
        if now.saturating_duration_since(self.started) > DEPOSIT_TIMEOUT {
            let storage = self.storage.clone();
            return self.done(w, in_session, &format!("no answer from {storage} within {} minutes", DEPOSIT_TIMEOUT.as_secs() / 60));
        }
        let x = &w.exchange;
        // The session ended under way (the partner cancelled, a teleport, a failure).
        if in_session && !matches!(self.phase, Phase::Check { .. }) {
            if let Some((seq, r)) = x.ended.filter(|(s, _)| *s > self.seen) {
                self.seen = seq;
                let why = match r {
                    Ok(()) if matches!(self.phase, Phase::Approve { .. }) => None,
                    Ok(()) => Some("the exchange ended before it was approved".to_string()),
                    Err(c) => Some(format!("the exchange with {} ended: {}", self.storage, code_text(c))),
                };
                if let Some(why) = why {
                    return self.done(w, false, &why);
                }
                // Done: the gold check.
                if let Some(chunk) = self.phase.chunk().cloned() {
                    self.phase = Phase::Check { since: now, chunk };
                }
            }
            // Our own list could not be read after an item went on (an item this client has no
            // reference for, or a garbled row): that item is dropped for this trip like a refused
            // one, and the exchange is cancelled and tried again without it.
            if let Phase::Items { idx, chunk, .. } = &self.phase {
                if x.partner.is_some() && x.own_unread() {
                    let gone = chunk.items.get(*idx).cloned();
                    if let Some(g) = &gone {
                        self.items.retain(|i| i.slot != g.slot);
                        self.notes.push(format!("gold storage: the game's list of our side could not be read after {} went on; it stays in the bag", g.name));
                    }
                    withdraw(&w.me.name);
                    self.phase = Phase::Wait { until: now + BUSY_RETRY };
                    return Act::Send(cancel());
                }
            }
            // Nothing may ever come back across, and nothing of ours but what this exchange
            // hands over goes onto the table.
            let ours = |o: &Offered| self.phase.chunk().is_some_and(|c| c.items.iter().any(|i| Some(i.slot) == o.bag_slot));
            let stray = x.own_unread() || !x.own_offer.iter().all(ours);
            if x.partner.is_some() && (x.partner_items > 0 || x.partner_gold > 0 || stray) {
                return self.done(w, true, &format!("{}'s side or ours was not as it should be (items or gold where none belong)", self.storage));
            }
        }
        match self.phase.clone() {
            Phase::Find { since, walking, moved } => {
                let gold = if self.gold_due && w.me.gold > self.keep { (w.me.gold - self.keep).min(MAX_CHUNK) } else { 0 };
                // No more items than the storage character has bag slots for (it says so here).
                let room = keeper_free(&self.storage, now).unwrap_or(SLOTS).min(self.room_left.unwrap_or(usize::MAX));
                let waiting = self.items.iter().filter(|i| i.in_bag(w)).count();
                let items: Vec<Handover> = self.items.iter().filter(|i| i.in_bag(w)).take(room.min(SLOTS)).cloned().collect();
                if room == 0 && waiting > 0 && !std::mem::replace(&mut self.full_noted, true) {
                    self.notes.push(format!(
                        "gold storage: {} takes no items now (its bag is full); {} {} for the next town trip",
                        self.storage,
                        plural(waiting, "item"),
                        if waiting == 1 { "stays" } else { "stay" }
                    ));
                }
                if gold == 0 && items.is_empty() {
                    let why = if self.deposited > 0 || self.items_given > 0 {
                        "done".to_string()
                    } else if room == 0 && waiting > 0 {
                        format!("{} takes no items now (its bag is full)", self.storage)
                    } else if self.items_total > 0 {
                        "the items are no longer in the bag".to_string()
                    } else {
                        format!("{} gold is not above the {} kept", gold_text(w.me.gold), gold_text(self.keep))
                    };
                    return self.finish(w, &why);
                }
                let Some((gid, at)) = find_player(w, &self.storage) else {
                    // Out of sight but standing in this process: walk to where it stands.
                    if let Some(at) = keeper_at(&self.storage, now).filter(|p| same_plane_adjacent(w.me.pos.region, p.region) || w.me.pos.dist(p).is_some_and(|d| d < 3000.0)) {
                        let walking = walking.unwrap_or(now);
                        if now.saturating_duration_since(walking) > WALK_FOR {
                            let storage = self.storage.clone();
                            return self.done(w, false, &format!("could not get {storage} into view ({} away)", w.me.pos.dist(&at).unwrap_or(0.0).round()));
                        }
                        if moved.is_none_or(|t| now.saturating_duration_since(t) >= MOVE_EVERY) {
                            if moved.is_none() {
                                self.notes.push(format!("gold storage: walking to {} ({} away, not in view yet)", self.storage, w.me.pos.dist(&at).unwrap_or(0.0).round()));
                            }
                            self.phase = Phase::Find { since: now, walking: Some(walking), moved: Some(now) };
                            return Act::Move(crate::cmd::toward(&at, &w.me.pos, APPROACH * 0.6));
                        }
                        self.phase = Phase::Find { since: now, walking: Some(walking), moved };
                        return Act::Wait;
                    }
                    if now.saturating_duration_since(since) >= FIND_FOR {
                        let storage = self.storage.clone();
                        return self.done(w, false, &format!("{storage} is not in view (offline or in another town)"));
                    }
                    return Act::Wait;
                };
                let d = w.me.pos.dist(&at).unwrap_or(f32::INFINITY);
                if d > APPROACH || !same_plane_adjacent(w.me.pos.region, at.region) {
                    let walking = walking.unwrap_or(now);
                    if now.saturating_duration_since(walking) > WALK_FOR {
                        let storage = self.storage.clone();
                        return self.done(w, false, &format!("could not get within reach of {storage} ({} away)", d.round()));
                    }
                    if moved.is_none_or(|t| now.saturating_duration_since(t) >= MOVE_EVERY) {
                        if moved.is_none() {
                            self.notes.push(format!("gold storage: walking up to {} ({} away)", self.storage, d.round()));
                        }
                        self.phase = Phase::Find { since, walking: Some(walking), moved: Some(now) };
                        return Act::Move(crate::cmd::toward(&at, &w.me.pos, APPROACH * 0.6));
                    }
                    self.phase = Phase::Find { since, walking: Some(walking), moved };
                    return Act::Wait;
                }
                if let Some(other) = keeper_busy(&self.storage, &w.me.name, now) {
                    if !std::mem::replace(&mut self.busy_noted, true) {
                        self.notes.push(format!("gold storage: {} is busy with {other}; waiting", self.storage));
                    }
                    self.phase = Phase::Wait { until: now + BUSY_RETRY };
                    return Act::Wait;
                }
                let chunk = Chunk { gold, items, before: w.me.gold, room };
                announce_offer(&w.me.name, &self.storage, chunk.manifest(), now);
                self.exchanges += 1;
                self.notes.push(format!(
                    "gold storage: asking {} to exchange; handing over {}{}",
                    self.storage,
                    handed_named(chunk.gold, chunk.items.iter().map(|i| (i.name.as_str(), i.qty))),
                    if self.planned > 1 { format!(" (exchange {} of {})", self.exchanges, self.planned.max(self.exchanges as u64)) } else { String::new() }
                ));
                self.seen = w.exchange.seq;
                self.phase = Phase::Request { sent: now, gid, chunk };
                Act::Send(request(gid))
            }
            Phase::Wait { until } => {
                if now >= until {
                    self.phase = Phase::Find { since: now, walking: None, moved: None };
                }
                Act::Wait
            }
            Phase::Request { sent, gid, chunk } => {
                match x.request_answer.filter(|(s, _)| *s > self.seen) {
                    Some((seq, Ok(partner))) if partner == gid => {
                        self.seen = seq;
                        // The items first, one per answer, then the gold.
                        match chunk.items.first() {
                            Some(first) => {
                                let f = put_item(first.slot);
                                self.phase = Phase::Items { sent: now, idx: 0, refusals: w.item_refusals, chunk };
                                Act::Send(f)
                            }
                            None => self.gold_next(w, now, chunk),
                        }
                    }
                    Some((seq, Ok(_))) => {
                        self.seen = seq;
                        let storage = self.storage.clone();
                        self.done(w, true, &format!("the exchange opened with someone else than {storage}"))
                    }
                    Some((seq, Err(code))) => {
                        self.seen = seq;
                        withdraw(&w.me.name);
                        match code {
                            0x1E => {
                                if !std::mem::replace(&mut self.busy_noted, true) {
                                    self.notes.push(format!("gold storage: {} is busy; trying again in a moment", self.storage));
                                }
                                self.phase = Phase::Wait { until: now + BUSY_RETRY };
                                Act::Wait
                            }
                            0x04 if self.too_far < 3 => {
                                self.too_far += 1;
                                self.phase = Phase::Find { since: now, walking: None, moved: None };
                                Act::Wait
                            }
                            c => {
                                let storage = self.storage.clone();
                                self.done(w, false, &format!("{storage} did not take the exchange: {}", code_text(c)))
                            }
                        }
                    }
                    None if now.saturating_duration_since(sent) > REQUEST_ANSWER => {
                        let storage = self.storage.clone();
                        self.done(w, false, &format!("no answer from {storage} to the exchange request"))
                    }
                    None => Act::Wait,
                }
            }
            Phase::Items { sent, idx, refusals, mut chunk } => {
                let Some(want) = chunk.items.get(idx).cloned() else { return self.gold_next(w, now, chunk) };
                // On the table: the 0x3569 list of our side names its bag slot.
                if x.own_offer.iter().any(|o| o.bag_slot == Some(want.slot)) {
                    return self.next_item(w, now, idx + 1, chunk);
                }
                if w.item_refusals > refusals {
                    // Refused (0xB06D [2][code], say 0x3A: it cannot be traded): it stays in the
                    // bag, and the storage character hears the smaller list before it checks.
                    // Untradeable (the live references carry no CanTrade to tell beforehand): the
                    // warehouse takes it from the next trip on, rather than it being held back again.
                    chunk.items.remove(idx);
                    self.items.retain(|i| i.slot != want.slot);
                    let code = w.last_inventory_error.unwrap_or(0);
                    let untradeable = code == 0x3A;
                    if untradeable && !self.untradeable.contains(&want.ref_id) {
                        self.untradeable.push(want.ref_id);
                    }
                    self.notes.push(format!(
                        "gold storage: the game would not put {} on the table ({}); it stays in the bag{}",
                        want.name,
                        code_text(code),
                        if untradeable { ", and the warehouse takes it from the next trip on" } else { " until the next trip" }
                    ));
                    announce_offer(&w.me.name, &self.storage, chunk.manifest(), now);
                    return self.next_item(w, now, idx, chunk);
                }
                if now.saturating_duration_since(sent) > STEP_ANSWER {
                    return self.done(w, true, &format!("the game did not answer {} put on the table", want.name));
                }
                Act::Wait
            }
            Phase::Gold { sent, answers, refusals, chunk } => {
                if x.own_gold == chunk.gold {
                    // Gold only: confirmed as before items existed; with items, the list check.
                    if chunk.items.is_empty() {
                        self.phase = Phase::Confirm { sent: now, chunk };
                        return Act::Send(confirm());
                    }
                    return self.confirm_table(w, now, chunk);
                }
                // Answered (0xB06D) without our gold on the table: refused ([2][code]). After items
                // only a refusal counts: the last item's [1][4] answer can come after its list row
                // (which moved us here), so a success answer may still be on its way.
                let refused = if chunk.items.is_empty() { w.answers > answers } else { w.item_refusals > refusals };
                if refused {
                    return self.done(w, true, &format!("the game did not take the gold onto the table ({:#04x})", w.last_inventory_error.unwrap_or(0)));
                }
                if now.saturating_duration_since(sent) > STEP_ANSWER {
                    return self.done(w, true, "the game did not answer the gold put on the table");
                }
                Act::Wait
            }
            Phase::Confirm { sent, chunk } => match x.confirm_answer {
                Some((_, 0)) => {
                    self.phase = Phase::Lock { since: now, chunk };
                    Act::Wait
                }
                Some((_, c)) => self.done(w, true, &format!("the game refused the confirm: {}", code_text(c))),
                None if now.saturating_duration_since(sent) > STEP_ANSWER => self.done(w, true, "the game did not answer the confirm"),
                None => Act::Wait,
            },
            Phase::Lock { since, chunk } => {
                if x.partner_locked {
                    self.phase = Phase::Approve { sent: now, chunk };
                    return Act::Send(approve());
                }
                if now.saturating_duration_since(since) > LOCK_FOR {
                    let storage = self.storage.clone();
                    return self.done(w, true, &format!("{storage} did not confirm the exchange"));
                }
                Act::Wait
            }
            Phase::Approve { sent, .. } => {
                if let Some((_, c)) = x.approve_answer.filter(|(_, c)| *c != 0) {
                    return self.done(w, true, &format!("the game refused the approval: {}", code_text(c)));
                }
                if now.saturating_duration_since(sent) > LOCK_FOR {
                    let storage = self.storage.clone();
                    return self.done(w, true, &format!("{storage} did not approve the exchange"));
                }
                Act::Wait
            }
            // The gold the game reports after the swap (0x30B3). The items were checked on the table
            // before the confirm (confirm_table); the swap's 0x3272 is the game's word that they went.
            Phase::Check { since, chunk } => {
                let expect = chunk.before.saturating_sub(chunk.gold);
                if w.me.gold == expect {
                    self.deposited += chunk.gold;
                    self.items_given += chunk.items.len();
                    self.swaps += 1;
                    if !chunk.items.is_empty() {
                        self.room_left = Some(chunk.room.saturating_sub(chunk.items.len()));
                    }
                    withdraw(&w.me.name);
                    self.notes.push(format!(
                        "gold storage: handed {} to {}; gold {} → {}",
                        handed_named(chunk.gold, chunk.items.iter().map(|i| (i.name.as_str(), i.qty))),
                        self.storage,
                        gold_text(chunk.before),
                        gold_text(w.me.gold)
                    ));
                    self.phase = Phase::Find { since: now, walking: None, moved: None };
                    return Act::Wait;
                }
                if now.saturating_duration_since(since) > GOLD_CHECK {
                    withdraw(&w.me.name);
                    let note = format!(
                        "gold storage: the gold did not drop by exactly {} (was {}, now {}, expected {}); no more deposits this trip",
                        gold_text(chunk.gold),
                        gold_text(chunk.before),
                        gold_text(w.me.gold),
                        gold_text(expect)
                    );
                    return Act::Done { send: None, note, deposited: self.deposited };
                }
                Act::Wait
            }
        }
    }

    /// The next item of the chunk onto the table, or the gold once all are there.
    fn next_item(&mut self, w: &World, now: Instant, idx: usize, chunk: Chunk) -> Act {
        match chunk.items.get(idx) {
            Some(i) => {
                let f = put_item(i.slot);
                self.phase = Phase::Items { sent: now, idx, refusals: w.item_refusals, chunk };
                Act::Send(f)
            }
            None => self.gold_next(w, now, chunk),
        }
    }

    /// The gold onto the table (none: straight to the confirm). With nothing at all on the table
    /// (every item refused, no gold due) the exchange is cancelled and the next one tried.
    fn gold_next(&mut self, w: &World, now: Instant, chunk: Chunk) -> Act {
        if chunk.gold > 0 {
            let f = put_gold(chunk.gold as u32);
            self.phase = Phase::Gold { sent: now, answers: w.answers, refusals: w.item_refusals, chunk };
            return Act::Send(f);
        }
        if chunk.items.is_empty() {
            withdraw(&w.me.name);
            self.phase = Phase::Wait { until: now + BUSY_RETRY };
            return Act::Send(cancel());
        }
        self.confirm_table(w, now, chunk)
    }

    /// The confirm, once the game's list of our side (0x3569) holds exactly this chunk: each bag
    /// slot with its reference and count, and nothing else. This is the check of what goes
    /// across: after the swap the game sends no bag rows, so the bag can only be read from our
    /// own model (swap_bags) and proves nothing.
    fn confirm_table(&mut self, w: &World, now: Instant, chunk: Chunk) -> Act {
        let x = &w.exchange;
        let listed: Vec<(u8, u32, u32)> = {
            let mut v: Vec<_> = x.own_offer.iter().map(|o| (o.bag_slot.unwrap_or(u8::MAX), o.item.ref_id, o.item.qty.max(1))).collect();
            v.sort_unstable();
            v
        };
        let mut planned: Vec<(u8, u32, u32)> = chunk.items.iter().map(|i| (i.slot, i.ref_id, i.qty.max(1))).collect();
        planned.sort_unstable();
        if x.own_unread() || listed != planned || x.own_gold != chunk.gold {
            return self.done(w, true, "the game's list of our side does not hold exactly what was put on it");
        }
        self.phase = Phase::Confirm { sent: now, chunk };
        Act::Send(confirm())
    }

    fn finish(&mut self, w: &World, why: &str) -> Act {
        withdraw(&w.me.name);
        if self.deposited == 0 && self.items_given == 0 {
            return Act::Done { send: None, note: format!("gold storage: nothing to deposit ({why})"), deposited: 0 };
        }
        Act::Done {
            send: None,
            note: format!("gold storage: deposited {} to {} in {}; {} kept", handed(self.deposited, self.items_given), self.storage, plural(self.swaps as usize, "exchange"), gold_text(w.me.gold)),
            deposited: self.deposited,
        }
    }
}

fn cancel_frame() -> Frame {
    cancel()
}

// ───────────────────────────── the storage character ─────────────────────────────

/// A session this long without its end is cancelled.
const SESSION_FOR: Duration = Duration::from_secs(90);
/// A request we accepted whose window never opened is forgotten after this.
const ACCEPTED_FOR: Duration = Duration::from_secs(40);

#[derive(Debug, Clone)]
struct Session {
    #[allow(dead_code)]
    gid: u32,
    name: String,
    /// The World.exchange seq it opened at.
    opened: u64,
    since: Instant,
    confirmed: bool,
    approved: bool,
    cancelled: bool,
    gold_before: u64,
    amount: u64,
    /// The partner's items by name and count.
    items: Vec<(String, u32)>,
}

/// After a swap: the gold before, the gold and the number of items received, from whom, since when.
#[derive(Debug, Clone)]
struct Received {
    before: u64,
    amount: u64,
    items: Vec<(String, u32)>,
    name: String,
    at: Instant,
}

fn item_name(refs: &RefView, ref_id: u32) -> String {
    refs.item(ref_id).map(|i| i.name.to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("item {ref_id}"))
}

/// (reference, quantity) of each listed item, sorted: two lists hold the same items when these match.
fn listed(offer: &[Offered]) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = offer.iter().map(|o| (o.item.ref_id, o.item.qty.max(1))).collect();
    v.sort_unstable();
    v
}

/// The first listed item the manifest does not cover (each announced item covers one).
fn unannounced<'a>(offer: &'a [Offered], manifest: &[(u32, u32)]) -> Option<&'a Offered> {
    let mut left = manifest.to_vec();
    offer.iter().find(|o| match left.iter().position(|m| *m == (o.item.ref_id, o.item.qty.max(1))) {
        Some(k) => {
            left.swap_remove(k);
            false
        }
        None => true,
    })
}

/// The storage character's side of the exchange.
#[derive(Debug, Clone, Default)]
pub struct Keeper {
    seen: u64,
    accepted: Option<(u32, String, Instant)>,
    session: Option<Session>,
    /// The gold check after a swap.
    check: Option<Received>,
    /// Items on, but it takes none now (its bag and its warehouse are full): why. Gold goes on.
    pub items_closed: Option<String>,
    pub notes: Vec<String>,
    /// Gold received and checked since the bot last took it (stats.rs Counter::handed).
    pub received: u64,
}

impl Keeper {
    /// Away (its warehouse trip): every request is refused, so depositors try again next trip.
    pub fn refuse_prompt(&mut self, w: &World, why: &str) -> Option<Frame> {
        let (seq, gid) = w.exchange.prompt.filter(|(s, _)| *s > self.seen)?;
        self.seen = seq;
        let who = player_name(w, gid).unwrap_or_else(|| format!("gid {gid}"));
        self.notes.push(format!("gold storage: refused an exchange with {who}: {why}"));
        Some(answer(false))
    }

    /// Exchanging with someone now (for the registry).
    pub fn busy_with(&self) -> Option<String> {
        self.session.as_ref().map(|s| s.name.clone()).or_else(|| self.accepted.as_ref().map(|a| a.1.clone()))
    }

    fn allowed(&self, name: &str, me: &str, allow: &[String], now: Instant) -> Result<u64, String> {
        if !allow.is_empty() && !allow.iter().any(|a| a.eq_ignore_ascii_case(name)) {
            return Err(format!("{name} is not on the allow list"));
        }
        announced(name, me, now).ok_or_else(|| format!("{name} is not a character of this deck about to deposit"))
    }

    fn cancel(&mut self, why: String) -> Option<Frame> {
        let s = self.session.as_mut()?;
        if s.cancelled {
            return None;
        }
        s.cancelled = true;
        self.notes.push(format!("gold storage: cancelled the exchange with {}: {why}", s.name));
        Some(cancel())
    }

    /// The gold check after a swap (0x30B3 follows 0x3272 when gold went across); the items took
    /// their bag slots with the swap itself (swap_bags).
    fn check_gold(&mut self, w: &World, now: Instant) {
        if let Some(c) = self.check.clone() {
            if w.me.gold == c.before + c.amount {
                self.notes.push(format!("gold storage: received {} from {}; gold {} → {}", handed_named(c.amount, c.items.iter().map(|(n, q)| (n.as_str(), *q))), c.name, gold_text(c.before), gold_text(w.me.gold)));
                self.received += c.amount;
                self.check = None;
            } else if now.saturating_duration_since(c.at) > GOLD_CHECK {
                self.notes.push(format!("gold storage: after the exchange with {} the gold is {} (was {}, {} expected)", c.name, gold_text(w.me.gold), gold_text(c.before), gold_text(c.before + c.amount)));
                self.check = None;
            }
        }
    }

    /// One tick. `items`: the deck takes items too (GoldSettings.items); off, any item offered is
    /// cancelled.
    pub fn tick(&mut self, w: &World, refs: &RefView, allow: &[String], items: bool, now: Instant) -> Option<Frame> {
        let x = &w.exchange;
        let me = w.me.name.clone();
        self.check_gold(w, now);
        // A request.
        if let Some((seq, gid)) = x.prompt.filter(|(s, _)| *s > self.seen) {
            self.seen = self.seen.max(seq);
            let name = player_name(w, gid);
            if self.accepted.as_ref().is_some_and(|a| now.saturating_duration_since(a.2) > ACCEPTED_FOR) {
                self.accepted = None;
            }
            let verdict = match &name {
                None => Err("a character not in view".to_string()),
                Some(_) if self.session.is_some() || self.accepted.is_some() || x.partner.is_some() => Err("busy with another exchange".to_string()),
                Some(n) => self.allowed(n, &me, allow, now).map(|_| ()),
            };
            let who = name.clone().unwrap_or_else(|| format!("gid {gid}"));
            return Some(match verdict {
                Ok(()) => {
                    self.notes.push(format!("gold storage: {who} asks to exchange; accepted"));
                    self.accepted = Some((gid, who, now));
                    answer(true)
                }
                Err(why) => {
                    self.notes.push(format!("gold storage: refused an exchange with {who}: {why}"));
                    answer(false)
                }
            });
        }
        // A window opened.
        if let Some(partner) = x.partner {
            if self.session.as_ref().is_none_or(|s| s.opened != x.opened) {
                let accepted = self.accepted.take();
                let fresh = |gid: u32, name: String| Session { gid, name, opened: x.opened, since: now, confirmed: false, approved: false, cancelled: false, gold_before: w.me.gold, amount: 0, items: vec![] };
                match accepted {
                    Some((gid, name, _)) if gid == partner => self.session = Some(fresh(gid, name)),
                    _ => {
                        let who = player_name(w, partner).unwrap_or_else(|| format!("gid {partner}"));
                        self.session = Some(fresh(partner, who.clone()));
                        return self.cancel(format!("an exchange with {who} it did not accept"));
                    }
                }
            }
        } else if let Some(s) = self.session.take() {
            // The session ended.
            let r = x.ended.filter(|(seq, _)| *seq > s.opened).map(|(_, r)| r).unwrap_or(Err(0x2B));
            match r {
                Ok(()) if s.approved => self.check = Some(Received { before: s.gold_before, amount: s.amount, items: s.items.clone(), name: s.name.clone(), at: now }),
                Ok(()) => self.notes.push(format!("gold storage: the exchange with {} ended unapproved", s.name)),
                Err(0) => {}
                Err(c) => self.notes.push(format!("gold storage: the exchange with {} ended: {}", s.name, code_text(c))),
            }
            self.check_gold(w, now);
            return None;
        }
        if self.accepted.as_ref().is_some_and(|a| now.saturating_duration_since(a.2) > ACCEPTED_FOR) {
            self.accepted = None;
        }
        let Some(s) = self.session.clone() else { return None };
        // Cancelled, or approved (the swap is the game's now; the depositor may already have
        // withdrawn its announcement): only the end is awaited.
        if s.cancelled || s.approved {
            return None;
        }
        if now.saturating_duration_since(s.since) > SESSION_FOR {
            return self.cancel("it took too long".into());
        }
        // Our side stays empty.
        if x.own_gold != 0 || x.own_items != 0 {
            return self.cancel("its own side is not empty".into());
        }
        // Theirs: items only when the deck takes them, each one announced, while it fills.
        if x.partner_items != 0 {
            if !items {
                return self.cancel(format!("{} offered items", s.name));
            }
            if let Some(why) = self.items_closed.clone() {
                return self.cancel(format!("{} offered items, but {why}", s.name));
            }
            if x.partner_unread() {
                return self.cancel(format!("{} offered an item this character cannot read", s.name));
            }
            let manifest = announced_offer(&s.name, &me, now).unwrap_or_default();
            if let Some(o) = unannounced(&x.partner_offer, &manifest.items) {
                return self.cancel(format!("{} offered {} ({}), which it did not announce", s.name, item_name(refs, o.item.ref_id), o.item.qty.max(1)));
            }
        }
        if !x.partner_locked {
            return None;
        }
        // Locked: the offer can no longer change (item/exchange/exchange.go:295-307).
        let expect = announced_offer(&s.name, &me, now);
        if x.partner_gold == 0 && x.partner_items == 0 {
            return self.cancel(format!("{} offered no gold{}", s.name, if items { " and no items" } else { "" }));
        }
        if expect.as_ref().map(|m| m.gold) != Some(x.partner_gold) {
            return self.cancel(format!(
                "{} offered {} gold, {}",
                s.name,
                gold_text(x.partner_gold),
                expect.map(|e| format!("not the {} it announced", gold_text(e.gold))).unwrap_or_else(|| "with nothing announced".into())
            ));
        }
        let manifest = expect.unwrap_or_default();
        let mut announced_items = manifest.items.clone();
        announced_items.sort_unstable();
        if x.partner_items as usize != x.partner_offer.len() || listed(&x.partner_offer) != announced_items {
            return self.cancel(format!(
                "{} offered {}, not the {} it announced",
                s.name,
                plural(x.partner_items as usize, "item"),
                plural(manifest.items.len(), "item")
            ));
        }
        // The swap needs a free bag slot for each incoming item (action/exchange.go grantAll);
        // without them the game fails the exchange, so it is cancelled here, saying why.
        let free = crate::town::open_slots(w).count();
        if free < x.partner_offer.len() {
            return self.cancel(format!("only {} free for {}", plural(free, "bag slot"), plural(x.partner_offer.len(), "item")));
        }
        if !s.confirmed {
            if let Some(m) = self.session.as_mut() {
                m.confirmed = true;
                m.amount = x.partner_gold;
                m.items = x.partner_offer.iter().map(|o| (item_name(refs, o.item.ref_id), o.item.qty.max(1))).collect();
            }
            return Some(confirm());
        }
        match x.confirm_answer {
            Some((_, 0)) if !s.approved => {
                if let Some(m) = self.session.as_mut() {
                    m.approved = true;
                }
                Some(approve())
            }
            Some((_, c)) if c != 0 => self.cancel(format!("the game refused the confirm: {}", code_text(c))),
            _ => None,
        }
    }
}
