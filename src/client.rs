//! One character's connection: HTTP login → tickets → WebSocket (HELLO/WELCOME) → EnterWorld →
//! native frames into `World`. Keeps the transport healthy: PONG to every PING, a PING every 5 s,
//! StreamAck (0x0B) once a second, 0x36DD after resets and 0x3012 when the object list is final.
//!
//! Parts (the reasons of the server's goodbye) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::{
    sync::{atomic::{AtomicU32, Ordering}, Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use reqwest::{header, Url};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Bytes, Message};

use crate::{
    bot::Bot,
    mall::Buyer,
    mall_orders::SharedLedger,
    profile,
    refs::{self, RefView, Refs},
    wire::{frame, Rd},
    world::{Out, World},
};

/// The release protocol declared first: the newest one whose wire changes this client was checked
/// against (opensro releaseprotocol.go). 24 trade gold above u32, only when a side sends it;
/// 25 the references contract 4 (gachaPool, unread here); 26 a pet shield flag on 0x3FB2 (unread);
/// 27 a longer 0xB45A grant for the Battle Arena manager alone.
/// 28 no wire change: asset schema 6, archive images as .texture (item icons included).
/// 29 attendance contract 1: item lists per tier on 0x3FD2 (the attendance snapshot, unread here).
/// 30 the top bits of an item body's reference mark a bound item (world::MARK_*, masked in `item_body`);
/// the shop takes a bound item only to discard it (never sent) and the warehouse locks it to its owner.
/// 31 one more mark on that reference: a reward for one gold sale on the market.
/// 32 a trailing meter on the duel state 0x3FE1 (unread here).
/// 33 scaled solo Survival Arena monster spawns set mask bit 2 and append [u8 level][u32 max_hp] (world.rs).
/// 34 a skill action's normal end sends no 0xB505 mode 2 any more (never read here: a cast is over at its
/// hit, and 0xB2CD still opens and closes the action).
/// 35 who pays the Cave of Discipline's entry (a window the bot never opens).
pub const RELEASE_PROTOCOL: u32 = 35;
/// The oldest one a server may still ask for.
pub const RELEASE_PROTOCOL_MIN: u32 = 25;
/// How far past RELEASE_PROTOCOL a server may ask: such a protocol is declared without being
/// checked (most releases change nothing the bot uses), with the risky actions held.
pub const RELEASE_PROTOCOL_AHEAD: u32 = 20;
/// What requests declare now: changed when a 426 names another protocol (one shard, one release).
static PROTOCOL: AtomicU32 = AtomicU32::new(RELEASE_PROTOCOL);
/// The protocol in use when it is newer than RELEASE_PROTOCOL (0: a checked one).
static UNCHECKED: AtomicU32 = AtomicU32::new(0);

/// The protocol to declare after a 426 to `declared`: one this build checked, or a newer one up to
/// RELEASE_PROTOCOL_AHEAD past it. None for anything else (the login then fails as before).
pub fn protocol_after_426(declared: u32, body: &str) -> Option<u32> {
    let v: Value = serde_json::from_str(body).ok()?;
    let wanted = u32::try_from(v["protocol"].as_u64()?).ok()?;
    (v["error"] == "client-outdated" && wanted != declared && (RELEASE_PROTOCOL_MIN..=RELEASE_PROTOCOL + RELEASE_PROTOCOL_AHEAD).contains(&wanted)).then_some(wanted)
}

/// Declare `p` from now on. A protocol newer than this build checked holds the risky actions
/// (gold trades, storage, Item Mall buys) for the whole process; returns whether it changed.
pub fn use_protocol(p: u32) -> bool {
    UNCHECKED.store(if p > RELEASE_PROTOCOL { p } else { 0 }, Ordering::Relaxed);
    PROTOCOL.swap(p, Ordering::Relaxed) != p
}

/// The protocol in use when this build never checked it: gold trades, storage deposits and Item Mall
/// buys wait (a changed layout there can lose gold or items); hunting goes on.
pub fn protocol_unchecked() -> Option<u32> {
    Some(UNCHECKED.load(Ordering::Relaxed)).filter(|p| *p != 0)
}

/// The line the windows show while protocol_unchecked.
pub fn protocol_note() -> Option<String> {
    protocol_unchecked().map(|p| {
        format!("the server uses release protocol {p}, newer than this build checked ({RELEASE_PROTOCOL}): hunting goes on; gold trades, storage and Item Mall buys wait for an update")
    })
}

/// The references contracts read here (3, and 4 with release protocol 25); a newer one too while
/// the protocol is unchecked (its new fields are not read).
pub fn references_supported(version: &Value) -> bool {
    references_supported_with(version, protocol_unchecked().is_some())
}

pub fn references_supported_with(version: &Value, unchecked: bool) -> bool {
    match version.as_u64() {
        Some(3 | 4) => true,
        Some(v) => unchecked && v > 4 && v < 100,
        None => false,
    }
}

/// Failures of a character's sessions on an unchecked protocol that stop it: so many within the
/// window (a layout this build cannot read fails every session the same way).
pub const UNCHECKED_FAILS: usize = 3;
pub const UNCHECKED_FAIL_WINDOW: Duration = Duration::from_secs(30 * 60);

/// The game server refused because it is down for the moment (maintenance, a restart, full), not
/// because of this client: such a failure is retried and never counts against a new protocol
/// (unchecked_failures_stop). A maintenance often comes with a new release protocol, and every
/// login fails during it: counted, it stopped every character for good (2026-12-04). So does a
/// server list with no shard open yet (sign_in: "no open server"), the answer during a restart.
pub fn server_unavailable(msg: &str) -> bool {
    ["MAINTENANCE", "SHARD_OFFLINE", "SHARD_FULL", "no open server"].iter().any(|c| msg.contains(c))
}

/// Count a failed session at `now`; true when the character should stop.
pub fn unchecked_failures_stop(fails: &mut Vec<Instant>, now: Instant) -> bool {
    fails.retain(|t| now.duration_since(*t) < UNCHECKED_FAIL_WINDOW);
    fails.push(now);
    fails.len() >= UNCHECKED_FAILS
}

const OP_HELLO: u16 = 1;
const OP_WELCOME: u16 = 2;
const OP_PING: u16 = 3;
const OP_PONG: u16 = 4;
const OP_BYE: u16 = 5;
const OP_ENTER_WORLD: u16 = 6;
const OP_ENTER_RESULT: u16 = 7;
const OP_STREAM_ACK: u16 = 0x0B;
const OP_TRANSPORT_REPORT: u16 = 0x0C;

