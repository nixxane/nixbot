//! Party play: the party and party-matching state the game sends (client social.ts,
//! party-matching.ts, party-member.ts), and the bot's part in it: accepting a resurrection, the limits
//! on applications and on raising members. Joining and leading are party_logic.rs, raising raise.rs.
//!
//! Parts (the party and matching packets) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::Result;
use serde_json::Value;

use crate::{
    cmd::Frame,
    nav::Product,
    party_logic::{self, Membership},
    raise::{self, Rescue, Rescuer},
    refs::RefView,
    wire::{Pos, Rd},
    world::{Kind, World},
};

// ───────────────────────────── state ─────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct Member {
    pub id: u32,
    pub name: String,
    pub level: u8,
    /// Low nibble: HP tenths (0 = dead), high nibble: MP tenths.
    pub status: u8,
    pub pos: Option<Pos>,
}

#[derive(Debug, Clone, Default)]
pub struct Social {
    /// Our member id (= our gid) while in a party.
    pub self_id: Option<u32>,
    pub leader: u32,
    /// 1 exp share, 2 item share, 4 anyone may invite.
    pub options: u8,
    pub members: Vec<Member>,
    /// An invitation: (type 2 form / 3 join, inviter gid).
    pub invitation: Option<(u8, u32)>,
    /// Counts invitations, so each is answered once.
    pub invitation_seq: u32,
    /// A resurrection offer: (caster gid, mutation).
    pub resurrection: Option<(u32, bool)>,
    /// Counts resurrection offers, so each is answered once (the client closes it on the answer).
    pub resurrection_seq: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub id: u32,
    pub party: u32,
    pub leader: String,
    pub members: u8,
    pub kind: u8,
    pub purpose: u8,
    pub min: u8,
    pub max: u8,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct Application {
    pub a: u32,
    pub b: u32,
    pub name: String,
    pub expires: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct Matching {
    /// A page or join request waiting for its answer.
    pub pending: Option<&'static str>,
    pub page: u8,
    pub pages: u8,
    pub rows: Vec<Listing>,
    /// Incremented whenever a `0xB588` board page decodes.
    pub board_seq: u32,
    /// Our own listing's id.
    pub own: Option<u32>,
    pub request: Option<Application>,
    /// FIFO queue of pending applications `(request_seq, Application)` so bursts aren't lost.
    pub requests: VecDeque<(u32, Application)>,
    /// Counts applications, so each is answered once even when the same player applies again.
    pub request_seq: u32,
    /// Counts `0xB6FF` listing refusals (result != 1), and the last refusal code.
    pub register_refusal_seq: u32,
    pub register_refusal: Option<u16>,
    /// The last join result: (flag, detail/code).
    pub result: Option<(u8, u8)>,
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn may_own_listing(w: &World) -> bool {
    let s = &w.social;
    if s.leader == 0 || s.members.is_empty() {
        return true;
    }
    s.self_id == Some(s.leader) || s.members.iter().any(|m| m.id == s.leader && same_name(&m.name, &w.me.name))
}

/// Adopt an existing listing on the board led by `w.me.name` when `w.matching.own` is unset.
pub fn adopt_own_listing(w: &mut World) -> Option<u32> {
    if w.matching.own.is_some() || w.me.name.is_empty() || !may_own_listing(w) {
        return w.matching.own;
    }
    let id = w.matching.rows.iter().find(|l| same_name(&l.leader, &w.me.name)).map(|l| l.id)?;
    w.matching.own = Some(id);
    w.matching.register_refusal = None;
    Some(id)
}

fn clear_own_listing(m: &mut Matching, me: &str) {
    m.own = None;
    if !me.is_empty() {
        m.rows.retain(|x| !same_name(&x.leader, me));
    }
}

/// party-member.ts: one member row.
fn member_row(r: &mut Rd) -> Result<Member> {
    let mask = r.u8()?;
    let mut m = Member::default();
    if mask & 0x10 != 0 {
        m.id = r.u32()?;
    }
    if mask & 0x01 != 0 {
        let n = r.u16()? as usize;
        m.name = String::from_utf8_lossy(r.take(n)?).to_string();
        r.u32()?;
    }
    if mask & 0x02 != 0 {
        m.level = r.u8()?;
    }
    if mask & 0x04 != 0 {
        m.status = r.u8()?;
    }
    if mask & 0x20 != 0 {
        let region = r.u16()?;
        let (x, y, z) = (r.i16()? as f32, r.i16()? as f32, r.i16()? as f32);
        r.u32()?;
        m.pos = Some(Pos { region, x, y, z });
    }
    if mask & 0x40 != 0 {
        r.skip_str()?;
    }
    if mask & 0x80 != 0 {
        r.u8()?;
    }
    if mask & 0x08 != 0 {
        r.u32()?;
        r.u32()?;
    }
    Ok(m)
}

fn utf16(r: &mut Rd) -> Result<String> {
    let n = r.u16()? as usize;
    let b = r.take(n * 2)?;
    Ok(String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()))
}

/// The party and matching packets; true when `op` was one of them.
pub fn apply(w: &mut World, op: u16, p: &[u8]) -> Result<bool> {
    let mut r = Rd::new(p);
    let s = &mut w.social;
    match op {
        // Party created / joined: [1][u32 our member id] | [2][code].
        0xB0D5 | 0xB452 => {
            if p.first() == Some(&1) {
                r.u8()?;
                s.self_id = Some(r.u32()?);
            } else if op == 0xB452 && p.get(1) == Some(&0x10) {
                s.invitation = None;
            }
        }
        // Party info: [flags] (&1: [u32 leader][u8 options], resets members) (&2: [u8 n][rows]).
        0x35D6 => {
            let flags = r.u8()?;
            if flags & 1 != 0 {
                s.leader = r.u32()?;
                s.options = r.u8()?;
                s.members.clear();
            }
            if flags & 2 != 0 {
                let n = r.u8()?;
                for _ in 0..n.min(8) {
                    s.members.push(member_row(&mut r)?);
                }
            }
        }
        // Party update: 1 dissolved, 2 joined, 3 left, 6 member update, 9 new leader.
        0x3E58 => match r.u8()? {
            1 => {
                *s = Social { invitation: s.invitation, invitation_seq: s.invitation_seq, resurrection: s.resurrection, resurrection_seq: s.resurrection_seq, ..Default::default() };
                clear_own_listing(&mut w.matching, &w.me.name);
            }
            2 => {
                let m = member_row(&mut r)?;
                if let Some(x) = s.members.iter_mut().find(|x| x.id == m.id) {
                    *x = m;
                } else if s.members.len() < 8 {
                    s.members.push(m);
                }
            }
            3 => {
                let id = r.u32()?;
                if Some(id) == s.self_id {
                    *s = Social { invitation: s.invitation, invitation_seq: s.invitation_seq, resurrection: s.resurrection, resurrection_seq: s.resurrection_seq, ..Default::default() };
                    clear_own_listing(&mut w.matching, &w.me.name);
                } else {
                    s.members.retain(|m| m.id != id);
                }
            }
            6 => {
                let id = r.u32()?;
                let row = member_row(&mut r)?;
                if let Some(m) = s.members.iter_mut().find(|m| m.id == id) {
                    m.level = if row.level != 0 { row.level } else { m.level };
                    m.status = row.status;
                    if row.pos.is_some() {
                        m.pos = row.pos;
                    }
                }
            }
            9 => {
                s.leader = r.u32()?;
                if s.self_id.is_some() && s.self_id != Some(s.leader) {
                    clear_own_listing(&mut w.matching, &w.me.name);
                }
            }
            _ => {}
        },
        // Invitation [2|3][u32 inviter][u8 options] or resurrection [4|8][u32 caster].
        0x3393 => match r.u8()? {
            t @ (2 | 3) => {
                let gid = r.u32()?;
                s.invitation = Some((t, gid));
                s.invitation_seq += 1;
            }
            t @ (4 | 8) => {
                let gid = r.u32()?;
                s.resurrection = Some((gid, t == 8));
                s.resurrection_seq += 1;
            }
            _ => {}
        },
        // Board page: [1][cur][pages][n] n x row | [2][code].
        0xB588 => {
            {
                let m = &mut w.matching;
                m.pending = None;
                if r.u8()? != 1 {
                    return Ok(true);
                }
                m.page = r.u8()?;
                m.pages = r.u8()?;
                let n = r.u8()?;
                m.rows.clear();
                for _ in 0..n {
                    let id = r.u32()?;
                    let party = r.u32()?;
                    let ln = r.u16()? as usize;
                    // windows-1252 on the client; ASCII names match either way.
                    let leader: String = r.take(ln)?.iter().map(|&b| b as char).collect();
                    r.u8()?;
                    let members = r.u8()?;
                    let kind = r.u8()?;
                    let purpose = r.u8()?;
                    let (min, max) = (r.u8()?, r.u8()?);
                    let title = utf16(&mut r)?;
                    m.rows.push(Listing { id, party, leader, members, kind, purpose, min, max, title });
                }
                m.board_seq = m.board_seq.wrapping_add(1);
            }
            adopt_own_listing(w);
        }
        // Register / modify ack: [1][u32 entry]... | [2][u16 code].
        0xB6FF | 0xB3DC => {
            if r.u8()? == 1 {
                w.matching.own = Some(r.u32()?);
                w.matching.register_refusal = None;
            } else {
                let code = if r.left() >= 2 {
                    r.u16()?
                } else if r.left() == 1 {
                    r.u8()? as u16
                } else {
                    0
                };
                if op == 0xB3DC {
                    // Modifying our listing failed (for example, the server already removed it): register anew.
                    clear_own_listing(&mut w.matching, &w.me.name);
                } else {
                    w.matching.register_refusal_seq = w.matching.register_refusal_seq.wrapping_add(1);
                    w.matching.register_refusal = Some(code);
                }
            }
        }
        // Listing deleted: [1][u32 id].
        0xB535 => {
            if r.u8()? == 1 {
                let id = r.u32()?;
                if w.matching.own == Some(id) {
                    w.matching.own = None;
                }
                w.matching.rows.retain(|x| x.id != id);
            }
        }
        // An application to our listing: [a][b][u32 0][u32][u32][u8 job][member row].
        0x75BF => {
            let a = r.u32()?;
            let b = r.u32()?;
            r.take(12)?;
            r.u8()?;
            let member = member_row(&mut r)?;
            let app = Application { a, b, name: member.name, expires: Instant::now() + Duration::from_secs(10) };
            let seq = w.matching.request_seq.wrapping_add(1);
            w.matching.request_seq = seq;
            w.matching.request = Some(app.clone());
            w.matching.requests.retain(|(_, existing)| !(existing.a == a && existing.b == b));
            w.matching.requests.push_back((seq, app));
            while w.matching.requests.len() > 16 {
                w.matching.requests.pop_front();
            }
        }
        // Our application's result: [1][detail 0 refused / 1 joined / 2 no reply] | [2][code].
        0xB5BF => {
            let m = &mut w.matching;
            m.pending = None;
            m.result = Some((p.first().copied().unwrap_or(0), p.get(1).copied().unwrap_or(0)));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

// ───────────────────────────── commands ─────────────────────────────

pub fn page(n: u8) -> Frame {
    (0x7588, vec![n])
}
pub fn join(listing: u32) -> Frame {
    (0x75BF, listing.to_le_bytes().to_vec())
}
pub fn answer(a: u32, b: u32, yes: u8) -> Frame {
    let mut p = a.to_le_bytes().to_vec();
    p.extend_from_slice(&b.to_le_bytes());
    p.push(yes);
    (0x30FA, p)
}
/// 0x70D5 form a party with a player in view, while in none: [u32 their gid][u8 options].
pub fn invite_form(gid: u32, options: u8) -> Frame {
    let mut p = gid.to_le_bytes().to_vec();
    p.push(options);
    (0x70D5, p)
}
/// 0x751A ask a player in view into the party we lead: [u32 their gid].
pub fn invite_join(gid: u32) -> Frame {
    (0x751A, gid.to_le_bytes().to_vec())
}
pub fn leave() -> Frame {
    (0x704F, vec![])
}
/// Yes to an invitation or a resurrection (the same two bytes).
pub fn consent() -> Frame {
    (0x3393, vec![1, 1])
}
/// 0x76FF register a listing: [u32 0][u32 party][type][purpose][min][max][u16 n][UTF-16 title].
pub fn register(kind: u8, purpose: u8, min: u8, max: u8, title: &str) -> Frame {
    let mut p = vec![0, 0, 0, 0, 0, 0, 0, 0, kind, purpose, min, max];
    let units: Vec<u16> = title.encode_utf16().collect();
    p.extend_from_slice(&(units.len() as u16).to_le_bytes());
    for u in units {
        p.extend_from_slice(&u.to_le_bytes());
    }
    (0x76FF, p)
}

/// 0x73DC change our listing: the register body with the listing's id first (OpenSRO
/// social/match wire.go PartyMatchRequest: EntryID, the live entry on a modify).
pub fn modify(entry: u32, kind: u8, purpose: u8, min: u8, max: u8, title: &str) -> Frame {
    let (_, mut p) = register(kind, purpose, min, max, title);
    p[..4].copy_from_slice(&entry.to_le_bytes());
    (0x73DC, p)
}

// ───────────────────────────── settings ─────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct PartySettings {
    pub join_main: bool,
    pub main_name: String,
    pub auto_recruit: bool,
    pub auto_accept: bool,
    pub accept_names: Vec<String>,
    /// party.invite: this character leads and invites the players named, when they are near.
    pub invite: bool,
    /// party.inviteNames, lower case. They may join by the board too: `accept_names` holds them as well.
    pub invite_names: Vec<String>,
    pub accept_res: bool,
    pub auto_res: bool,
    pub res_radius: f32,
    pub revive_wait_s: u64,
    pub title: String,
    pub purpose: u8,
    pub min: u8,
    pub max: u8,
    pub exp_share: bool,
    pub item_share: bool,
    /// party.levelGroups (native; groups.rs): leveling characters form parties of similar level.
    /// Absent means on (it only counts with leveling on).
    pub level_groups: bool,
    /// groups.rs: a group of one; a party with someone else in it is left.
    pub solo: bool,
    /// groups.rs: the plan's generation for this character (a new one starts the applications afresh).
    pub plan: u64,
    /// groups.rs carry groups: exp share is what carries the members (reward_group.go), so a
    /// party this character leads without it is left and formed again with it.
    pub need_exp_share: bool,
}

impl PartySettings {
    pub fn from_profile(pr: &Value) -> PartySettings {
        let p = &pr["party"];
        let b = |k: &str| p[k].as_bool().unwrap_or(false);
        let n = |k: &str, d: u64| p[k].as_u64().unwrap_or(d);
        let names = |k: &str| p[k].as_str().unwrap_or("").to_lowercase().split([',', ';', '\n']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
        let invite = b("invite");
        let invite_names = if invite { names("inviteNames") } else { vec![] };
        let mut accept_names = names("acceptNames");
        accept_names.extend(invite_names.iter().cloned());
        PartySettings {
            join_main: b("joinMain"),
            main_name: p["mainName"].as_str().unwrap_or("").trim().to_string(),
            auto_recruit: b("autoRecruit"),
            auto_accept: b("autoAcceptMatching"),
            accept_names,
            invite,
            invite_names,
            accept_res: b("acceptRes"),
            auto_res: b("autoRes"),
            res_radius: p["resRadius"].as_f64().unwrap_or(600.0) as f32,
            revive_wait_s: n("reviveWaitS", 20),
            title: p["title"].as_str().unwrap_or("").trim().to_string(),
            purpose: n("purpose", 0) as u8,
            min: n("min", 1) as u8,
            max: n("max", 90) as u8,
            exp_share: b("expShare"),
            item_share: b("itemShare"),
            level_groups: p["levelGroups"].as_bool().unwrap_or(true),
            solo: false,
            plan: 0,
            need_exp_share: false,
        }
    }
}

// ───────────────────────────── the bot's party play ─────────────────────────────

/// How long an offered resurrection may be answered.
pub const RES_WINDOW: Duration = Duration::from_secs(31);
/// After APPLY_TRIES applications to the main with no join, the next waits APPLY_REST. The main
/// may be played by hand, with nobody there to accept.
pub const APPLY_TRIES: u32 = 3;
pub const APPLY_REST: Duration = Duration::from_secs(600);
// Every living member casting on every corpse at once wastes casts and kills casters: one caster per
// corpse, the living member in view with the lowest member id first; each next one in that order
// steps in CASTER_STEP later if the corpse is still down (capped by MAX_LINE_WAIT and reviveWaitS so
// casters always get to cast well before the victim revives in town). No cast while under RES_MIN_HP_PCT HP or with
// RES_MAX_ATTACKERS or more monsters on it.
pub const CASTER_STEP: Duration = Duration::from_secs(3);
pub const MAX_LINE_WAIT: Duration = Duration::from_secs(8);
const RES_CAST_BUDGET_S: u64 = 12;
const CASTER_REPORT_TTL: Duration = Duration::from_secs(15);
pub const RES_MIN_HP_PCT: u32 = 60;
pub const RES_MAX_ATTACKERS: usize = 2;
const ATTACK_RECENT: Duration = Duration::from_secs(6);

/// Process-wide peer caster status, keyed by `(party_leader, lowercase_name)`.
#[derive(Debug, Clone)]
pub struct CasterReport {
    pub can_raise: bool,
    pub handling: Option<u32>,
    pub skipped: Vec<u32>,
    updated: Instant,
}

impl CasterReport {
    pub fn new(can_raise: bool, handling: Option<u32>, skipped: Vec<u32>) -> Self {
        Self { can_raise, handling, skipped, updated: Instant::now() }
    }
}

static CASTERS: OnceLock<Mutex<HashMap<(u32, String), CasterReport>>> = OnceLock::new();

fn casters_map() -> &'static Mutex<HashMap<(u32, String), CasterReport>> {
    CASTERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Publish this character's current resurrection capability/state for party peers in the same process.
pub fn report_caster(leader: u32, name: &str, report: CasterReport) {
    if leader == 0 || name.is_empty() {
        return;
    }
    let now = Instant::now();
    let mut map = casters_map().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, r| now.saturating_duration_since(r.updated) < CASTER_REPORT_TTL);
    map.insert((leader, name.to_lowercase()), report);
}

/// Remove a stopped/left character's caster report from the process-wide registry.
pub fn forget_caster(name: &str) {
    if name.is_empty() {
        return;
    }
    let lower = name.to_lowercase();
    let mut map = casters_map().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|(_, n), _| n != &lower);
}

fn peer_caster(leader: u32, name: &str) -> Option<CasterReport> {
    if leader == 0 || name.is_empty() {
        return None;
    }
    let now = Instant::now();
    let map = casters_map().lock().unwrap_or_else(|e| e.into_inner());
    map.get(&(leader, name.to_lowercase())).filter(|r| now.saturating_duration_since(r.updated) < CASTER_REPORT_TTL).cloned()
}

/// The applications to a main since the last join, and the rest after too many.
#[derive(Default)]
pub struct Applications {
    sent: u32,
    rest_until: Option<Instant>,
    /// The settings they were made under (the main's name and the plan, while joining).
    made_for: Option<String>,
}

impl Applications {
    /// New settings start afresh: true when they are new.
    fn renew(&mut self, key: Option<String>) -> bool {
        if self.made_for == key {
            return false;
        }
        *self = Applications { made_for: key, ..Default::default() };
        true
    }

    pub fn joined(&mut self) {
        self.sent = 0;
        self.rest_until = None;
    }

    pub fn one_sent(&mut self) {
        self.sent += 1;
    }

    /// Another may be sent. After APPLY_TRIES with no join a rest begins (one message, so one log
    /// line).
    pub fn open(&mut self, main: &str, message: &mut String, now: Instant) -> bool {
        if self.sent >= APPLY_TRIES {
            self.sent = 0;
            self.rest_until = Some(now + APPLY_REST);
            *message = format!("applied to {main}'s party {APPLY_TRIES} times with no join; trying again in {} minutes", APPLY_REST.as_secs() / 60);
        }
        if self.rest_until.is_some_and(|t| now < t) {
            return false;
        }
        self.rest_until = None;
        true
    }
}

/// The members that are down, each since when (the turns of CASTER_STEP count from then).
#[derive(Default)]
pub struct CorpseLine {
    down: Vec<(u32, Instant)>,
}

impl CorpseLine {
    fn look(&mut self, w: &World, now: Instant) {
        let fallen: Vec<u32> = w.social.members.iter().filter(|m| m.id != 0 && !m.name.eq_ignore_ascii_case(&w.me.name) && m.status & 15 == 0).map(|m| m.id).collect();
        self.down.retain(|(id, _)| fallen.contains(id));
        for id in fallen {
            if !self.down.iter().any(|(d, _)| *d == id) {
                self.down.push((id, now));
            }
        }
    }

    /// A member is down.
    pub fn any(&self) -> bool {
        !self.down.is_empty()
    }

    /// How many eligible casters are ahead of us in line for this corpse while it is their turn; None when it is ours.
    pub fn ahead(&self, w: &World, set: &PartySettings, member: u32, corpse: &Pos, now: Instant) -> Option<u32> {
        let (rank, active_ahead) = caster_line(w, set, member, corpse);
        if rank == 0 {
            return None;
        }
        let revive_wait = if set.revive_wait_s == 0 { 20 } else { set.revive_wait_s };
        let max_wait = Duration::from_secs(revive_wait.saturating_sub(RES_CAST_BUDGET_S)).min(MAX_LINE_WAIT);
        let wait = if active_ahead { max_wait } else { CASTER_STEP.saturating_mul(rank).min(max_wait) };
        let since = self.down.iter().find(|(id, _)| *id == member).map(|(_, t)| *t).unwrap_or(now);
        (now < since + wait).then_some(rank)
    }
}

/// Why a cast now would likely end in our own death: low HP, or several monsters on us.
pub fn under_pressure(w: &World, now: Instant) -> Option<String> {
    if w.me.max_hp > 0 && w.me.hp * 100 < w.me.max_hp * RES_MIN_HP_PCT {
        return Some(format!("HP {}%", w.me.hp * 100 / w.me.max_hp));
    }
    let on_us = w.combat.attackers.iter().filter(|(g, t)| now.saturating_duration_since(**t) < ATTACK_RECENT && w.ents.get(g).is_some_and(|e| !e.dead)).count();
    (on_us >= RES_MAX_ATTACKERS).then(|| format!("{on_us} attacking"))
}

/// Our place in line for `fallen`'s corpse: eligible living casters in reach of `corpse` (not the fallen one)
/// with a lower member id than ours, and whether one ahead is actively handling this corpse.
fn caster_line(w: &World, set: &PartySettings, fallen: u32, corpse: &Pos) -> (u32, bool) {
    let s = &w.social;
    let Some(mine) = s.members.iter().find(|m| m.name.eq_ignore_ascii_case(&w.me.name)).map(|m| m.id).or(s.self_id) else {
        return (0, false);
    };
    let mut rank = 0u32;
    let mut active_ahead = false;
    for m in &s.members {
        if m.id == 0 || m.id == fallen || m.id >= mine || m.name.eq_ignore_ascii_case(&w.me.name) {
            continue;
        }
        if m.status & 15 < 6 {
            continue;
        }
        let in_reach = w.ents.values().any(|e| {
            e.kind == Kind::Player
                && !e.dead
                && e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&m.name))
                && e.pos.dist(corpse).is_some_and(|d| d <= set.res_radius)
        });
        if !in_reach {
            continue;
        }
        match peer_caster(s.leader, &m.name) {
            Some(rep) => {
                if rep.skipped.contains(&fallen) {
                    continue;
                } else if rep.handling == Some(fallen) {
                    rank += 1;
                    active_ahead = true;
                } else if rep.can_raise {
                    rank += 1;
                }
            }
            None => rank += 1,
        }
    }
    (rank, active_ahead)
}

/// A carry group's party must share experience (groups.rs): the message when this character leads one
/// without it, which is left then.
pub fn lacks_exp_share(w: &World, set: &PartySettings) -> Option<&'static str> {
    let mine = w.social.leader != 0 && w.social.self_id == Some(w.social.leader);
    (set.need_exp_share && mine && w.social.options & 1 == 0).then_some("this party does not share experience; leaving it to form a carry party with exp share")
}

