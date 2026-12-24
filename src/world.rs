//! A bot's view of the game world, built from native packets.
//!
//! Only what a bot needs: the own character (vitals, progression, position), nearby entities
//! (kind, position, name, HP when known, alive/dead) and the bag. No scene, no UI state.
//!
//! Parts (object, item, movement and chat packets) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::{
    refs::RefView,
    wire::{Pos, Rd},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Monster,
    Npc,
    Cos,
    Structure,
    Player,
    Item,
    Teleport,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Monster => "monster",
            Kind::Npc => "npc",
            Kind::Cos => "cos",
            Kind::Structure => "structure",
            Kind::Player => "player",
            Kind::Item => "item",
            Kind::Teleport => "teleport",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entity {
    pub ref_id: u32,
    pub kind: Kind,
    pub pos: Pos,
    /// Only rows that carry their own name (players, named NPCs/pets); others use the ref name.
    pub name: Option<Box<str>>,
    pub hp: Option<u32>,
    pub dead: bool,
    /// Monster rarity (grade & 15): 0 normal, 1 champion, 3 giant, ...
    pub rarity: u8,
    /// Monster grade >> 4: 1 = party monster.
    pub aux: u8,
    /// Spawn attack flags; bit 16 = attackable.
    pub attack_flags: u32,
    /// Non-moving monster (`walkSpeed <= 0` and `runSpeed <= 0` in the spawn row): identifies stationary
    /// trap, dimension and tomb pillars.
    pub immobile: bool,
    pub gold: u32,
    /// Ground item owner (the owner's gid, as the client compares it), if any.
    pub owner: Option<u32>,
    /// A pet's (COS) owner gid.
    pub owner_gid: Option<u32>,
}

/// One of our COS records (0x3158): pickup pet = band 4.
#[derive(Debug, Clone, Default)]
pub struct Pet {
    pub ref_id: u32,
    pub band: u32,
    pub hp: u32,
    /// Bag capacity ("status" in the client); 0 = no bag.
    pub capacity: u8,
    pub bag: BTreeMap<u8, Slot>,
    pub dead: bool,
    pub command_mode: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Me {
    pub gid: u32,
    pub name: String,
    pub level: u32,
    pub exp: u64,
    /// The level and experience before a level-up whose experience has not come yet.
    pub leveled_from: Option<(u32, u64)>,
    pub skill_exp: u32,
    pub gold: u64,
    pub sp: u32,
    pub stat_points: u32,
    pub hp: u32,
    pub mp: u32,
    pub max_hp: u32,
    pub max_mp: u32,
    pub pos: Pos,
    pub dead: bool,
    pub walk: f32,
    /// localPlayerEntry.countryByte9c: 0 China, 1 Europe (sets the potion reuse lock).
    pub country: u8,
    /// Abnormal state bits (0x33A6 mask 4).
    pub abnormal: u32,
    pub run: f32,
    /// Mastery levels by mastery id (bootstrap character.masteries, 0xB165).
    pub masteries: std::collections::BTreeMap<u32, u32>,
    /// Strength and Intellect (bootstrap, 0x343C).
    pub strength: u32,
    pub intellect: u32,
    /// masteryTotalOverride (SRO_BETA_MASTERY): the total mastery allowance, when the server sets one.
    pub mastery_total: Option<u32>,
    /// localPlayerEntry.modelRef: the character's own model (race and sex).
    pub model_ref: u32,
}

/// The reference's low 27 bits are the item; the top 4 are the game's marks on a bound item's body
/// and the fifth says its sockets follow (opensro item/wire/binding.go, protocols 30 and 31). Reference tables and every other message
/// carry the plain number.
pub const REF_MASK: u32 = 0x07FF_FFFF;
/// A character-bound item: no shop sale, no exchange.
pub const MARK_BOUND: u32 = 1 << 31;
/// A gold-bought supply pack shared through the warehouse (with `MARK_BOUND`).
pub const MARK_ACCOUNT: u32 = 1 << 30;
/// In the warehouse: locked to another character of the account.
pub const MARK_FOREIGN: u32 = 1 << 29;
/// A reward for one gold sale on the market (protocol 31).
pub const MARK_RESALE: u32 = 1 << 28;
/// The body ends with a socket list (itemsockets.go; behind SRO_SOCKET_ALCHEMY, off for now). Says
/// how to read the body, so it is not kept in `Slot::marks`.
const FLAG_SOCKETS: u32 = 1 << 27;

#[derive(Debug, Clone, Default)]
pub struct Slot {
    pub ref_id: u32,
    /// The marks of the body's reference (`MARK_*`); 0 on an ordinary item.
    pub marks: u32,
    pub qty: u32,
    /// Equipment: durability and variance (repair maximum), plus.
    pub durability: Option<u32>,
    pub variance: u64,
    pub plus: u8,
    /// Equipment: the magic options (blues) as sent, paramId in the low 16 bits, amount in the high 32.
    pub magic: Vec<u64>,
    /// A pet summoner (cos_persistence.go): its state (1 never summoned, 2 out, 3 dormant, 4 dead)
    /// and, for a pickup pet, the rental seconds left.
    pub cos: Option<(u8, i32)>,
}

impl Slot {
    /// Character-bound: the shop and an exchange refuse it.
    pub fn bound(&self) -> bool {
        self.marks & MARK_BOUND != 0
    }

    /// The server stacks bound and unbound copies of one item apart (hiddenMarksMatch).
    fn same_stack(&self, other: &Slot) -> bool {
        self.ref_id == other.ref_id && self.marks == other.marks
    }
}

/// A merchant's catalogue (control frame 11).
#[derive(Debug, Clone, Default)]
pub struct Shop {
    pub npc: u32,
    pub offers: Vec<Offer>,
    pub error: Option<String>,
    pub revision: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Offer {
    pub tab: u8,
    pub slot: u8,
    pub ref_id: u32,
    pub name: String,
    pub price: u64,
    pub gold: bool,
    pub max_stack: u32,
    pub purchase_limit: u32,
    /// typeFlags of the offered item (from its preview row).
    pub type_flags: u32,
}

/// The personal storage while open (0x321A list, 0xB338 [1][4] open).
#[derive(Debug, Clone, Default)]
pub struct Storage {
    pub npc: u32,
    pub capacity: u8,
    pub items: BTreeMap<u8, Slot>,
    pub open: bool,
}

/// What the world asks the connection to send.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// 0x36DD after 0x3369.
    ResetAck,
    /// 0x3012 once the object list after a reset is final.
    GameReady,
}

/// The timed effects a spawn row shows on a player: (skill id, token).
type SpawnBuffs = Vec<(u32, u32)>;

enum List {
    Spawn { left: u16, rows: Vec<(u32, Entity, SpawnBuffs)> },
    Despawn { left: u16, bytes: Vec<u8> },
}

/// What the server said about our own actions, and who is hitting whom.
#[derive(Default)]
pub struct Combat {
    pub learned: Vec<u32>,
    /// Ready time by cooldown key (group if the skill has one, else its id).
    pub ready_at: HashMap<u32, Instant>,
    /// Our own buffs: token -> (skill id, expires).
    pub buffs: HashMap<u32, (u32, Option<Instant>)>,
    /// Buffs on other players in view, by their gid: token -> (skill id, expires). Filled from 0xB419
    /// and from the skills in a player's spawn row; a gid leaves when the player leaves view or dies.
    pub peer_buffs: HashMap<u32, HashMap<u32, (u32, Option<Instant>)>>,
    /// Monsters that hit us, and when.
    pub attackers: HashMap<u32, Instant>,
    /// Our last hit per target.
    pub my_hits: HashMap<u32, Instant>,
    /// Another player's last hit per target (kill-steal avoidance).
    pub others_hits: HashMap<u32, Instant>,
    /// A party member's last hit on a monster (leveling parties hunt one spot together).
    pub party_hit: Option<Instant>,
    /// 0xB2CD: an action of ours is executing.
    pub action_open: bool,
    pub last_cast_refusal: Option<(Instant, u8)>,
    pub last_cast_accept: Option<(Instant, u32)>,
    /// Our last cast on another object (its token), and when its result (the hit) arrived: the
    /// cast is over then.
    pub my_cast: Option<u32>,
    pub my_cast_result: Option<Instant>,
    /// 0x3122 channel 11: return scroll casting.
    pub teleporting: bool,
    /// Last 0x000A move receipt: (id, accepted, error).
    pub move_receipt: Option<(u32, bool, String)>,
    /// 0xB5BD: result of the last item use (when, ok, code).
    pub item_reply: Option<(Instant, bool, u8)>,
    /// Count of 0x3369 resets (teleports, revives, world entries).
    pub resets: u32,
    pub kills: u32,
    /// Our XP gains (0x30D2 positive deltas) and confirmed potion/pill uses (0xB5BD), for the stats.
    pub xp_gained: u64,
    pub potions_used: u32,
    /// Recovery potion lanes by category (TID4 1 HP, 2 MP, 3 vigor): ready again at, from the
    /// item-use receipt (item-cooldowns.ts recoveryCooldownMs).
    pub potion_ready: HashMap<u32, Instant>,
    /// Cast instance token -> caster (B245), so B505 stage releases know whose hits they are.
    pub cast_tokens: HashMap<u32, u32>,
    /// The last refusal of a stat point, mastery or skill request: (when, reply opcode, code).
    pub train_refusal: Option<(Instant, u16, u8)>,
    /// 0xB20D [1]: how many times the server confirmed a return point this session.
    pub return_points: u32,
}

/// One chat line (client chat.ts): channel 1 general, 2 whisper, 3 GM, 4 party, 5 guild, 6 global,
/// 7 notice, 9 stall, 11 union; 0 is a line of the game's own (a refusal).
#[derive(Clone, Debug, PartialEq)]
pub struct ChatLine {
    pub at_ms: u64,
    pub channel: u8,
    pub name: String,
    pub text: String,
    pub outgoing: bool,
}

/// chat.ts request: the one message waiting for its receipt (0xB367).
#[derive(Clone, Debug)]
pub struct ChatSent {
    pub channel: u8,
    pub target: String,
    pub text: String,
    pub at: Instant,
}

pub const CHAT_TEXT_LIMIT: usize = 100;
/// The receipt key chat.ts sends and expects back.
pub const CHAT_RECEIPT_KEY: u8 = 255;

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}