pub struct Login {
    pub label: String,
    pub api: String,
    pub id: String,
    pub password: String,
    /// Server name or id; empty picks the first open, non-test server.
    pub server: String,
    /// Character name; empty enters the only character.
    pub character: String,
    /// Hunt with the character's NIX Deck bot profile; false = read-only.
    pub hunt: bool,
    /// Test switch: start a town trip at once (the round in town, or a return scroll first).
    pub town_now: bool,
    /// Asked to stop: leave the world (character select) and end the session.
    pub stop: Option<Arc<tokio::sync::Notify>>,
    /// Called once per session with the character it entered (the deck saves it for a row that
    /// named none, so its settings are found under the name the bot loads them by).
    pub on_entered: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

/// What a running session publishes for the probe.
#[derive(Default)]
pub struct Live {
    pub phase: String,
    pub world: Option<Value>,
    pub ping_ms: Option<u128>,
    pub stream_pos: u32,
    pub error: Option<String>,
    pub bye: Option<u8>,
    pub in_world_at: Option<Instant>,
    /// Deaths in play and reconnects, for the whole run (every session of it).
    pub deaths: u32,
    pub reconnects: u32,
    /// The deck saved this character's settings: the bot reloads its profile.
    pub reload_profile: bool,
    /// The Item Mall spending of the character in the world.
    mall: Option<MallRun>,
    /// Chat for the whole run, in memory only (NIX Deck's ChatLog): every channel, numbered.
    pub chat: Chat,
    /// The watchdog turns hunting off and on: a fresh bot (it un-parks too), the stats kept.
    pub restart_bot: bool,
    /// The learned skills for the deck's picker (profile_edit::learned_skills), when they change.
    pub skills: Vec<Value>,
    /// Stats: earlier sessions of this run, the current one, and the offset a reset leaves.
    pub stats_carried: crate::stats::Stats,
    pub stats_session: crate::stats::Stats,
    pub stats_offset: crate::stats::Stats,
    /// The bag and pet as the Inventory tab shows them (stock::bag), refreshed on a change.
    pub inventory: Value,
    /// The drops seen and what became of them (drop_log.rs), refreshed on a change.
    pub drops: Value,
    /// What `skills` was made from (profile_edit::learned_key).
    skills_from: (usize, Option<u32>, usize),
    /// Memory parts of the session, for the fleet's status: reference rows its view reads besides
    /// the references file (counted in each part), and the largest frame received.
    pub ref_rows: usize,
    pub largest_frame: usize,
}

/// A character's Item Mall ledger: one server and character has one.
#[derive(Clone)]
struct MallRun {
    server: String,
    character: String,
    ledger: SharedLedger,
}

impl Live {
    /// The ledger of this character: the one so far, or a new one when another was in the world.
    pub fn mall_ledger(&mut self, server: &str, character: &str) -> SharedLedger {
        if let Some(m) = self.mall.as_ref().filter(|m| m.server == server && m.character.eq_ignore_ascii_case(character)) {
            return m.ledger.clone();
        }
        let ledger = SharedLedger::default();
        self.mall = Some(MallRun { server: server.into(), character: character.into(), ledger: ledger.clone() });
        ledger
    }

    /// Go on with the ledger of an earlier run (the watchdog's restart of the account).
    pub fn take_over_mall(&mut self, earlier: &Live) {
        self.mall = earlier.mall.clone();
    }
}

pub type Shared = Arc<Mutex<Live>>;

/// The channels that count as unread and can alert (NIX Deck's Chat.Shown): PM, GM, party, guild, union.
pub const CHAT_SHOWN: [u8; 5] = [2, 3, 4, 5, 11];
/// Lines kept per character: the Chat tab and the server's detail show the last 300.
pub const CHAT_KEEP: usize = 300;
const CHAT_ACK_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Chat {
    pub lines: std::collections::VecDeque<(u64, crate::world::ChatLine)>,
    pub seq: u64,
    pub unread: u32,
    pub unread_gm: u32,
    pub last_whisperer: String,
    /// Messages the deck asked to send: channel, target, text.
    pub outbox: std::collections::VecDeque<(u8, String, String)>,
    /// The last line the alerts have looked at.
    pub alerted: u64,
}

impl Chat {
    pub fn add(&mut self, line: crate::world::ChatLine) {
        if !line.outgoing && CHAT_SHOWN.contains(&line.channel) {
            self.unread += 1;
            if line.channel == 3 {
                self.unread_gm += 1;
            }
            if line.channel == 2 {
                self.last_whisperer = line.name.clone();
            }
        }
        self.seq += 1;
        self.lines.push_back((self.seq, line));
        while self.lines.len() > CHAT_KEEP {
            self.lines.pop_front();
        }
    }
}

fn set(live: &Shared, phase: &str) {
    live.lock().unwrap().phase = phase.to_string();
}

pub(crate) struct Api {
    pub(crate) http: reqwest::Client,
    pub(crate) base: String,
    pub(crate) token: Option<String>,
}

impl Api {
    pub(crate) async fn call(&self, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let mut retried = false;
        let (status, text) = loop {
            let declared = PROTOCOL.load(Ordering::Relaxed);
            let mut rq = match &body {
                Some(b) => self.http.post(&url).json(b),
                None => self.http.get(&url),
            };
            rq = rq.header("X-OpenSRO-Protocol", declared.to_string());
            if let Some(t) = &self.token {
                rq = rq.bearer_auth(t);
            }
            let resp = rq.send().await.with_context(|| format!("{path}"))?;
            let status = resp.status();
            let text = resp.text().await?;
            // A 426 is refused before its handler runs, so the same request is safe to send again.
            if status.as_u16() == 426 && !retried {
                if let Some(p) = protocol_after_426(declared, &text) {
                    // Many sessions learn it at once: one line.
                    if use_protocol(p) {
                        match protocol_note() {
                            Some(note) => eprintln!("{note}"),
                            None => eprintln!("the server wants release protocol {p} (was {declared}): using it"),
                        }
                    }
                    retried = true;
                    continue;
                }
            }
            break (status, text);
        };
        if status.as_u16() == 426 {
            bail!("{path}: 426 client outdated (server wants another release protocol): {text}");
        }
        if !status.is_success() {
            bail!("{path}: HTTP {status}: {}", text.chars().take(300).collect::<String>());
        }
        serde_json::from_str(&text).with_context(|| format!("{path}: bad JSON"))
    }