#[derive(Default)]
pub struct Party {
    pub message: String,
    membership: Membership,
    applications: Applications,
    consented_at: Option<Instant>,
    /// The last offer said yes to (Social::resurrection_seq).
    consented_seq: u32,
    line: CorpseLine,
    rescuer: Rescuer,
    /// Where raising a member stands, and lines for the log.
    pub raising: String,
    pub notices: Vec<String>,
    /// Set by the bot while a member's resurrection is not to be taken (a town revive for supplies).
    pub decline_res: Option<String>,
}

impl Party {
    /// Yes to a member's offer while dead.
    fn accept_resurrection(&mut self, w: &World, set: &PartySettings, now: Instant) -> Option<Frame> {
        let (gid, mutation) = w.social.resurrection?;
        if !w.me.dead {
            return None;
        }
        let name = w.ents.get(&gid).and_then(|e| e.name.as_deref()).map(str::to_string);
        let why = if !set.accept_res {
            Some("acceptRes is off".to_string())
        } else if let Some(why) = &self.decline_res {
            Some(why.clone())
        } else if mutation {
            Some("a mutation revival".to_string())
        } else {
            match &name {
                None => Some(format!("caster {gid:#x} is not in view")),
                Some(n) if *n == w.me.name || !w.social.members.iter().any(|m| m.name == *n) => Some(format!("{n} is not in the party")),
                _ => None,
            }
        };
        if let Some(why) = why {
            self.message = format!("resurrection offered, not taken: {why}");
            return None;
        }
        let name = name?;
        if self.consented_seq == w.social.resurrection_seq || !party_logic::may_answer(self.consented_at, now) {
            return None;
        }
        self.consented_at = Some(now);
        self.consented_seq = w.social.resurrection_seq;
        self.message = format!("accepting the resurrection from {name}");
        Some(consent())
    }