pub fn cooldown_key(refs: &RefView, skill: u32) -> u32 {
    refs.skill(skill).map(|s| if s.cooldown_group != 0 { 0x8000_0000 | s.cooldown_group } else { skill }).unwrap_or(skill)
}

/// A number of its own for each `World`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

impl Default for SessionId {
    fn default() -> SessionId {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        SessionId(LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)
    }
}

#[derive(Default)]
pub struct World {
    /// Chat lines heard since the client last took them (chat.ts), and the message awaiting its receipt.
    pub chat_new: Vec<ChatLine>,
    pub chat_pending: Option<ChatSent>,
    pub combat: Combat,
    pub pets: HashMap<u32, Pet>,
    /// The selected object and its capability bits (0xB45A NPC grant).
    pub target: Option<u32>,
    pub target_caps: u32,
    /// A fortress town's teleport tax in percent (0xB45A gate tail), added to a teleport's fee.
    pub target_tax: u16,
    /// The last 0xB45A select refusal `[2][code]` (when, code): 3 no such object, 4 too far
    /// (select.go: the server answers every select, a refusal included).
    pub select_refusal: Option<(Instant, u8)>,
    pub shop: Option<Shop>,
    pub storage: Option<Storage>,
    pub storage_gold: u64,
    /// Inventory/NPC answers seen (B06D, B46F, B338, B4B3, frame 12): a command is answered once
    /// this moves past the value it was sent at.
    pub answers: u64,
    /// 0xB06D [2][code] refusals seen.
    pub item_refusals: u64,
    pub last_inventory_error: Option<u8>,
    /// Bag items that went to the ground (0xB06D type 7: a drop, or the death drop of
    /// pkdeath.go dropOnDeathInDoor, 5% of deaths, a bag slot), counted, with the item.
    pub ground_drops: u32,
    pub last_ground_drop: Option<(u8, u32)>,
    /// Our own walk from a move receipt (movement.ts receive): from, to, departure, duration.
    pub me_segment: Option<(Pos, Pos, Instant, Duration)>,
    pub inventory_slots: u8,
    pub me: Me,
    /// Party and party-matching state (party.rs).
    pub social: crate::party::Social,
    pub matching: crate::party::Matching,
    /// The Item Mall (mall.rs): catalogue and wallet, and a delivery waiting for its receipt.
    pub mall: Option<crate::mall::MallState>,
    pub mall_staged: Option<crate::mall::MallState>,
    /// Every mall receipt of this world, in order; a new entry does not clear it.
    pub mall_receipts: Vec<crate::mall::MallReceipt>,
    /// Tells this world from any other of the process.
    pub session: SessionId,
    /// The exchange (trade) window (exchange.rs): gold storage deposits.
    pub exchange: crate::exchange::ExchangeState,
    /// 0xB495 portal answer: (when, 0 = taken, else the refusal code).
    pub portal_result: Option<(Instant, u8)>,
    pub ents: HashMap<u32, Entity>,
    pub bag: BTreeMap<u8, Slot>,
    /// Bag slots whose bootstrap row could not be read: something lies there, so they are not
    /// counted as free by gold storage (town::open_slots, the exchange swap).
    pub unread_slots: std::collections::BTreeSet<u8>,
    pub equipment_slots: u8,
    list: Option<List>,
    pub need_ready: bool,
    pub ready_sent: u32,
    pub frames: u64,
    pub opcodes: HashMap<u16, u32>,
    pub decode_errors: u32,
    pub raw_rows: u32,
    pub last_errors: Vec<String>,
}

const OP_SPAWN_START: u16 = 0x30CB;
const OP_SPAWN_ROW: u16 = 0x3417;
const OP_SPAWN_END: u16 = 0x330A;
const OP_SINGLE_SPAWN: u16 = 0x30D7;
const OP_DESPAWN: u16 = 0x36AB;