    async fn ticket(&self, path: &str, body: Value) -> Result<String> {
        let v = self.call(path, Some(body)).await?;
        match (v["ok"].as_bool(), v["token"].as_str()) {
            (Some(true), Some(t)) if !t.is_empty() => Ok(t.to_string()),
            _ => bail!("{path} refused: {v}"),
        }
    }
}

/// Waits between attempts, how long back in the world resets the count, and
/// when to give up.
const RECONNECT_DELAYS: [u64; 4] = [4, 10, 20, 30];
/// A hunting session not yet in the world: tries before it fails (about an hour at a minute each).
const PRE_WORLD_TRIES_HUNT: u32 = 60;
const RECONNECT_SETTLED: Duration = Duration::from_secs(60);
/// BYE 6 (replaced): waited this long, then reconnected; a second within REPLACED_AGAIN is final.
const REPLACED_WAIT: Duration = Duration::from_secs(60);
const REPLACED_AGAIN: Duration = Duration::from_secs(600);
const RECONNECT_GIVE_UP: Duration = Duration::from_secs(12 * 3600);

/// Why a lost session must not be brought back: another session took the character (BYE 6), or
/// the login itself is refused (retrying would not change it). A refusal because the game server
/// is down or full (server_unavailable: maintenance, a restart, a crash) passes, so it is retried.
fn final_loss(bye: Option<u8>, msg: &str) -> Option<&'static str> {
    if bye == Some(6) {
        return Some("taken by another session");
    }
    if server_unavailable(msg) {
        return None;
    }
    if msg.contains("login refused") || msg.contains("426 client outdated") || msg.contains("pick a character") {
        return Some("the login is refused");
    }
    None
}