    /// A living party member in view: the dead character waits reviveWaitS for a resurrection.
    pub fn helper_near(w: &World) -> bool {
        w.social.members.iter().any(|m| {
            !m.name.eq_ignore_ascii_case(&w.me.name)
                && m.status & 15 != 0
                && w.ents.values().any(|e| e.kind == Kind::Player && e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&m.name)) && !e.dead)
        })
    }

    /// Member id we are currently walking out to raise or actively casting on (within post-cast grace).
    pub fn active_raise_target(&self, now: Instant) -> Option<u32> {
        self.rescuer.active_target(now)
    }

    /// Member ids we already offered a raise or rested after a failed walk.
    pub fn skipped_raise_targets(&self, now: Instant) -> Vec<u32> {
        self.rescuer.skipped_targets(now)
    }

    /// One command or none; `message` says where the party stands.
    pub fn tick(&mut self, w: &World, refs: &RefView, set: &PartySettings, now: Instant) -> Option<Frame> {
        self.line.look(w, now);
        if let Some(f) = self.accept_resurrection(w, set, now) {
            return Some(f);
        }
        // Another main or leveling plan (groups.rs): nothing has been applied for yet.
        if self.applications.renew(party_logic::main_to_join(set).map(|main| format!("{}#{}", main.to_lowercase(), set.plan))) {
            self.membership.start_over();
        }
        if set.solo {
            // groups.rs: a group of one leaves a party someone else is in (an old plan's).
            let me = w.me.name.to_lowercase();
            if !w.social.members.iter().any(|m| m.name.to_lowercase() != me) {
                self.membership.stay();
                self.message.clear();
                return None;
            }
            self.message = "no longer in this leveling group; leaving the party".into();
            return self.membership.leave(now);
        }
        self.membership.step(&party_logic::View { w, refs, set, now }, &mut self.applications, &mut self.message)
    }

    /// The character has other orders: no rescue.
    pub fn cancel(&mut self) {
        self.rescuer.drop_it();
    }

    /// Clear an active raise cast hold (for example, after a server cast refusal).
    pub fn cancel_raise_hold(&mut self) {
        self.rescuer.cancel_cast_hold();
    }

    /// Raise fallen members (raise.rs).
    #[allow(clippy::too_many_arguments)]
    pub fn resurrect(&mut self, w: &World, refs: &RefView, set: &PartySettings, home: &Pos, nav: Option<&Product>, casting: bool, may_cast: bool, now: Instant) -> Rescue {
        self.line.look(w, now);
        let v = raise::View { w, refs, set, home, nav, casting, may_cast, now };
        self.rescuer.step(&v, &self.line, &mut self.raising, &mut self.notices)
    }
}