fn num_u64(v: &Value) -> u64 {
    match v {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

impl World {
    /// The own character, bag and start position from the EnterWorld bootstrap JSON.
    pub fn bootstrap(&mut self, b: &Value, refs: &RefView) {
        let c = &b["character"];
        let u = |k: &str| c.get(k).map(num_u64).unwrap_or(0);
        self.social.invitation = None;
        self.social.resurrection = None;
        self.matching = Default::default();
        self.mall = None;
        self.mall_staged = None;
        self.exchange = Default::default();
        let me = &mut self.me;
        me.name = c["name"].as_str().unwrap_or("").to_string();
        me.level = u("level") as u32;
        me.exp = u("experience");
        me.leveled_from = None;
        me.skill_exp = u("skillExp") as u32;
        me.gold = u("gold");
        me.sp = u("skillPoints") as u32;
        me.stat_points = u("statPoints") as u32;
        me.strength = u("strength") as u32;
        me.intellect = u("intellect") as u32;
        me.masteries = c["masteries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| Some((m["id"].as_u64()? as u32, m["level"].as_u64().unwrap_or(0) as u32)))
            .collect();
        me.mastery_total = b["masteryTotalOverride"].as_u64().filter(|n| *n > 0).map(|n| n as u32);
        me.hp = c.get("hp").or(c.get("currentHp")).map(num_u64).unwrap_or(0) as u32;
        me.mp = c.get("mp").or(c.get("currentMp")).map(num_u64).unwrap_or(0) as u32;
        me.max_hp = (u("maxHp") as u32).max(me.hp);
        me.max_mp = (u("maxMp") as u32).max(me.mp);
        let e = &b["localPlayerEntry"];
        let sp = &e["startProfile"];
        me.pos = Pos {
            region: sp["regionId"].as_u64().unwrap_or(0) as u16,
            x: sp["x"].as_f64().unwrap_or(0.0) as f32,
            y: sp["y"].as_f64().unwrap_or(0.0) as f32,
            z: sp["z"].as_f64().unwrap_or(0.0) as f32,
        };
        me.dead = me.hp == 0 && me.max_hp > 0;
        me.country = e["countryByte9c"].as_u64().unwrap_or(0) as u8;
        me.model_ref = e["modelRef"].as_u64().unwrap_or(0) as u32;
        me.walk = e["walkSpeed"].as_f64().unwrap_or(0.0) as f32;
        me.run = e["runSpeed"].as_f64().unwrap_or(0.0) as f32;
        self.equipment_slots = b["equipmentSlotCount"].as_u64().unwrap_or(13) as u8;
        self.inventory_slots = b["inventorySlotCount"].as_u64().unwrap_or(45) as u8;
        self.combat.learned = c["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_u64().or_else(|| v.get("id").and_then(Value::as_u64)))
            .map(|v| v as u32)
            .collect();
        self.combat.buffs.clear();
        self.combat.action_open = false;
        self.combat.teleporting = false;
        let now = Instant::now();
        // Cooldowns still running at entry: [{skill, remainingMs, durationMs}].
        for row in b["skillCooldowns"].as_array().into_iter().flatten() {
            if let (Some(skill), Some(rem)) = (row["skill"].as_u64(), row["remainingMs"].as_u64()) {
                self.combat.ready_at.insert(cooldown_key(refs, skill as u32), now + Duration::from_millis(rem));
            }
        }
        // Buffs already on the character: localPlayerEntry.spawnSkills [{id, token, remaining}].
        for row in b["localPlayerEntry"]["spawnSkills"].as_array().into_iter().flatten() {
            if let (Some(id), Some(token)) = (row["id"].as_u64(), row["token"].as_u64()) {
                let until = row["remaining"].as_u64().filter(|r| *r > 0).map(|r| now + Duration::from_millis(r));
                self.combat.buffs.insert(token as u32, (id as u32, until));
            }
        }
        self.bag.clear();
        self.unread_slots.clear();
        for it in b["equipItems"].as_array().into_iter().flatten() {
            let slot = it["slot"].as_u64().unwrap_or(0) as u8;
            let body: Vec<u8> = it["body"].as_array().into_iter().flatten().map(|x| x.as_u64().unwrap_or(0) as u8).collect();
            match item_body(&mut Rd::new(&body), refs) {
                Ok(Some(s)) => {
                    self.bag.insert(slot, s);
                }
                Ok(None) => {}
                Err(e) => {
                    self.unread_slots.insert(slot);
                    self.error(format!("bootstrap item slot {slot}: {e}"));
                }
            }
        }
        self.ents.clear();
        self.combat.peer_buffs.clear();
        self.need_ready = true;
    }

    /// An object came into view. A player's spawn row lists the timed effects it wears (skill and
    /// token; the row has no time left, so a skill's own duration is taken as the end).
    fn enter(&mut self, gid: u32, e: Entity, buffs: SpawnBuffs, refs: &RefView) {
        self.combat.peer_buffs.remove(&gid);
        if e.kind == Kind::Player && !e.dead && !buffs.is_empty() {
            let now = Instant::now();
            let worn = buffs
                .into_iter()
                .map(|(skill, token)| {
                    let dur = refs.skill(skill).map(|s| s.duration_ms).unwrap_or(0);
                    (token, (skill, (dur > 0).then(|| now + Duration::from_millis(dur as u64))))
                })
                .collect();
            self.combat.peer_buffs.insert(gid, worn);
        }
        self.ents.insert(gid, e);
    }

    /// An object left view.
    fn leave(&mut self, gid: u32) {
        self.ents.remove(&gid);
        self.combat.peer_buffs.remove(&gid);
    }

    /// The buffs a player in view wears (the character itself included): token -> (skill, end).
    pub fn buffs_of(&self, gid: u32) -> Option<&HashMap<u32, (u32, Option<Instant>)>> {
        if gid == self.me.gid {
            Some(&self.combat.buffs)
        } else {
            self.combat.peer_buffs.get(&gid)
        }
    }

    fn error(&mut self, e: String) {
        self.decode_errors += 1;
        if self.last_errors.len() < 20 {
            self.last_errors.push(e);
        }
    }

    pub fn apply(&mut self, op: u16, p: &[u8], refs: &RefView) -> Vec<Out> {
        self.frames += 1;
        *self.opcodes.entry(op).or_default() += 1;
        match self.apply_inner(op, p, refs) {
            Ok(out) => out,
            Err(e) => {
                self.error(format!("{op:#06x} ({} bytes): {e}", p.len()));
                vec![]
            }
        }
    }

    fn apply_inner(&mut self, op: u16, p: &[u8], refs: &RefView) -> Result<Vec<Out>> {
        if crate::exchange::apply(self, op, p, refs)? || crate::party::apply(self, op, p)? {
            return Ok(vec![]);
        }
        let mut r = Rd::new(p);
        let mut out = vec![];
        match op {
            // 0x3369 RESET_CLIENT / 0x366A RESET_REGION: [u16 region]; the entity table restarts.
            0x3369 | 0x366A => {
                if op == 0x3369 {
                    self.combat.resets += 1;
                    // A teleport ends an exchange (action/exchange.go:396-409).
                    self.exchange.reset();
                }
                self.combat.attackers.clear();
                self.ents.clear();
                self.combat.peer_buffs.clear();
                self.list = None;
                self.need_ready = true;
                if op == 0x3369 {
                    out.push(Out::ResetAck);
                }
            }
            // 0x32A6: [u32 localGid][4 bytes calendar].
            0x32A6 => self.me.gid = r.u32()?,
            OP_SPAWN_START => {
                let mode = r.u8()?;
                let count = r.u16()?;
                self.list = Some(match mode {
                    1 => List::Spawn { left: count, rows: vec![] },
                    2 => List::Despawn { left: count, bytes: vec![] },
                    m => bail!("object list mode {m}"),
                });
            }
            OP_SPAWN_ROW => match &mut self.list {
                Some(List::Spawn { left, rows }) => {
                    *left = left.saturating_sub(1);
                    match spawn_row_buffs(p, false, refs) {
                        Ok(Some(row)) => rows.push(row),
                        Ok(None) => self.raw_rows += 1,
                        Err(e) => self.error(format!("spawn row ({} bytes): {e}", p.len())),
                    }
                }
                Some(List::Despawn { bytes, .. }) => bytes.extend_from_slice(p),
                None => {}
            },
            OP_SPAWN_END => {
                match self.list.take() {
                    Some(List::Spawn { rows, .. }) => {
                        for (gid, e, buffs) in rows {
                            self.enter(gid, e, buffs, refs);
                        }
                    }
                    Some(List::Despawn { left, bytes }) => {
                        if bytes.len() != left as usize * 4 {
                            bail!("despawn list {} bytes for {left} gids", bytes.len());
                        }
                        for g in bytes.chunks_exact(4) {
                            self.leave(u32::from_le_bytes(g.try_into()?));
                        }
                    }
                    None => {}
                }
                if self.need_ready {
                    self.need_ready = false;
                    self.ready_sent += 1;
                    out.push(Out::GameReady);
                }
            }
            OP_SINGLE_SPAWN => match spawn_row_buffs(p, true, refs)? {
                Some((gid, e, buffs)) => self.enter(gid, e, buffs, refs),
                None => self.raw_rows += 1,
            },
            OP_DESPAWN => {
                let gid = r.u32()?;
                self.leave(gid);
            }
            // 0x33A6 VITALS: [u32 gid][u16 flags][u8 mask] (+hp, +mp, +satiety, +abnormal).
            0x33A6 => {
                let gid = r.u32()?;
                r.u16()?;
                let mask = r.u8()?;
                let hp = if mask & 1 != 0 { Some(r.u32()?) } else { None };
                let mp = if mask & 2 != 0 { Some(r.u32()?) } else { None };
                if mask & 8 != 0 {
                    r.u16()?;
                }
                let abnormal = if mask & 4 != 0 { Some(r.u32()?) } else { None };
                if gid == self.me.gid {
                    if let Some(a) = abnormal {
                        self.me.abnormal = a;
                    }
                    if let Some(hp) = hp {
                        self.me.hp = hp;
                        self.me.dead = hp == 0;
                        // The entry and revive maxima lag behind gear and buffs until 0x343C:
                        // a value above the maximum is the better maximum.
                        self.me.max_hp = self.me.max_hp.max(hp);
                    }
                    if let Some(mp) = mp {
                        self.me.mp = mp;
                        self.me.max_mp = self.me.max_mp.max(mp);
                    }
                } else if let (Some(e), Some(hp)) = (self.ents.get_mut(&gid), hp) {
                    e.hp = Some(hp);
                    if hp == 0 {
                        e.dead = true;
                        self.combat.peer_buffs.remove(&gid);
                    }
                }
            }
            // 0x343C BASE_STATS (36 bytes): max HP/MP at 24/28.
            0x343C => {
                if p.len() != 36 {
                    bail!("stats length {}", p.len());
                }
                let mut r = Rd::at(p, 24);
                self.me.max_hp = r.u32()?;
                self.me.max_mp = r.u32()?;
                self.me.strength = r.u16()? as u32;
                self.me.intellect = r.u16()? as u32;
            }
            // 0xB20D return point (rebirth.go): [01] set. A refusal sends nothing.
            0xB20D => {
                if p.first() == Some(&1) {
                    self.combat.return_points += 1;
                }
            }
            // 0xB165 mastery: [01][u32 id][u8 level] | [02][code].
            0xB165 => {
                if p.first() == Some(&1) && p.len() >= 6 {
                    let id = u32::from_le_bytes(p[1..5].try_into()?);
                    self.me.masteries.insert(id, p[5] as u32);
                } else if p.first() == Some(&2) {
                    self.combat.train_refusal = Some((Instant::now(), 0xB165, p.get(1).copied().unwrap_or(0)));
                }
            }
            // 0xB27A / 0xB552 a stat point on STR / INT: [01] spends one; [02][code].
            0xB27A | 0xB552 => {
                if p.first() == Some(&1) {
                    self.me.stat_points = self.me.stat_points.saturating_sub(1);
                } else {
                    self.combat.train_refusal = Some((Instant::now(), op, p.get(1).copied().unwrap_or(0)));
                }
            }
            // 0x30B3 POINTS: 1 gold, 2 SP, 3 stat points, 4 berserk.
            0x30B3 => match r.u8()? {
                1 => self.me.gold = r.u64()?,
                2 => self.me.sp = r.u32()?,
                3 => self.me.stat_points = r.u16()? as u32,
                _ => {}
            },
            // 0x30D2 EXP: [u32 source][i32 exp][i32 skillExp][u8 flags]...
            0x30D2 => {
                r.u32()?;
                let d = r.i32()?;
                let sd = r.i32()?;
                if d > 0 {
                    self.combat.xp_gained += d as u64;
                }
                // After a level-up (0x36B0 comes first, levelup.go): what was left over of the old level.
                let walked = self.me.leveled_from.take().and_then(|(level, exp)| crate::levels::walk(level, exp, d as i64));
                self.me.exp = match walked {
                    Some((level, exp)) if level == self.me.level => exp,
                    _ => self.me.exp.saturating_add_signed(d as i64),
                };
                self.me.skill_exp = ((self.me.skill_exp as i64 + sd as i64).rem_euclid(400)) as u32;
                // statwire.go EncodeExpUpdate: [u8 flags] then, only when a level was crossed, the
                // stat-point pool (absolute).
                r.u8()?;
                if p.len() >= 15 {
                    self.me.stat_points = r.u16()? as u32;
                }
            }
            // 0x36B0 LEVEL_UP_EFFECT: [u32 gid].
            0x36B0 => {
                if r.u32()? == self.me.gid {
                    self.me.leveled_from.get_or_insert((self.me.level, self.me.exp));
                    self.me.level += 1;
                    self.me.exp = 0;
                }
            }
            // 0x3122 STATE: [u32 gid][u8 channel][u8 value]; channel 0 = life (2 dead).
            0x3122 => {
                let gid = r.u32()?;
                let ch = r.u8()?;
                let v = r.u8()?;
                if ch == 0 {
                    if gid == self.me.gid {
                        self.me.dead = v == 2;
                    } else if let Some(e) = self.ents.get_mut(&gid) {
                        e.dead = v == 2;
                        if e.dead {
                            self.combat.peer_buffs.remove(&gid);
                        }
                    }
                } else if ch == 11 && gid == self.me.gid {
                    self.combat.teleporting = v == 1;
                }
            }
            // 0xB738 MOVEMENT: [u32 gid][u8 mode]; mode 1 = destination [u16 region][i16 x y z].
            0xB738 => {
                let gid = r.u32()?;
                if r.u8()? == 1 {
                    let region = r.u16()?;
                    let (x, y, z) = (r.i16()? as f32, r.i16()? as f32, r.i16()? as f32);
                    self.set_pos(gid, Pos { region, x, y, z });
                }
            }
            // 0x30E3: [pos16][u32 gid]; 0xB2F5: [u32 gid][pos16].
            0x30E3 => {
                let (pos, _) = Pos::read(&mut r)?;
                let gid = r.u32()?;
                self.set_pos(gid, pos);
            }
            0xB2F5 => {
                let gid = r.u32()?;
                let (pos, _) = Pos::read(&mut r)?;
                self.set_pos(gid, pos);
            }
            // 0x376F SPEED: [u32 gid][f32 walk][f32 run].
            0x376F => {
                if r.u32()? == self.me.gid {
                    self.me.walk = r.f32()?;
                    self.me.run = r.f32()?;
                }
            }
            // 0xB06D ITEM_MOVE result: bag changes.
            0xB06D => self.item_move(p, refs)?,
            // 0xB5BD item use: [1][u8 slot][u16 newCount][u16 typeFlags] | [2][code].
            // 0x3667 chat broadcast (chat.ts decodeChatBroadcast): channels 1 and 3 carry the
            // speaker's gid, 2, 4, 5, 6, 11 and the stall a sized name, 7 neither; then UTF-16 text.
            // Item links after the text are left out. Own lines come back through the receipt.
            0x3667 => {
                let mut r = Rd::new(p);
                let channel = r.u8()?;
                let mut name = String::new();
                let mut gid = None;
                match channel {
                    1 | 3 => gid = Some(r.u32()?),
                    2 | 4 | 5 | 6 | 9 | 11 => {
                        let n = r.u16()? as usize;
                        name = String::from_utf8_lossy(r.take(n)?).into_owned();
                    }
                    _ => {}
                }
                let n = r.u16()? as usize;
                let units: Vec<u16> = r.take(n * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let text = String::from_utf16_lossy(&units);
                if let Some(g) = gid {
                    if g == self.me.gid {
                        return Ok(vec![]);
                    }
                    name = self.ents.get(&g).and_then(|e| e.name.as_deref()).unwrap_or_default().to_string();
                }
                if !name.is_empty() && name == self.me.name {
                    return Ok(vec![]);
                }
                self.chat_new.push(ChatLine { at_ms: now_ms(), channel, name, text, outgoing: false });
            }
            // 0xB367 chat receipt: [1][channel][key] sent, [2][code][channel][key] refused.
            0xB367 => {
                let (ok, at) = (p.first() == Some(&1), if p.first() == Some(&1) { 1 } else { 2 });
                let Some(sent) = self.chat_pending.clone() else { return Ok(vec![]) };
                if p.get(at) != Some(&sent.channel) || p.get(at + 1) != Some(&CHAT_RECEIPT_KEY) {
                    return Ok(vec![]);
                }
                self.chat_pending = None;
                if ok {
                    let name = if sent.channel == 2 { sent.target } else { self.me.name.clone() };
                    self.chat_new.push(ChatLine { at_ms: now_ms(), channel: sent.channel, name, text: sent.text, outgoing: true });
                } else {
                    let text = crate::chat_refusal::text(p.get(1).copied().unwrap_or(0), &sent.target);
                    self.chat_new.push(ChatLine { at_ms: now_ms(), channel: 0, name: String::new(), text, outgoing: false });
                }
            }
            // 0x3645 a summoner's state: [slot][mask: 0x40 state, 0x80 rental][u8 state][u32 secs].
            0x3645 => {
                let slot = r.u8()?;
                let mask = r.u8()?;
                let state = if mask & 0x40 != 0 { Some(r.u8()?) } else { None };
                let rental = if mask & 0x80 != 0 { Some(r.u32()? as i32) } else { None };
                if let Some(s) = self.bag.get_mut(&slot) {
                    let (old_state, old_rental) = s.cos.unwrap_or((1, 0));
                    s.cos = Some((state.unwrap_or(old_state), rental.unwrap_or(old_rental)));
                }
            }
            0xB5BD => {
                let ok = p.first() == Some(&1);
                self.combat.item_reply = Some((Instant::now(), ok, if ok { 0 } else { p.get(1).copied().unwrap_or(0) }));
                if p.len() == 6 && p[0] == 1 {
                    let slot = p[1];
                    let n = u16::from_le_bytes([p[2], p[3]]) as u32;
                    // A recovery potion's lane starts at this receipt: 1 s (15 s for European
                    // characters), 4 s for percent potions, +4 s under the reduced-recovery states.
                    let tf = u16::from_le_bytes([p[4], p[5]]) as u32;
                    let category = tf >> 11;
                    if (tf & 0x7FE == 0xEC && (1..=3).contains(&category)) || (tf & 0x7FE == 0x16C && category != 7) {
                        self.combat.potions_used += 1;
                    }
                    if tf & 0x7FE == 0xEC && (1..=3).contains(&category) {
                        let percent = self.bag.get(&slot).and_then(|s| refs.item(s.ref_id)).is_some_and(|i| i.params[1] != 0 || i.params[3] != 0);
                        let base = if percent { 4000 } else if self.me.country == 1 { 15000 } else { 1000 };
                        let extra = if (category == 1 && self.me.abnormal & 0x20_0000 != 0) || (category == 2 && self.me.abnormal & 0x40_0000 != 0) { 4000 } else { 0 };
                        self.combat.potion_ready.insert(category, Instant::now() + Duration::from_millis(base + extra));
                    }
                    // Cure pills (0x16C): the universal pill 20 s, the others 1 s (item-cooldowns.ts);
                    // the bot's cure lane is 4.
                    if tf & 0x7FE == 0x16C && (category == 1 || category == 6 || category == 7) {
                        let ms = if category == 1 { 20_000 } else { 1_000 };
                        self.combat.potion_ready.insert(4, Instant::now() + Duration::from_millis(ms));
                    }
                    if n == 0 {
                        self.bag.remove(&slot);
                    } else if let Some(s) = self.bag.get_mut(&slot) {
                        s.qty = n;
                    }
                }
            }
            // 0x000A move receipt (JSON).
            0x000A => {
                let v: Value = serde_json::from_slice(p)?;
                let id = v["id"].as_u64().unwrap_or(0) as u32;
                let ok = v["accepted"] == true;
                self.combat.move_receipt = Some((id, ok, v["error"].as_str().unwrap_or("").to_string()));
                self.receipt_motion(&v);
            }
            // 0xB45A select: monster [01][gid][u8 mask=1][u32 hp][u32 flags].
            0xB45A => {
                // A teleport gate (select.go): [1][gid][u32 caps], plus [u16 tax %] in a fortress
                // town (Jangan, Donwhang, Hotan): 11 bytes like an NPC grant, so the kind decides.
                let gate = p.len() >= 9 && self.ents.get(&u32::from_le_bytes(p[1..5].try_into()?)).is_some_and(|e| e.kind == Kind::Teleport);
                if p.first() == Some(&2) {
                    self.select_refusal = Some((Instant::now(), p.get(1).copied().unwrap_or(0)));
                }
                if p.first() == Some(&1) && p.len() >= 5 {
                    self.target = Some(u32::from_le_bytes(p[1..5].try_into()?));
                    self.target_tax = 0;
                    // NPC grant: [1][gid][0][u32 caps][u8], and since the game update of 2026-12-04
                    // more after it for some NPCs (OpenSRO action/select.go): a fortress town's
                    // merchants their u16 tax (Jangan, Donwhang, Hotan), a gate pulley a u16 state, the
                    // Battle Arena manager a u16 state. The caps stay at bytes 6-9 in all of them.
                    // Gate: [1][gid][u32 caps]([u16 tax]).
                    self.target_caps = match p.len() {
                        _ if gate => {
                            if p.len() >= 11 {
                                self.target_tax = u16::from_le_bytes(p[9..11].try_into()?);
                            }
                            u32::from_le_bytes(p[5..9].try_into()?)
                        }
                        n if n >= 11 && p[5] == 0 => u32::from_le_bytes(p[6..10].try_into()?),
                        9 => u32::from_le_bytes(p[5..9].try_into()?),
                        _ => 0,
                    };
                }
                if !gate && p.len() >= 10 && p[0] == 1 && p[5] & 1 != 0 {
                    let gid = u32::from_le_bytes(p[1..5].try_into()?);
                    let hp = u32::from_le_bytes(p[6..10].try_into()?);
                    if let Some(e) = self.ents.get_mut(&gid) {
                        e.hp = Some(hp);
                    }
                }
            }
            // 0xB2CD action state: [u8 kind][u8 count]; 1 arm, 2 release (0 = done), 3 notice.
            0xB2CD => match (p.first(), p.get(1)) {
                (Some(1), _) => self.combat.action_open = true,
                (Some(2), Some(0)) => self.combat.action_open = false,
                _ => {}
            },
            0xB245 => crate::hits::cast_answer(self, p, refs)?,
            // 0xB505 stage release [01][u32 token][targets] / finalize [02][00][u32 token].
            // 0xB505 stage release: [01][u32 token][u32 target][u8 flags][batch if flags&1]...
            0xB505 => {
                if p.first() == Some(&1) && p.len() >= 10 {
                    let token = u32::from_le_bytes(p[1..5].try_into()?);
                    let caster = self.combat.cast_tokens.get(&token).copied().unwrap_or(0);
                    let mut r = Rd::at(p, 9);
                    if r.u8()? & 1 != 0 {
                        if self.combat.my_cast == Some(token) {
                            self.combat.my_cast_result = Some(Instant::now());
                        }
                        self.targets(&mut r, caster)?;
                    }
                }
            }
            // 0xB419 buff add: [u32 gid][u32 skill][u32 token]...
            0xB419 => {
                let gid = r.u32()?;
                let skill = r.u32()?;
                let token = r.u32()?;
                if gid == self.me.gid {
                    let dur = refs.skill(skill).map(|s| s.duration_ms).unwrap_or(0);
                    let until = (dur > 0).then(|| Instant::now() + Duration::from_millis(dur as u64));
                    self.combat.buffs.insert(token, (skill, until));
                } else if self.ents.get(&gid).is_some_and(|e| e.kind == Kind::Player && !e.dead) {
                    // Another player in view (a party member's buffs are what the party support looks at).
                    let dur = refs.skill(skill).map(|s| s.duration_ms).unwrap_or(0);
                    let until = (dur > 0).then(|| Instant::now() + Duration::from_millis(dur as u64));
                    self.combat.peer_buffs.entry(gid).or_default().insert(token, (skill, until));
                }
            }
            // 0xB6A0 buff end: [u8 n][n x u32 token].
            0xB6A0 => {
                let n = r.u8()?;
                for _ in 0..n {
                    let t = r.u32()?;
                    self.combat.buffs.remove(&t);
                    // The message names tokens only, not who wore them.
                    self.combat.peer_buffs.retain(|_, b| {
                        b.remove(&t);
                        !b.is_empty()
                    });
                }
            }
            // 0xB4B3 release: the NPC window is closed.
            0xB4B3 => {
                self.answers += 1;
                if p.first() == Some(&1) {
                    self.target = None;
                    self.target_caps = 0;
                    self.storage = None;
                }
            }
            // 0xB338 NPC action: [1][u32 mask] opens (mask 4 = storage) | [2][code].
            0xB338 => {
                self.answers += 1;
                if p.first() == Some(&1) && p.len() >= 5 && u32::from_le_bytes(p[1..5].try_into()?) == 4 {
                    if let Some(s) = &mut self.storage {
                        s.open = true;
                    }
                } else if p.first() == Some(&2) {
                    if let Some(s) = &mut self.shop {
                        s.error = Some(format!("the merchant refused ({:#04x})", p.get(1).copied().unwrap_or(0)));
                    }
                }
            }
            // 0x3126 storage gold [u64]; 0x321A storage list [u8 capacity][u8 n] n x [slot][item].
            0x3126 => self.storage_gold = r.u64()?,
            0x321A => {
                let capacity = r.u8()?;
                let n = r.u8()?;
                let mut items = BTreeMap::new();
                for _ in 0..n {
                    let slot = r.u8()?;
                    if let Some(s) = item_body(&mut r, refs)? {
                        items.insert(slot, s);
                    }
                }
                let npc = self.target.unwrap_or(0);
                self.storage = Some(Storage { npc, capacity, items, open: false });
            }
            // 0x31E8 durability [u8 slot][i32].
            0x31E8 => {
                let slot = r.u8()?;
                let d = r.i32()?;
                if let Some(s) = self.bag.get_mut(&slot) {
                    s.durability = Some(d.max(0) as u32);
                }
            }
            0xB46F => self.answers += 1,
            // 0xB495 portal result: [1] | [2][code].
            0xB495 => self.portal_result = Some((Instant::now(), if p.first() == Some(&1) { 0 } else { p.get(1).copied().unwrap_or(0xFF) })),
            // Control frame 11: the merchant's catalogue (JSON).
            11 => self.shop_catalog(p)?,
            // Control frame 12: the bag rows a purchase changed (JSON with item bodies).
            12 => {
                self.answers += 1;
                let v: Value = serde_json::from_slice(p)?;
                self.bag_rows(&v["items"], refs)?;
            }
            // Control frame 15: the Item Mall catalogue, or a purchase's delivered bag rows.
            15 => {
                if let Some(items) = crate::mall::projection(self, p)? {
                    self.bag_rows(&items, refs)?;
                }
            }
            // Control frame 17: the Item Mall wallet.
            17 => crate::mall::balance(self, p)?,
            // 0x3158 COS record (our pets).
            0x3158 => self.pet_record(p, refs)?,
            // 0x3508 COS removal: [u32 gid][u8 1].
            0x3508 => {
                self.pets.remove(&r.u32()?);
            }
            // 0xB05B COS behaviour: [1][u32 gid][u8 band 1|2][u32 mode] | [2][code].
            0xB05B => {
                if p.len() == 10 && p[0] == 1 {
                    let gid = u32::from_le_bytes(p[1..5].try_into()?);
                    let mode = u32::from_le_bytes(p[6..10].try_into()?);
                    if let Some(pet) = self.pets.get_mut(&gid) {
                        pet.command_mode = Some(mode);
                    }
                }
            }
            // 0xB2CB learn: [01][u32 skill] replaces the same group.
            0xB2CB => {
                if p.first() == Some(&1) && p.len() >= 5 {
                    let id = u32::from_le_bytes(p[1..5].try_into()?);
                    let group = refs.skill(id).map(|s| s.group);
                    self.combat.learned.retain(|&k| group.is_none() || refs.skill(k).map(|s| s.group) != group);
                    self.combat.learned.push(id);
                } else if p.first() == Some(&2) {
                    self.combat.train_refusal = Some((Instant::now(), 0xB2CB, p.get(1).copied().unwrap_or(0)));
                }
            }
            _ => {}
        }
        Ok(out)
    }

    /// A player in our party.
    pub fn party_member(&self, gid: u32) -> bool {
        if gid == 0 || gid == self.me.gid {
            return false;
        }
        let name = self.ents.get(&gid).and_then(|e| e.name.as_deref());
        self.social.members.iter().any(|m| m.id == gid || (!m.name.is_empty() && name == Some(m.name.as_str())))
    }

    /// A targets block `[u8 impacts][u8 targets]` then per target `[u32 gid]` + impacts.
    pub(crate) fn targets(&mut self, r: &mut Rd, caster: u32) -> Result<()> {
        let impacts = r.u8()?;
        let n = r.u8()?;
        for _ in 0..n {
            let gid = r.u32()?;
            let mut fatal = false;
            // combat-result.ts batch(): type = raw & 127; 0/4/5 carry [u32 packed][u32 secondary]
            // (+[u16 r][i16 x y z] for 4/5), 7 carries [u32 packed][u16][u16]; others are bare.
            for _ in 0..impacts {
                let raw = r.u8()?;
                let ty = raw & 0x7F;
                match ty {
                    0 | 4 | 5 => {
                        r.u32()?;
                        r.u32()?;
                        if ty != 0 {
                            r.take(8)?;
                        }
                    }
                    7 => {
                        r.take(8)?;
                    }
                    _ => {}
                }
                if ty != 7 && raw & 0x80 != 0 {
                    fatal = true;
                }
            }
            crate::hits::landed(self, caster, gid, fatal);
        }
        Ok(())
    }
    fn set_pos(&mut self, gid: u32, pos: Pos) {
        if gid == self.me.gid {
            self.me_segment = None;
            self.me.pos = pos;
        } else if let Some(e) = self.ents.get_mut(&gid) {
            e.pos = pos;
        }
    }

    /// movement.ts receive: the receipt's authority. With a segment, the character walks from
    /// (the ground pose, or the point reached on the segment) to the goal; without one it stands
    /// at the goal.
    fn receipt_motion(&mut self, v: &Value) {
        let pose = |p: &Value| -> Option<Pos> {
            Some(Pos { region: p["regionId"].as_u64()? as u16, x: p["x"].as_f64()? as f32, y: p["y"].as_f64().unwrap_or(0.0) as f32, z: p["z"].as_f64()? as f32 })
        };
        let world = &v["world"];
        let Some(to) = pose(&world["spawn"]) else { return };
        let now = Instant::now();
        let server = v["serverTimeMs"].as_f64().unwrap_or(0.0);
        let seg = &world["moveSegment"];
        let (Some(from), Some(start), Some(arrive)) = (pose(&seg["from"]), seg["startedAtMs"].as_f64(), seg["arrivesAtMs"].as_f64()) else {
            self.me.pos = to;
            self.me_segment = None;
            return;
        };
        if arrive <= start {
            self.me.pos = to;
            self.me_segment = None;
            return;
        }
        let (from, dur) = match pose(&world["ground"]["pose"]).zip(world["ground"]["speed"].as_f64()) {
            Some((g, speed)) if speed > 0.0 => (g, g.dist(&to).unwrap_or(0.0) as f64 / speed),
            _ => {
                let t = ((server - start) / (arrive - start)).clamp(0.0, 1.0) as f32;
                (lerp(&from, &to, t), ((arrive - server).max(0.0)) / 1000.0)
            }
        };
        self.me.pos = from;
        self.me_segment = Some((from, to, now, Duration::from_secs_f64(dur.max(0.0))));
    }

    /// Our position now, along the walk the last receipt started.
    pub fn advance(&mut self, now: Instant) {
        let Some((from, to, start, dur)) = self.me_segment else { return };
        let t = if dur.is_zero() { 1.0 } else { (now.saturating_duration_since(start).as_secs_f32() / dur.as_secs_f32()).min(1.0) };
        self.me.pos = lerp(&from, &to, t);
        if t >= 1.0 {
            self.me_segment = None;
        }
    }

    fn shop_catalog(&mut self, p: &[u8]) -> Result<()> {
        let v: Value = serde_json::from_slice(p)?;
        let num = |v: &Value| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0);
        let offers = v["offers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| {
                let ref_id = num(&o["refObjId"]) as u32;
                let contents = o["contents"].as_array().cloned().unwrap_or_default();
                let single = contents.is_empty() || (contents.len() == 1 && num(&contents[0]["refObjId"]) as u32 == ref_id && num(&contents[0]["quantity"]) == 1);
                let currency = o.get("currency").map(num).unwrap_or(1);
                let type_flags = o["previews"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain(o["items"].as_array().into_iter().flatten())
                    .find(|x| num(&x["refObjId"]) as u32 == ref_id)
                    .map(|x| num(&x["typeFlags"]) as u32)
                    .unwrap_or(0);
                Offer {
                    tab: num(&o["tab"]) as u8,
                    slot: num(&o["slot"]) as u8,
                    ref_id,
                    name: o["name"].as_str().unwrap_or("").to_string(),
                    price: num(&o["price"]),
                    gold: currency == 1 && single,
                    max_stack: num(&o["maxStack"]) as u32,
                    purchase_limit: o.get("purchaseLimit").map(num).unwrap_or(0) as u32,
                    type_flags,
                }
            })
            .collect();
        let revision = self.shop.as_ref().map(|s| s.revision + 1).unwrap_or(1);
        self.shop = Some(Shop { npc: num(&v["npc"]) as u32, offers, error: v["error"].as_str().map(str::to_string), revision });
        self.answers += 1;
        Ok(())
    }

    /// Shop and mall bag rows: [{slot, refObjId, typeFlags, name, body}].
    fn bag_rows(&mut self, items: &Value, refs: &RefView) -> Result<()> {
        for it in items.as_array().into_iter().flatten() {
            let slot = it["slot"].as_u64().unwrap_or(255) as u8;
            let body: Vec<u8> = it["body"].as_array().into_iter().flatten().map(|x| x.as_u64().unwrap_or(0) as u8).collect();
            if let Some(s) = item_body(&mut Rd::new(&body), refs)? {
                self.bag.insert(slot, s);
            }
        }
        Ok(())
    }

    fn item_move(&mut self, p: &[u8], refs: &RefView) -> Result<()> {
        self.answers += 1;
        if p.first() == Some(&2) {
            self.item_refusals += 1;
            self.last_inventory_error = p.get(1).copied();
            return Ok(());
        }
        if p.len() < 2 || p[0] != 1 {
            return Ok(());
        }
        // Shop sale [1][9][slot][u16 qty]..., storage deposit [1][2][src][dst], withdraw [1][3][src][dst].
        match p[1] {
            9 if p.len() >= 5 => {
                let slot = p[2];
                let q = u16::from_le_bytes([p[3], p[4]]) as u32;
                if let Some(s) = self.bag.get_mut(&slot) {
                    if s.qty <= q {
                        self.bag.remove(&slot);
                    } else {
                        s.qty -= q;
                    }
                }
                return Ok(());
            }
            2 if p.len() >= 4 => {
                if let Some(s) = self.bag.remove(&p[2]) {
                    if let Some(room) = &mut self.storage {
                        room.items.insert(p[3], s);
                    }
                }
                return Ok(());
            }
            3 if p.len() >= 4 => {
                if let Some(s) = self.storage.as_mut().and_then(|room| room.items.remove(&p[2])) {
                    self.bag.insert(p[3], s);
                }
                return Ok(());
            }
            8 => return Ok(()), // purchase: frame 12 carries the bag rows
            // Exchange gold on the table [1][0x0D][u32] (wire/exchange.go:151-156).
            crate::exchange::MOVE_GOLD if p.len() >= 6 => {
                crate::exchange::gold_on_table(self, u32::from_le_bytes([p[2], p[3], p[4], p[5]]));
                return Ok(());
            }
            // An exchange item onto or off the table (wire/exchange.go:133-148): it stays in the bag
            // until the swap; the 0x3569 list says what lies on the table.
            crate::exchange::MOVE_PUT | crate::exchange::MOVE_TAKE => return Ok(()),
            // Item Mall receipt: frame 15 carried the bag rows.
            0x18 => {
                crate::mall::receipt(self, p);
                return Ok(());
            }
            _ => {}
        }
        let mut r = Rd::at(p, 2);
        match p[1] {
            // [1][0][src][dst][u16 qty][u8 n] n × [0][src][dst][u16 qty]
            0 => {
                let (src, dst, qty) = (r.u8()?, r.u8()?, r.u16()? as u32);
                self.move_slot(src, dst, qty);
                if r.left() > 0 {
                    for _ in 0..r.u8()? {
                        r.u8()?;
                        let (src, dst, qty) = (r.u8()?, r.u8()?, r.u16()? as u32);
                        self.move_slot(src, dst, qty);
                    }
                }
            }
            6 | 0x1C => {
                let slot = r.u8()?;
                if slot != 254 {
                    if let Some(s) = item_body(&mut r, refs)? {
                        self.bag.insert(slot, s);
                    }
                }
            }
            7 | 15 => {
                let slot = r.u8()?;
                if let Some(s) = self.bag.remove(&slot) {
                    if p[1] == 7 {
                        self.ground_drops += 1;
                        self.last_ground_drop = Some((slot, s.ref_id));
                    }
                }
            }
            14 => {
                let slot = r.u8()?;
                r.u8()?;
                if let Some(s) = item_body(&mut r, refs)? {
                    self.bag.insert(slot, s);
                }
            }
            // Pet bag: 0x11 pickup [gid][slot][item] (254 = gold), 0x12 drop [gid][slot],
            // 0x10 move [gid][src][dst][u16 qty], 0x1A pet->bag [gid][src][dst], 0x1B bag->pet.
            0x10 | 0x11 | 0x12 | 0x1A | 0x1B => {
                let gid = r.u32()?;
                let ty = p[1];
                let Some(pet) = self.pets.get_mut(&gid) else { return Ok(()) };
                match ty {
                    0x11 => {
                        let slot = r.u8()?;
                        if slot != 254 {
                            if let Some(s) = item_body(&mut r, refs)? {
                                pet.bag.insert(slot, s);
                            }
                        }
                    }
                    0x12 => {
                        pet.bag.remove(&r.u8()?);
                    }
                    0x10 => {
                        let (src, dst) = (r.u8()?, r.u8()?);
                        if let Some(a) = pet.bag.remove(&src) {
                            if let Some(b) = pet.bag.remove(&dst) {
                                pet.bag.insert(src, b);
                            }
                            pet.bag.insert(dst, a);
                        }
                    }
                    0x1A => {
                        let (src, dst) = (r.u8()?, r.u8()?);
                        if let Some(a) = pet.bag.remove(&src) {
                            self.bag.insert(dst, a);
                        }
                    }
                    _ => {
                        let (src, dst) = (r.u8()?, r.u8()?);
                        if let Some(a) = self.bag.remove(&src) {
                            pet.bag.insert(dst, a);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 0x3158: [gid][ref][hp][mp] (band 3: exp u64, level u8, satiety u16)
    /// (band 3|4: commandMode u32, name str) [u8 capacity] (cap: [u8 n] n x [slot][item])
    /// (band != 1,5,6: dead u32) (band 3|4: summoner slot u8).
    fn pet_record(&mut self, p: &[u8], refs: &RefView) -> Result<()> {
        let mut r = Rd::new(p);
        let gid = r.u32()?;
        let ref_id = r.u32()?;
        let Some(o) = refs.obj(ref_id) else { bail!("unknown COS ref {ref_id}") };
        let tid = o.tid_word;
        let band = (tid >> 11) & 31;
        if tid & 0x7FE != 0x1C6 || !(1..=6).contains(&band) {
            return Ok(());
        }
        let hp = r.u32()?;
        r.u32()?;
        if band == 3 {
            r.take(8)?;
            r.u8()?;
            r.u16()?;
        }
        let mut command_mode = None;
        if band == 3 || band == 4 {
            command_mode = Some(r.u32()?);
            r.skip_str()?;
        }
        let capacity = r.u8()?;
        let mut bag = BTreeMap::new();
        if capacity != 0 {
            let n = r.u8()?;
            for _ in 0..n {
                let slot = r.u8()?;
                if let Some(s) = item_body(&mut r, refs)? {
                    bag.insert(slot, s);
                }
            }
        }
        let dead = if band != 1 && band != 5 && band != 6 { r.u32()? != 0 } else { false };
        self.pets.insert(gid, Pet { ref_id, band, hp, capacity, bag, dead, command_mode });
        Ok(())
    }

    fn move_slot(&mut self, src: u8, dst: u8, qty: u32) {
        let Some(mut a) = self.bag.remove(&src) else { return };
        match self.bag.remove(&dst) {
            Some(mut b) if b.same_stack(&a) && qty > 0 && qty < a.qty => {
                // Split onto a same stack.
                b.qty += qty;
                a.qty -= qty;
                self.bag.insert(src, a);
                self.bag.insert(dst, b);
            }
            Some(b) if b.same_stack(&a) && qty >= a.qty => {
                let total = a.qty + b.qty;
                self.bag.insert(dst, Slot { ref_id: a.ref_id, marks: a.marks, qty: total, ..Default::default() });
            }
            Some(b) => {
                self.bag.insert(src, b);
                self.bag.insert(dst, a);
            }
            None if qty > 0 && qty < a.qty => {
                a.qty -= qty;
                let split = Slot { ref_id: a.ref_id, marks: a.marks, qty, ..Default::default() };
                self.bag.insert(src, a);
                self.bag.insert(dst, split);
            }
            None => {
                self.bag.insert(dst, a);
            }
        }
    }

    /// A compact report for the probe.
    pub fn summary(&self, refs: &RefView) -> Value {
        let me = &self.me;
        let mut kinds: BTreeMap<&str, u32> = BTreeMap::new();
        for e in self.ents.values() {
            *kinds.entry(e.kind.name()).or_default() += 1;
        }
        let mut near: Vec<(f32, &Entity)> = self
            .ents
            .values()
            .filter(|e| e.kind == Kind::Monster && !e.dead)
            .filter_map(|e| me.pos.dist(&e.pos).map(|d| (d, e)))
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        let near: Vec<Value> = near
            .iter()
            .take(5)
            .map(|(d, e)| {
                let r = refs.obj(e.ref_id);
                json!({
                    "name": e.name.as_deref().or(r.map(|r| &*r.name)).unwrap_or("?"),
                    "level": r.map(|r| r.level), "rarity": e.rarity, "dist": d.round(), "hp": e.hp,
                })
            })
            .collect();
        // Monsters in view for the deck's Map, nearest first.
        let mut spots: Vec<(f32, &Entity)> = self.ents.values().filter(|e| e.kind == Kind::Monster && !e.dead).filter_map(|e| me.pos.dist(&e.pos).map(|d| (d, e))).collect();
        spots.sort_by(|a, b| a.0.total_cmp(&b.0));
        let spots: Vec<Value> = spots.iter().take(80).map(|(_, e)| json!([e.pos.region, e.pos.x.round(), e.pos.z.round(), e.rarity])).collect();
        let mut top: Vec<(&u16, &u32)> = self.opcodes.iter().collect();
        top.sort_by(|a, b| b.1.cmp(a.1));
        let bag_items = self.bag.range(self.equipment_slots..).count();
        json!({
            "me": {
                "gid": me.gid, "name": me.name, "level": me.level, "exp": me.exp, "expNeed": crate::levels::required(me.level), "gold": me.gold, "sp": me.sp,
                "hp": format!("{}/{}", me.hp, me.max_hp), "mp": format!("{}/{}", me.mp, me.max_mp), "dead": me.dead,
                "region": me.pos.region, "x": me.pos.x.round(), "y": me.pos.y.round(), "z": me.pos.z.round(),
            },
            "entities": kinds, "nearestMonsters": near, "monsterSpots": spots, "bagItems": bag_items, "equipped": self.bag.range(..self.equipment_slots).count(),
            "frames": self.frames, "gameReadySent": self.ready_sent, "rawRows": self.raw_rows,
            "decodeErrors": self.decode_errors, "lastErrors": self.last_errors,
            "topOpcodes": top.iter().take(12).map(|(o, n)| format!("{o:#06x}×{n}")).collect::<Vec<_>>(),
        })
    }
}

/// A point `t` of the way from `a` to `b` (outdoor sectors joined), in canonical form.
pub fn lerp(a: &Pos, b: &Pos, t: f32) -> Pos {
    let Some((dx, dz)) = crate::nav::region_delta(a, b) else { return *b };
    crate::cmd::canonical(Pos { region: a.region, x: a.x + dx * t, y: a.y + (b.y - a.y) * t, z: a.z + dz * t })
}

/// One CSOItem body: `[u32 ref]...`; None for an empty slot.
pub fn item_body(r: &mut Rd, refs: &RefView) -> Result<Option<Slot>> {
    let raw = r.u32()?;
    let (ref_id, marks) = (raw & REF_MASK, raw & !(REF_MASK | FLAG_SOCKETS));
    if ref_id == 0 {
        return Ok(None);
    }
    let Some(item) = refs.item(ref_id) else { bail!("unknown item ref {ref_id}") };
    let tf = item.type_flags;
    let (band, group, sub) = (tf & 0x60, tf & 0x780, tf & 0xF800);
    let mut qty = 1;
    let mut equip = (None, 0u64, 0u8);
    let mut magic = vec![];
    let mut cos = None;
    match band {
        0x20 => {
            let plus = r.u8()?;
            let variance = r.u64()?;
            let durability = r.u32()?;
            let n = r.u8()?;
            for _ in 0..n {
                magic.push(r.u64()?);
            }
            // Protocol 21 (opensro rentrefs.go): a rental kind's every row carries its deadline
            // (unix ms; 0 on a permanent row).
            if item.fields.rent {
                r.u64()?;
            }
            equip = (Some(durability), variance, plus);
        }
        0x60 if group == 0x280 => qty = r.u32()?,
        0x60 if group == 0x400 => {
            qty = r.u16()? as u32;
            r.skip_str()?;
        }
        0x60 => {
            qty = r.u16()? as u32;
            if group == 0x580 && (sub == 0x800 || sub == 0x1000) {
                r.u8()?;
            }
            if (group == 0x700 && sub == 0x1000) || (30100..30400).contains(&ref_id) {
                let n = r.u8()?;
                r.take(n as usize * 8)?;
            }
        }
        0x40 if group == 0x100 => {
            r.u32()?;
        }
        0x40 if group == 0x80 => {
            let state = r.u8()?;
            cos = Some((state, 0));
            if state != 1 {
                let pet_ref = r.u32()?;
                r.skip_str()?;
                let pickup = refs.obj(pet_ref).map(|o| o.tid_word >> 11 == 4).unwrap_or(sub == 0x1000);
                if pickup {
                    cos = Some((state, r.i32()?));
                }
                let n = r.u8()?;
                for _ in 0..n {
                    let kind = r.u8()?;
                    r.u32()?;
                    r.i32()?;
                    if kind == 5 {
                        r.u32()?;
                        r.u8()?;
                    }
                }
            }
        }
        _ => {}
    }
    // [u8 count] count x [u8 index][u32 stone][u8 level].
    if raw & FLAG_SOCKETS != 0 {
        let n = r.u8()?;
        r.take(n as usize * 6)?;
    }
    Ok(Some(Slot { ref_id, marks, qty, durability: equip.0, variance: equip.1, plus: equip.2, magic, cos }))
}

/// The effects a spawn row lists: (skill, token) for those that carry a token (the token is what a
/// buff end names; one without cannot be told to end, so it is not kept).
fn spawn_skills(r: &mut Rd, refs: &RefView) -> Result<SpawnBuffs> {
    let n = r.u8()?;
    let mut out = vec![];
    for _ in 0..n {
        let id = r.u32()?;
        let Some(sk) = refs.skill(id) else { bail!("unknown spawn skill {id}") };
        if sk.token {
            out.push((id, r.u32()?));
        }
        if sk.status {
            r.u8()?;
        }
    }
    Ok(out)
}

/// Movement after the position block: `[u8 moving][u8 mode]` + destination or 3 skipped bytes.
fn spawn_motion(r: &mut Rd) -> Result<Option<Pos>> {
    let moving = r.u8()?;
    r.u8()?;
    if moving != 0 {
        let region = r.u16()?;
        let (x, y, z) = (r.i16()? as f32, r.i16()? as f32, r.i16()? as f32);
        Ok(Some(Pos { region, x, y, z }))
    } else {
        r.u8()?;
        r.u16()?;
        Ok(None)
    }
}

/// One spawn row (0x3417 in a list, or 0x30D7 with its trailing appear byte).
/// Ok(None) for rows a bot does not track (skill objects, unknown families).
pub fn spawn_row(p: &[u8], single: bool, refs: &RefView) -> Result<Option<(u32, Entity)>> {
    Ok(spawn_row_buffs(p, single, refs)?.map(|(gid, e, _)| (gid, e)))
}

/// `spawn_row` with the effects a player's row lists.
fn spawn_row_buffs(p: &[u8], single: bool, refs: &RefView) -> Result<Option<(u32, Entity, SpawnBuffs)>> {
    let mut r = Rd::new(p);
    let ref_id = r.u32()?;
    if ref_id == 0xFFFF_FFFF {
        return Ok(None); // dynamic object (skill object)
    }
    let obj = refs.obj(ref_id);
    let new = |kind, pos| Entity { ref_id, kind, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None };
    if let Some(o) = obj {
        if &*o.kind == "teleport" {
            let gid = r.u32()?;
            let (pos, _) = Pos::read(&mut r)?;
            return Ok(Some((gid, new(Kind::Teleport, pos), vec![])));
        }
    }
    if let Some(item) = refs.item(ref_id) {
        let tf = item.type_flags;
        if tf & 2 == 0 && tf & 0x1C == 0xC {
            return ground_item(&mut r, ref_id, tf, single).map(|(g, e)| Some((g, e, vec![])));
        }
    }
    let Some(o) = obj else { return Ok(None) };
    let kind = match &*o.kind {
        "player" => return player_row(&mut r, ref_id, single, refs).map(Some),
        "monster" => Kind::Monster,
        "npc" => Kind::Npc,
        "cos" => Kind::Cos,
        "structure" => Kind::Structure,
        _ => return Ok(None),
    };
    let tid = o.tid_word;
    if kind == Kind::Structure {
        r.u32()?;
        r.u32()?;
        r.u16()?;
    }
    let gid = r.u32()?;
    let (mut pos, _) = Pos::read(&mut r)?;
    if let Some(dest) = spawn_motion(&mut r)? {
        pos = dest;
    }
    let life = r.u8()?;
    r.u8()?;
    r.u8()?;
    let walk_speed = r.f32()?;
    let run_speed = r.f32()?;
    r.f32()?;
    // Monsters, NPCs and the like: their effects are not followed.
    spawn_skills(&mut r, refs)?;
    let mask = r.u8()?;
    let mut name = if mask & 1 != 0 { Some(r.str()?) } else { None };
    let attack_flags = if mask & 2 != 0 { r.u32()? } else if kind == Kind::Monster { 0x10 } else { 0 };
    // Release protocol 33 (opensro character-spawn.ts / simulation/monster.go):
    // scaled solo Survival Arena monster spawns set mask bit 2 and append [u8 level][u32 max_hp].
    if kind == Kind::Monster && mask & 4 != 0 {
        let level = r.u8()?;
        let max_hp = r.u32()?;
        if level == 0 || max_hp == 0 {
            bail!("invalid arena monster stats");
        }
    }
    if kind == Kind::Npc && tid & 0x7FC == 0x244 {
        r.u32()?;
        r.skip_str()?;
    }
    let mut rarity = 0;
    let mut aux = 0;
    let mut owner_gid = None;
    match kind {
        Kind::Cos => {
            let band = tid >> 11;
            if (2..=6).contains(&band) {
                if band == 3 || band == 4 {
                    name = Some(r.str()?);
                }
                r.skip_str()?;
                if band != 6 {
                    r.u8()?;
                    if band != 4 {
                        r.u8()?;
                    }
                }
            }
            if band == 5 {
                r.u32()?;
            }
            if band != 1 {
                owner_gid = Some(r.u32()?);
            }
        }
        Kind::Structure if tid >> 11 == 5 => {
            if r.u32()? != 0 {
                r.skip_str()?;
            }
        }
        Kind::Monster => {
            let grade = r.u8()?;
            rarity = grade & 15;
            aux = grade >> 4;
            if tid & 0x7FE == 0xC6 && matches!(tid & 0xF800, 0x1000 | 0x1800) {
                r.u8()?;
            }
        }
        _ => {}
    }
    if single {
        r.u8()?;
    }
    r.done()?;
    let mut e = new(kind, pos);
    e.name = name.filter(|n| !n.is_empty()).map(Into::into);
    e.dead = life == 2;
    e.rarity = rarity;
    e.aux = aux;
    e.attack_flags = attack_flags;
    e.immobile = kind == Kind::Monster && walk_speed <= 0.0 && run_speed <= 0.0;
    e.owner_gid = owner_gid;
    Ok(Some((gid, e, vec![])))
}

fn ground_item(r: &mut Rd, ref_id: u32, tf: u32, single: bool) -> Result<(u32, Entity)> {
    let (band, group) = (tf & 0x60, tf & 0x780);
    let mut gold = 0;
    if band == 0x20 {
        r.u8()?;
    } else if band == 0x60 && (group == 0x400 || group == 0x480) {
        r.skip_str()?;
    } else if band == 0x60 && group == 0x280 {
        gold = r.u32()?;
    }
    let gid = r.u32()?;
    let (pos, _) = Pos::read(r)?;
    let owner = if r.u8()? != 0 { Some(r.u32()?) } else { None };
    r.u8()?;
    if single {
        let appear = r.u8()?;
        if appear == 5 || appear == 6 {
            r.u32()?;
        }
    }
    r.done()?;
    Ok((gid, Entity { ref_id, kind: Kind::Item, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold, owner, owner_gid: None }))
}

fn equipment_band(t: u32) -> bool {
    t & 2 == 0 && t & 0x1C == 0xC && t & 0x60 == 0x20
}

fn equipment_slot(t: u32) -> i32 {
    if !equipment_band(t) {
        return -1;
    }
    let (group, sub) = ((t >> 7) & 15, t >> 11);
    if [1, 2, 3, 9, 10, 11].contains(&group) {
        return [-1, 0, 2, 1, 4, 3, 5].get(sub as usize).copied().unwrap_or(-1);
    }
    match group {
        6 => 6,
        4 if sub == 1 || sub == 2 => 7,
        7 => 8,
        _ => -1,
    }
}

fn player_row(r: &mut Rd, ref_id: u32, single: bool, refs: &RefView) -> Result<(u32, Entity, SpawnBuffs)> {
    r.u8()?; // body shape
    r.u8()?; // visual flags
    let mut slot8: Option<u32> = None;
    for avatar in [false, true] {
        r.u8()?;
        let n = r.u8()?;
        for _ in 0..n {
            let id = r.u32()?;
            let Some(item) = refs.item(id) else { bail!("unknown peer item {id}") };
            let t = item.type_flags;
            if equipment_band(t) && (!avatar || t & 0x780 == 0x680) {
                r.u8()?;
            }
            if !avatar && equipment_slot(t) == 8 {
                slot8 = Some(t);
            }
        }
    }
    if r.u8()? != 0 {
        let skin = r.u32()?;
        let Some(o) = refs.obj(skin) else { bail!("unknown skin {skin}") };
        let t = o.tid_word;
        if t & 2 != 0 && t & 0x1C == 4 && t & 0x60 == 0x20 {
            r.u8()?;
            let n = r.u8()?;
            r.take(n as usize * 4)?;
        }
    }
    let gid = r.u32()?;
    let (mut pos, _) = Pos::read(r)?;
    if let Some(dest) = spawn_motion(r)? {
        pos = dest;
    }
    let life = r.u8()?;
    r.u8()?;
    r.u8()?;
    r.f32()?;
    r.f32()?;
    r.f32()?;
    let buffs = spawn_skills(r, refs)?;
    let name = r.str_latin1()?;
    r.u8()?; // job type
    r.u8()?; // job grade
    r.u8()?; // pvp
    let ride = r.u8()?;
    r.u8()?;
    if ride == 1 {
        r.u32()?;
    }
    r.u8()?;
    let title_mode = r.u8()?;
    r.u8()?;
    r.skip_str()?; // guild name
    if !matches!(slot8.map(|t| t & 0xF800), Some(0x800 | 0x1000 | 0x1800)) {
        r.u32()?;
        r.skip_str()?;
        r.take(12)?;
        r.u8()?;
    }
    if title_mode == 4 {
        let n = r.i16()?;
        if n < 0 {
            bail!("title length {n}");
        }
        r.take(n as usize * 2)?;
        r.u32()?;
    }
    r.u8()?;
    r.u8()?;
    if single {
        r.u8()?;
    }
    r.done()?;
    Ok((gid, Entity { ref_id, kind: Kind::Player, pos, name: Some(name.into()), hp: None, dead: life == 2, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None }, buffs))
}