pub async fn run(login: Login, live: Shared, http: reqwest::Client) -> Result<()> {
    let name = if login.character.is_empty() { login.label.clone() } else { login.character.clone() };
    let mut attempt = 0;
    // Once in the world, any way out is brought back: since when, tries.
    let mut been_in_world = false;
    let mut outage: Option<(Instant, usize)> = None;
    // The last BYE 6. The server sends it both when another client takes the character and when
    // the login holds more than 4 sessions (transport hub admitAccountSession evicts the oldest:
    // after a mass disconnect the old sessions still count while this login's characters
    // reconnect). The first is waited out and retried; a second within REPLACED_AGAIN is final.
    let mut replaced_at: Option<Instant> = None;
    // Failed sessions while the protocol is unchecked (unchecked_failures_stop).
    let mut unchecked_fails: Vec<Instant> = vec![];
    loop {
        attempt += 1;
        let r = session(&login, &live, http.clone()).await;
        {
            // The session's stats join the run's (a reconnect starts a new session).
            let mut l = live.lock().unwrap();
            l.stats_carried = l.stats_carried.plus(l.stats_session);
            l.stats_session = Default::default();
            // Learned skills are the session's own: none while it reconnects, until the next
            // session's world has them.
            l.skills.clear();
            l.skills_from = Default::default();
        }
        let Err(e) = r else { return Ok(()) };
        let (phase, bye, in_world_at) = {
            let l = live.lock().unwrap();
            (l.phase.clone(), l.bye, l.in_world_at)
        };
        let msg = format!("{phase}: {e:#}");
        been_in_world |= in_world_at.is_some();
        if let Some(p) = protocol_unchecked().filter(|_| bye != Some(6) && !server_unavailable(&msg)) {
            if unchecked_failures_stop(&mut unchecked_fails, Instant::now()) {
                let why = format!(
                    "stopped: {UNCHECKED_FAILS} failed sessions in {} min on release protocol {p}, newer than this build checked ({RELEASE_PROTOCOL}); update NIX. Last: {msg}",
                    UNCHECKED_FAIL_WINDOW.as_secs() / 60
                );
                crate::logfile::note(&name, &why);
                let mut l = live.lock().unwrap();
                l.error = Some(why);
                l.phase = "failed".into();
                return Err(e);
            }
        }
        let replaced_twice = bye == Some(6) && replaced_at.is_some_and(|t| t.elapsed() < REPLACED_AGAIN);
        if login.hunt && been_in_world && bye == Some(6) && !replaced_twice {
            replaced_at = Some(Instant::now());
            crate::logfile::note(&name, &format!("connection lost ({msg}): replaced (another client, or the login's 4-session limit); reconnecting in {} s", REPLACED_WAIT.as_secs()));
            {
                let mut l = live.lock().unwrap();
                l.reconnects += 1;
                l.phase = "reconnecting (replaced)".into();
                l.error = Some(msg);
                l.in_world_at = None;
                l.bye = None;
            }
            let stopped = async {
                match &login.stop {
                    Some(s) => s.notified().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(REPLACED_WAIT) => {}
                _ = stopped => {
                    let mut l = live.lock().unwrap();
                    l.phase = "stopped".into();
                    l.error = None;
                    return Ok(());
                }
            }
            continue;
        }
        if login.hunt && been_in_world {
            if let Some(why) = final_loss(bye, &msg) {
                crate::logfile::note(&name, &format!("connection lost ({msg}); not reconnecting: {why}"));
            } else {
                // A session that stayed in the world a while starts a new outage.
                if in_world_at.is_some_and(|t| t.elapsed() >= RECONNECT_SETTLED) {
                    outage = None;
                }
                let (since, tries) = outage.get_or_insert((Instant::now(), 0));
                if since.elapsed() > RECONNECT_GIVE_UP {
                    let mut l = live.lock().unwrap();
                    l.error = Some(format!("gave up reconnecting after 12 hours; last: {msg}"));
                    l.phase = "failed".into();
                    return Err(e);
                }
                let delay = RECONNECT_DELAYS[(*tries).min(RECONNECT_DELAYS.len() - 1)];
                *tries += 1;
                let n = *tries;
                crate::logfile::note(&name, &format!("connection lost ({msg}): reconnecting in {delay} s (attempt {n})"));
                {
                    let mut l = live.lock().unwrap();
                    l.reconnects += 1;
                    l.phase = format!("reconnecting (attempt {n})");
                    l.error = Some(msg);
                    l.in_world_at = None;
                    l.bye = None;
                }
                let stopped = async {
                    match &login.stop {
                        Some(s) => s.notified().await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    _ = stopped => {
                        let mut l = live.lock().unwrap();
                        l.phase = "stopped".into();
                        l.error = None;
                        return Ok(());
                    }
                }
                continue;
            }
        }
        // Transport hiccups before the world are retried; refusals and decode failures are not.
        // A connect timeout (10060) or a DNS failure during a server outage is one too; a hunting
        // session (left running unattended) keeps trying, 10 s more each time up to a minute.
        let transient = [
            "Connection reset", "connection closed", "forcibly closed", "10054", "10060", "timed out", "did not properly respond",
            "connection attempt failed", "dns error", "No such host", "error sending request", "HTTP 5", "error decoding response body",
            // The game server down or full (a restart): its login refusal passes too.
            "SHARD_OFFLINE", "SHARD_FULL",
            // The server list with no shard open yet (a restart after an update).
            "no open server",
        ]
        .iter()
        .any(|t| msg.contains(t));
        let tries = if login.hunt { PRE_WORLD_TRIES_HUNT } else { 3 };
        if transient && attempt < tries && live.lock().unwrap().in_world_at.is_none() {
            crate::logfile::note(&name, &format!("could not log in ({msg}): trying again (attempt {attempt})"));
            live.lock().unwrap().phase = format!("retry {attempt} after {phase}");
            let stopped = async {
                match &login.stop {
                    Some(s) => s.notified().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs((10 * attempt as u64).min(60))) => {}
                _ = stopped => {
                    let mut l = live.lock().unwrap();
                    l.phase = "stopped".into();
                    l.error = None;
                    return Ok(());
                }
            }
            continue;
        }
        let mut l = live.lock().unwrap();
        l.error = Some(msg);
        l.phase = "failed".into();
        return Err(e);
    }
}

/// login_limiter.go: 10 logins at once per client address, then one every 6 s. The deck keeps a
/// little under it (other logins may share the address).
const LOGIN_BURST: f64 = 8.0;
const LOGIN_REFILL: Duration = Duration::from_millis(6500);

/// Wait for a login slot of this process's shared budget.
pub(crate) async fn login_slot() {
    static GATE: std::sync::OnceLock<std::sync::Mutex<(f64, Instant)>> = std::sync::OnceLock::new();
    let gate = GATE.get_or_init(|| std::sync::Mutex::new((LOGIN_BURST, Instant::now())));
    loop {
        let wait = {
            let mut g = gate.lock().unwrap();
            let now = Instant::now();
            g.0 = (g.0 + now.duration_since(g.1).as_secs_f64() / LOGIN_REFILL.as_secs_f64()).min(LOGIN_BURST);
            g.1 = now;
            if g.0 >= 1.0 {
                g.0 -= 1.0;
                return;
            }
            Duration::from_secs_f64((1.0 - g.0) * LOGIN_REFILL.as_secs_f64())
        };
        tokio::time::sleep(wait).await;
    }
}

/// What a sign-in gives: the division (shard) and the transport address.
pub(crate) struct SignIn {
    pub(crate) division: String,
    pub(crate) transport_url: String,
}

/// The title screen: pick the login's server (or the first open one) and log in; the API keeps the
/// session token.
pub(crate) async fn sign_in(api: &mut Api, login: &Login, live: Option<&Shared>) -> Result<SignIn> {
    let step = |p: &str| {
        if let Some(l) = live {
            set(l, p);
        }
    };
    step("servers");
    let servers = api.call("/title/servers", None).await?;
    let servers = servers.as_array().ok_or_else(|| anyhow!("server list is not an array"))?;
    let pick = servers
        .iter()
        .find(|s| {
            !login.server.is_empty()
                && (s["id"].as_str() == Some(&login.server) || s["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&login.server)))
        })
        .or_else(|| servers.iter().find(|s| s["operating"] == true && s["isTest"] != true))
        .ok_or_else(|| anyhow!("no open server"))?;
    let server_id = pick["id"].as_str().unwrap_or("").to_string();

    step("login");
    // The server's per-address login budget (login_limiter.go): every login of this process takes
    // a slot first; a 429 waits the server's Retry-After and tries again, for as long as it takes
    // (Stop cuts a session that is still waiting).
    let body = json!({ "id": login.id, "password": login.password, "serverId": server_id });
    let mut refused = 0;
    let res = loop {
        login_slot().await;
        match api.call("/title/login", Some(body.clone())).await {
            Err(e) if format!("{e:#}").contains("HTTP 429") => {
                refused += 1;
                step(&format!("login (server busy, waiting; try {})", refused + 1));
                tokio::time::sleep(LOGIN_REFILL).await;
            }
            r => break r?,
        }
    };
    if res["ok"] != true {
        bail!("login refused: {} {}", res["code"], res["message"]);
    }
    let token = res["sessionToken"].as_str().ok_or_else(|| anyhow!("no session token"))?.to_string();
    let division = res["divisionId"].as_str().unwrap_or(&server_id).to_string();
    let transport_url = res["transportUrl"].as_str().unwrap_or("").to_string();
    api.token = Some(token);
    Ok(SignIn { division, transport_url })
}

async fn session(login: &Login, live: &Shared, http: reqwest::Client) -> Result<()> {
    let mut api = Api { http: http.clone(), base: login.api.trim_end_matches('/').to_string(), token: None };
    let SignIn { division, transport_url } = sign_in(&mut api, login, Some(live)).await?;

    set(live, "characters");
    let roster = api.call("/character/list", None).await?;
    let chars: Vec<String> =
        roster["characters"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(str::to_string)).collect();
    // The saved character, else (none saved) the one named like the account: a login that held one
    // character and gained more (Create characters) still enters the one it always did.
    let named = chars
        .iter()
        .find(|c| !login.character.is_empty() && c.eq_ignore_ascii_case(&login.character))
        .or_else(|| chars.iter().find(|c| login.character.is_empty() && c.eq_ignore_ascii_case(login.label.trim())));
    let character = if let Some(c) = named {
        c.clone()
    } else if chars.len() == 1 {
        if !login.character.is_empty() {
            eprintln!("{}: saved character {} not on the account; entering its only character {}", login.label, login.character, chars[0]);
        }
        chars[0].clone()
    } else if chars.is_empty() {
        bail!("this login has no character yet: make one with Create characters");
    } else {
        bail!("pick a character: {chars:?}");
    };
    if let Some(f) = &login.on_entered {
        f(&character);
    }

    // Transport base: transportUrl resolved against the API base, minus a trailing /transport/ws.
    let api_url = Url::parse(&api.base)?;
    let mut base = api_url.join(&transport_url)?.to_string();
    base = base.trim_end_matches('/').trim_end_matches("/transport/ws").trim_end_matches('/').to_string();
    let ws_url = format!("{}/transport/ws", base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1));

    set(live, "connecting");
    let ticket = api.ticket("/auth/transport-token", json!({})).await?;
    let config = WebSocketConfig::default().max_message_size(Some(64 << 20)).max_frame_size(Some(64 << 20)).read_buffer_size(WS_READ_BUFFER);
    let (ws, _) = tokio_tungstenite::connect_async_tls_with_config(&ws_url, Some(config), false, ws_connector())
        .await
        .with_context(|| format!("websocket {ws_url}"))?;
    let (mut tx, mut rx) = ws.split();
    let mut hello = vec![2u8, 0];
    hello.extend_from_slice(&(ticket.len() as u16).to_le_bytes());
    hello.extend_from_slice(ticket.as_bytes());
    tx.send(Message::binary(frame(OP_HELLO, &hello))).await?;

    let mut world = World::default();
    let mut view = RefView::new(refs::empty());
    let mut big = BigFrame::default();
    let mut parts = Parts::default();
    let mut pos: u32 = 0;
    let mut acked: u32 = 0;
    let mut welcomed = false;
    let mut entered = false;
    let mut entry_hp: Option<u32> = None;
    // Alive or dead after the last update: a death counts on the change (not at entry).
    let mut was_dead: Option<bool> = None;
    // The stock file (stock.rs): what was last written, and when.
    let mut stock_fp = 0u64;
    let mut stock_at: Option<Instant> = None;
    let mut drops_seen: Option<u64> = None;
    let mut ping_seq: u32 = 0;
    let mut ping_sent: Option<(u32, Instant)> = None;
    let mut ping = tokio::time::interval(Duration::from_secs(5));
    let mut ack = tokio::time::interval(Duration::from_secs(1));
    let mut publish = tokio::time::interval(Duration::from_secs(2));
    // Hunting asked for, but the character has no settings yet: no bot until it has (client.rs entry).
    let mut no_settings = false;
    let mut bot_tick = tokio::time::interval(Duration::from_millis(200));
    let mut bot: Option<Bot> = None;
    // The collision window around the character, loaded in the background (shared across sessions).
    let mut nav: Option<Arc<crate::nav::Product>> = None;
    let mut nav_loading: Option<u16> = None;
    let mut nav_failed: Option<(u16, Instant)> = None;
    let (nav_tx, mut nav_rx) = tokio::sync::mpsc::channel::<(u16, Result<Arc<crate::nav::Product>, String>)>(4);

    loop {
        tokio::select! {
            msg = rx.next() => {
                let Some(msg) = msg else { bail!("connection closed") };
                big.release();
                let data = match msg? {
                    Message::Binary(b) => b,
                    Message::Close(c) => bail!("closed: {c:?}"),
                    Message::Text(_) => bail!("text frame from server"),
                    _ => continue,
                };
                big.seen(&data);
                parts.largest = parts.largest.max(data.len());
                if data.len() < 2 { bail!("short frame"); }
                let op = u16::from_le_bytes([data[0], data[1]]);
                let p = &data[2..];
                match op {
                    OP_WELCOME => {
                        if p.len() != 27 || p[0] != 2 { bail!("bad WELCOME ({} bytes)", p.len()); }
                        if p[1] == 0 { pos = 0; acked = 0; }
                        welcomed = true;
                        tx.send(Message::binary(frame(OP_TRANSPORT_REPORT, &[1, 0]))).await?;
                        set(live, "entering");
                        let et = api.ticket("/auth/enterworld-token", json!({ "characterName": character, "divisionId": division })).await?;
                        let mut b = vec![];
                        for s in [&division, &character, &et] {
                            b.extend_from_slice(&(s.len() as u16).to_le_bytes());
                            b.extend_from_slice(s.as_bytes());
                        }
                        tx.send(Message::binary(frame(OP_ENTER_WORLD, &b))).await?;
                    }
                    OP_PING => tx.send(Message::binary(frame(OP_PONG, p))).await?,
                    OP_PONG => {
                        if let (Some((seq, at)), Ok(b)) = (ping_sent, <[u8; 4]>::try_from(p)) {
                            if u32::from_le_bytes(b) == seq {
                                live.lock().unwrap().ping_ms = Some(at.elapsed().as_millis());
                                ping_sent = None;
                            }
                        }
                    }
                    OP_BYE => {
                        let reason = p.first().copied().unwrap_or(255);
                        live.lock().unwrap().bye = Some(reason);
                        bail!("BYE {reason} ({})", bye_name(reason));
                    }
                    o if o <= 5 => {}
                    _ => {
                        pos = pos.wrapping_add(1);
                        if op == OP_ENTER_RESULT {
                            parts.entry = data.len();
                            let b = enter_result(p, &base, &http).await?;
                            view = RefView::new(b.1);
                            view.add_entry(&b.0);
                            world.bootstrap(&b.0, &view);
                            entered = true;
                            if login.hunt && bot.is_none() {
                                let profile = profile::load(&character);
                                // No settings: no bot. With defaults it would hunt with plain attacks,
                                // no potions and no loot, and die; it waits for settings instead
                                // (the publish tick starts it once they are saved).
                                no_settings = !profile.found;
                                if no_settings {
                                    eprintln!("{}: no NIX Deck bot profile for {character}; not hunting until it has settings", login.label);
                                    if let Some(mut log) = crate::logfile::LogFile::open(&character) {
                                        log.line('S', &crate::profile_edit::no_settings(&character));
                                        log.flush();
                                    }
                                }
                            }
                            if login.hunt && bot.is_none() && !no_settings {
                                let profile = profile::load(&character);
                                let mut b = Bot::new(profile, world.me.pos);
                                b.town_now = login.town_now;
                                b.mall = Buyer::new(live.lock().unwrap().mall_ledger(&division, &character));
                                b.log = crate::logfile::LogFile::open(&character);
                                if let Some(log) = b.log.as_mut() {
                                    let p = &world.me.pos;
                                    // The weapon worn.
                                    let weapon = world.bag.get(&crate::gear::WEAPON_SLOT).map(|s| view.item(s.ref_id).map(|i| i.name.to_string()).unwrap_or_else(|| format!("ref {}", s.ref_id))).unwrap_or_else(|| "none".into());
                                    log.line('S', &format!("in the world: level {} at {:04x}:{:.0},{:.0} · hp {}/{} · gold {} · weapon {weapon}", world.me.level, p.region, p.x, p.z, world.me.hp, world.me.max_hp, world.me.gold));
                                    log.flush();
                                }
                                bot = Some(b);
                            }
                            let mut l = live.lock().unwrap();
                            l.phase = "world".into();
                            l.in_world_at = Some(Instant::now());
                            l.error = None;
                        } else if entered && op == 14 {
                            // Commerce references: more item rows for later spawns and shops.
                            parts.op14 += 1;
                            parts.op14_bytes += data.len();
                            if !view.add_stream(p) {
                                world.decode_errors += 1;
                            }
                        } else if entered {
                            for o in world.apply(op, p, &view) {
                                let f = match o { Out::ResetAck => frame(0x36DD, &[]), Out::GameReady => frame(0x3012, &[]) };
                                tx.send(Message::binary(f)).await?;
                            }
                            if world.me.gid != 0 {
                                if was_dead == Some(false) && world.me.dead {
                                    live.lock().unwrap().deaths += 1;
                                }
                                was_dead = Some(world.me.dead);
                            }
                            // Read-only safety: a character that cannot fight back must not stand in
                            // a hunting area. Any HP loss (or death) takes it out of the world at once.
                            let me = &world.me;
                            if bot.is_none() && me.max_hp > 0 && entry_hp.is_none() && world.ready_sent > 0 && me.hp > 0 {
                                entry_hp = Some(me.hp);
                            }
                            if let Some(start) = entry_hp {
                                if me.dead || me.hp < start {
                                    let why = format!("left the world: HP {} → {}{}", start, me.hp, if me.dead { " (dead)" } else { "" });
                                    let _ = api.call("/title/character-select", Some(json!({}))).await;
                                    let _ = tx.send(Message::Close(None)).await;
                                    let mut l = live.lock().unwrap();
                                    l.world = Some(world.summary(&view));
                                    l.phase = "left".into();
                                    l.error = Some(why);
                                    return Ok(());
                                }
                            }
                        }
                        if data.len() >= 1 << 20 {
                            tx.send(Message::binary(frame(OP_STREAM_ACK, &pos.to_le_bytes()))).await?;
                            acked = pos;
                        }
                    }
                }
            }
            _ = ping.tick(), if welcomed => {
                ping_seq = ping_seq.wrapping_add(1);
                ping_sent = Some((ping_seq, Instant::now()));
                tx.send(Message::binary(frame(OP_PING, &ping_seq.to_le_bytes()))).await?;
            }
            _ = ack.tick(), if welcomed && pos != acked => {
                big.release();
                tx.send(Message::binary(frame(OP_STREAM_ACK, &pos.to_le_bytes()))).await?;
                acked = pos;
            }
            _ = async { match &login.stop { Some(n) => n.notified().await, None => std::future::pending().await } } => {
                let _ = api.call("/title/character-select", Some(json!({}))).await;
                let _ = tx.send(Message::Close(None)).await;
                let mut l = live.lock().unwrap();
                l.phase = "stopped".into();
                return Ok(());
            }
            Some((region, result)) = nav_rx.recv() => {
                nav_loading = None;
                match result {
                    Ok(p) => nav = Some(p),
                    Err(e) => {
                        nav_failed = Some((region, Instant::now()));
                        eprintln!("{}: collision for region {region:#06x} not loaded: {e}", login.label);
                    }
                }
            }
            _ = bot_tick.tick(), if entered && bot.is_some() => {
                let region = world.me.pos.region;
                let have = nav.as_ref().is_some_and(|p| p.region == region);
                let recently_failed = nav_failed.is_some_and(|(r, t)| r == region && t.elapsed() < Duration::from_secs(60));
                if !have && nav_loading != Some(region) && !recently_failed && region & 0x8000 == 0 && world.me.gid != 0 {
                    nav_loading = Some(region);
                    let (tx, http, api) = (nav_tx.clone(), http.clone(), api.base.clone());
                    let opening = crate::route::opening_maps();
                    tokio::spawn(async move {
                        let r = async {
                            let assets = shared_assets(&http, &api).await;
                            drop(opening);
                            let assets = assets?;
                            crate::route_search::window(&assets, region).await
                        }
                        .await
                        .map_err(|e| format!("{e:#}"));
                        let _ = tx.send((region, r)).await;
                        // The maps come first; the experience table is only for the deck's percentage.
                        if let Ok(assets) = shared_assets(&http, &api).await {
                            crate::levels::load(&assets).await;
                        }
                    });
                }
                let here = nav.as_deref().filter(|p| p.region == region);
                if std::mem::take(&mut live.lock().unwrap().reload_profile) {
                    bot.as_mut().unwrap().reload(profile::load(&character));
                }
                if std::mem::take(&mut live.lock().unwrap().restart_bot) {
                    // The session's counters so far join the run's; the new bot counts from zero.
                    let old = bot.take().unwrap();
                    {
                        let mut l = live.lock().unwrap();
                        l.stats_carried = l.stats_carried.plus(old.stats.session);
                        l.stats_session = Default::default();
                    }
                    drop(old);
                    let mut b = Bot::new(profile::load(&character), world.me.pos);
                    b.mall = Buyer::new(live.lock().unwrap().mall_ledger(&division, &character));
                    b.log = crate::logfile::LogFile::open(&character);
                    b.event("watchdog: hunting turned off and on again".into());
                    bot = Some(b);
                }
                // Chat: what was heard goes to the run's log (PMs and GM lines to the bot's log too);
                // one message the deck asked for goes out once the last has its receipt.
                if !world.chat_new.is_empty() || world.chat_pending.is_some() || !live.lock().unwrap().chat.outbox.is_empty() {
                    let heard = std::mem::take(&mut world.chat_new);
                    let b = bot.as_mut().unwrap();
                    for line in &heard {
                        match (line.channel, line.outgoing) {
                            (2, false) => b.event(format!("PM from {}: {}", line.name, line.text)),
                            (3, false) => b.event(format!("GM {}: {}", line.name, line.text)),
                            (0, _) => b.event(format!("chat: {}", line.text)),
                            (c, true) => b.event(format!("sent {}{}: {}", crate::client::chat_channel(c), if c == 2 { format!(" to {}", line.name) } else { String::new() }, line.text)),
                            _ => {}
                        }
                    }
                    let next = {
                        let mut l = live.lock().unwrap();
                        for line in heard {
                            l.chat.add(line);
                        }
                        if world.chat_pending.as_ref().is_some_and(|s| s.at.elapsed() > CHAT_ACK_WAIT) {
                            world.chat_pending = None;
                            l.chat.add(crate::world::ChatLine { at_ms: crate::world::now_ms(), channel: 0, name: String::new(), text: "The game did not answer that message.".into(), outgoing: false });
                        }
                        if world.chat_pending.is_none() { l.chat.outbox.pop_front() } else { None }
                    };
                    if let Some((channel, target, text)) = next {
                        world.chat_pending = Some(crate::world::ChatSent { channel, target: target.clone(), text: text.clone(), at: Instant::now() });
                        let (op, payload) = crate::cmd::chat(channel, &target, &text);
                        tx.send(Message::binary(frame(op, &payload))).await?;
                    }
                }
                let b = bot.as_mut().unwrap();
                world.advance(Instant::now());
                for (op, payload) in b.tick(&world, &view, here, Instant::now()) {
                    tx.send(Message::binary(frame(op, &payload))).await?;
                }
                if let Some(why) = b.leave.clone() {
                    let _ = api.call("/title/character-select", Some(json!({}))).await;
                    let _ = tx.send(Message::Close(None)).await;
                    let mut l = live.lock().unwrap();
                    l.world = Some(world.summary(&view));
                    l.phase = "left".into();
                    l.error = Some(format!("left the world: {why}"));
                    return Ok(());
                }
            }
            _ = publish.tick() => {
                big.release();
                let mut l = live.lock().unwrap();
                l.stream_pos = pos;
                l.largest_frame = parts.largest;
                if entered {
                    let rows = view.own_rows();
                    l.ref_rows = rows.iter().sum();
                    // Once a session, after the entry's frames: what it received and keeps (Parts).
                    if !parts.noted && l.in_world_at.is_some_and(|t| t.elapsed() >= PARTS_NOTE_AFTER) {
                        parts.noted = true;
                        crate::logfile::note(&character, &parts.line(&view, rows, &big));
                    }
                    // Settings saved for a character that had none: the bot starts now.
                    if no_settings && bot.is_none() && profile::load(&character).found {
                        no_settings = false;
                        let mut b = Bot::new(profile::load(&character), world.me.pos);
                        b.mall = Buyer::new(l.mall_ledger(&division, &character));
                        b.log = crate::logfile::LogFile::open(&character);
                        b.event("settings found: hunting starts".into());
                        bot = Some(b);
                    }
                    let mut s = world.summary(&view);
                    if no_settings && bot.is_none() {
                        s["bot"] = json!({ "status": crate::profile_edit::no_settings(&character) });
                    }
                    if let Some(b) = &bot {
                        s["bot"] = json!({
                            "status": b.status(&world, &view), "events": published(&b.events, PUBLISHED_EVENTS), "trace": published(&b.trace, PUBLISHED_TRACE), "sox": b.sox_items,
                            "center": { "region": b.center.region, "x": b.center.x.round(), "z": b.center.z.round() }, "radius": b.profile.radius,
                        });
                        l.stats_session = b.stats.session;
                        if drops_seen != Some(b.drops.version) {
                            drops_seen = Some(b.drops.version);
                            l.drops = b.drops.json(&view);
                        }
                    }
                    s["party"] = crate::party::summary(&world, bot.as_ref().map(|b| &b.party));
                    if let Some(b) = &bot {
                        s["mall"] = b.mall.json(&world);
                    }
                    if let Some(m) = world.mall.as_ref().filter(|m| m.error.is_none()) {
                        s["silk"] = json!(m.silk);
                        s["earnedSilk"] = json!(m.earned_silk);
                    }
                    l.world = Some(s);
                    // What the character holds: the Inventory tab now, the stock file on a change (5 s apart).
                    let fp = crate::stock::fingerprint(&world);
                    if fp != stock_fp && world.me.gid != 0 && !world.need_ready && stock_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
                        stock_fp = fp;
                        stock_at = Some(Instant::now());
                        let bag = crate::stock::bag(&world, &view);
                        l.inventory = bag.clone();
                        let storage = crate::stock::storage(&world, &view);
                        let (name, label) = (world.me.name.clone(), login.label.clone());
                        crate::paths::spawn_with_data_dir(move || {
                            let _ = crate::stock::write(&name, &label, bag, storage);
                        });
                    }
                    let skills_from = crate::profile_edit::learned_key(&world.combat.learned, &view);
                    if l.skills_from != skills_from {
                        l.skills_from = skills_from;
                        l.skills = crate::profile_edit::learned_skills(&world.combat.learned, &view);
                    }
                }
            }
        }
    }
}

/// tungstenite's read buffer to start with (its default is 128 KB): a bigger frame grows it.
const WS_READ_BUFFER: usize = 16 << 10;
/// Frames from this size on are held until the read buffer has let go of them (BigFrame).
const BIG_FRAME: usize = 64 << 10;

/// One TLS setup (the system's root certificates loaded once) for every WebSocket of the process;
/// without it each connection builds its own. None when it cannot be built: each connection
/// then tries its own, as before.
fn ws_connector() -> Option<tokio_tungstenite::Connector> {
    static TLS: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
    TLS.get_or_init(|| match native_tls::TlsConnector::new() {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("TLS setup failed ({e}); each connection makes its own");
            None
        }
    })
    .clone()
    .map(tokio_tungstenite::Connector::NativeTls)
}

/// tungstenite reads a frame into its read buffer's own memory and hands it out without a copy.
/// Dropped at once, the buffer takes that memory back and keeps it for the connection's life: a
/// 9 MB entry frame leaves a 9 MB buffer per character. Held instead, the buffer has to move to
/// fresh memory of its usual size when it next fills up; the frame is let go once it is the last
/// holder, and the big memory goes with it.
#[derive(Default)]
pub struct BigFrame {
    held: Option<Bytes>,
    /// Big frames received, and those let go after the read buffer moved off them.
    pub seen: u32,
    pub released: u32,
}

impl BigFrame {
    /// A frame just received.
    pub fn seen(&mut self, data: &Bytes) {
        if data.len() >= BIG_FRAME {
            self.seen += 1;
            if self.held.replace(data.clone()).is_some_and(|old| old.is_unique()) {
                self.released += 1;
            }
        }
    }
    /// Let the held frame go once nothing else holds its memory; true when it did.
    pub fn release(&mut self) -> bool {
        if self.held.as_ref().is_some_and(Bytes::is_unique) {
            self.held = None;
            self.released += 1;
            return true;
        }
        false
    }
    pub fn holding(&self) -> bool {
        self.held.is_some()
    }
}

/// When a session notes its memory parts: after the entry's frames have come (they come within
/// a few seconds of the entry).
const PARTS_NOTE_AFTER: Duration = Duration::from_secs(30);

/// What a session received at its entry and keeps: one line in the character's log.
#[derive(Default)]
struct Parts {
    /// The EnterWorld result frame, opcode 14 frames and their bytes, the largest frame (bytes).
    entry: usize,
    op14: usize,
    op14_bytes: usize,
    largest: usize,
    noted: bool,
}

impl Parts {
    fn line(&self, view: &RefView, rows: [usize; 5], big: &BigFrame) -> String {
        // Each row is one copy in the process; a view holds a pointer to it.
        let held = refs::constants_held();
        let (shared, all, most) = view.sharing();
        format!(
            "memory parts: entry frame {} B · opcode 14: {} frames, {} B · largest frame {} B · reference rows besides the references file: objs {} items {} skills {} magic {} icons {} · {} of {} rows shared with another character, most-shared row held {}x · process: {} pool entries, {} rows · frames over {} KB: {}, let go {}{}",
            self.entry, self.op14, self.op14_bytes, self.largest, rows[0], rows[1], rows[2], rows[3], rows[4],
            shared, all, most, held.0, held.1,
            BIG_FRAME >> 10, big.seen, big.released, if big.holding() { ", one held" } else { "" }
        )
    }
}

/// How many of the bot's events and trace lines a session publishes every 2 s: the fleet's views
/// show the last 60 events (fleet.rs snapshot), Telegram and the probe the last one; the trace is
/// only in the probe's report.
pub const PUBLISHED_EVENTS: usize = 60;
pub const PUBLISHED_TRACE: usize = 30;

/// The last `n` lines.
pub fn published(lines: &[String], n: usize) -> &[String] {
    &lines[lines.len().saturating_sub(n)..]
}

/// NIX Deck's Chat.ChannelName.
pub fn chat_channel(c: u8) -> String {
    match c {
        0 => "Game".into(),
        1 => "General".into(),
        2 => "PM".into(),
        3 => "GM".into(),
        4 => "Party".into(),
        5 => "Guild".into(),
        6 => "Global".into(),
        7 => "Notice".into(),
        9 => "Stall".into(),
        11 => "Union".into(),
        c => format!("#{c}"),
    }
}

/// One asset reader per process (the 25 MB manifest is read once), for the game origin of `api`.
pub async fn shared_assets(http: &reqwest::Client, api: &str) -> Result<Arc<crate::assets::Assets>> {
    static ASSETS: tokio::sync::OnceCell<Arc<crate::assets::Assets>> = tokio::sync::OnceCell::const_new();
    ASSETS
        .get_or_try_init(|| async {
            let u = Url::parse(api)?;
            let origin = format!("{}://{}", u.scheme(), u.host_str().unwrap_or(""));
            let cache = crate::paths::out_dir().join("asset-cache");
            let a = crate::assets::Assets::open(http.clone(), &origin, Some(cache)).await?;
            // The manifest's parse is freed: its memory goes back (sys.rs trim_memory).
            crate::sys::trim_memory();
            // The route graph checks its corridors against the same collision.
            crate::route::set_assets(a.clone());
            Ok::<_, anyhow::Error>(a)
        })
        .await
        .cloned()
}

/// EnterWorldResult: `[u8 ok][u32 err][u32 len][JSON blob]`; v2 blobs name a references file.
async fn enter_result(p: &[u8], base: &str, http: &reqwest::Client) -> Result<(Value, Arc<Refs>)> {
    // The bootstrap JSON is several MB and its parsed form several times that: parse two at a time,
    // so many characters entering together do not stack them all in memory.
    static ENTERING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = ENTERING.acquire().await?;
    let mut r = Rd::new(p);
    let ok = r.u8()?;
    let err = r.u32()?;
    let n = r.u32()? as usize;
    if ok != 1 {
        bail!("EnterWorld refused: native error {err:#x}");
    }
    let mut blob: Value = serde_json::from_slice(r.take(n)?)?;
    // Taken out, not copied: it is several MB parsed, for every character's entry.
    let bootstrap = blob.get_mut("bootstrap").map(Value::take).unwrap_or(Value::Null);
    // Contract 3 (opensro #4421) only lets an entry that states a held constants digest omit the
    // snapshots; this client states none, so its answer is the full one, laid out as in 2.
    if !matches!(bootstrap["protocolVersion"].as_u64(), Some(2 | 3)) || bootstrap["nativeResult"] != 1 {
        bail!("unexpected bootstrap: protocolVersion {} nativeResult {}", bootstrap["protocolVersion"], bootstrap["nativeResult"]);
    }
    let shared = match blob.get("references") {
        Some(refs_meta) if blob["v"] == 2 => references(refs_meta, base, http).await?,
        _ => refs::empty(),
    };
    Ok((bootstrap, shared))
}

/// The public references file: fetched once per sha256 (and kept on disk), parsed once per process.
async fn references(meta: &Value, base: &str, http: &reqwest::Client) -> Result<Arc<Refs>> {
    let sha = meta["sha256"].as_str().ok_or_else(|| anyhow!("references without sha256"))?.to_string();
    // One fetch/parse at a time, so characters entering together share one parsed copy.
    static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _gate = GATE.lock().await;
    if let Some(r) = refs::shared_cache().lock().unwrap().get(&sha) {
        return Ok(r.clone());
    }
    // The disk copy is a convenience: a folder we cannot write only costs a download.
    let file = Some(crate::paths::out_dir().join("refs").join(format!("{sha}.json")));
    let cached = file.as_ref().and_then(|f| std::fs::read(f).ok()).filter(|b| hex::encode(Sha256::digest(b)) == sha);
    let bytes = match cached {
        Some(b) => b,
        None => {
            let path = meta["path"].as_str().unwrap_or("");
            let url = format!("{base}{path}");
            // Several MB over a sometimes-flaky link: three tries.
            let mut tries = 0;
            let b = loop {
                tries += 1;
                let got = async {
                    let r = http.get(&url).header(header::ACCEPT, "application/json").send().await?.error_for_status()?;
                    Ok::<_, reqwest::Error>(r.bytes().await?.to_vec())
                }
                .await;
                match got {
                    Ok(b) => break b,
                    Err(e) if tries < 3 => {
                        eprintln!("references download failed ({e}); retrying");
                        tokio::time::sleep(Duration::from_secs(2 * tries)).await;
                    }
                    Err(e) => return Err(anyhow::Error::new(e).context("references download")),
                }
            };
            if hex::encode(Sha256::digest(&b)) != sha {
                bail!("references sha256 mismatch");
            }
            if let Some(f) = &file {
                let saved = f.parent().map(std::fs::create_dir_all).transpose().and_then(|_| std::fs::write(f, &b));
                if let Err(e) = saved {
                    eprintln!("references not saved to {}: {e}", f.display());
                }
            }
            b
        }
    };
    let v: Value = serde_json::from_slice(&bytes)?;
    if !references_supported(&v["referencesVersion"]) {
        bail!("references version {}", v["referencesVersion"]);
    }
    let mut refs = Refs::default();
    refs.add(&v);
    drop(v);
    drop(bytes);
    // The JSON tree (~300 MB for a 27 MB file) is freed: its memory goes back (sys.rs trim_memory).
    crate::sys::trim_memory();
    let refs = Arc::new(refs);
    {
        // Only the newest references stay cached: sessions on an older one keep their own copy.
        let mut cache = refs::shared_cache().lock().unwrap();
        cache.clear();
        cache.insert(sha, refs.clone());
    }
    Ok(refs)
}

pub fn bye_name(r: u8) -> &'static str {
    match r {
        0 => "normal",
        1 => "protocol error",
        2 => "hello timeout",
        3 => "idle timeout",
        4 => "slow consumer",
        5 => "shutdown",
        6 => "replaced (character taken by another session)",
        7 => "server busy",
        8 => "unauthorized",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::final_loss;

    #[test]
    fn what_is_not_brought_back() {
        assert_eq!(final_loss(Some(6), "world: BYE 6 (replaced)"), Some("taken by another session"));
        assert_eq!(final_loss(None, "login: login refused: 3 wrong password"), Some("the login is refused"));
        // A server drop, a shutdown, an idle timeout and a lost token all come back.
        assert_eq!(final_loss(None, "world: IO error: An existing connection was forcibly closed by the remote host. (os error 10054)"), None);
        assert_eq!(final_loss(Some(5), "world: BYE 5 (shutdown)"), None);
        assert_eq!(final_loss(Some(3), "world: BYE 3 (idle timeout)"), None);
        assert_eq!(final_loss(Some(8), "world: BYE 8 (unauthorized)"), None);
        // The game server down or full while it restarts: retried, not given up.
        assert_eq!(final_loss(None, r#"login: login refused: "SHARD_OFFLINE" "The selected server is not operating.""#), None);
        assert_eq!(final_loss(None, r#"login: login refused: "SHARD_FULL" "The server is full.""#), None);
    }
}