/// Whether a ground item owned by `owner` is ours to take: our own drop, or a member's when the
/// party shares items (the server refuses member drops otherwise; party/loot.go).
pub fn owns_drop(w: &World, owner: u32) -> bool {
    owner == w.me.gid || (w.social.options & 2 != 0 && w.social.members.iter().any(|m| m.id == owner))
}

/// The deck's Party column: the party as the game sends it, and where the bot's party logic stands.
pub fn summary(w: &World, party: Option<&Party>) -> Value {
    let s = &w.social;
    let leader = s.members.iter().find(|m| m.id == s.leader).map(|m| m.name.clone());
    let members: Vec<Value> = s
        .members
        .iter()
        .map(|m| serde_json::json!({ "name": m.name, "level": m.level, "hp": m.status & 15, "mp": m.status >> 4, "leader": m.id == s.leader }))
        .collect();
    let down = s.members.iter().filter(|m| m.name != w.me.name && m.status & 15 == 0).count();
    serde_json::json!({
        "inParty": !s.members.is_empty(),
        "leader": leader,
        "lead": s.leader != 0 && s.self_id == Some(s.leader),
        "size": s.members.len(),
        "cap": party_logic::seats(s.options),
        "itemShare": s.options & 2 != 0,
        "down": down,
        "members": members,
        "status": party.map(|p| p.message.as_str()).unwrap_or(""),
        "raising": party.map(|p| p.raising.as_str()).unwrap_or(""),
    })
}
