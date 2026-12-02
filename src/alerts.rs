//! Discord alerts and the watchdog, as NIX Deck has them (Alerts.cs, AlertWatch.cs, Watchdog.cs):
//! the same settings.json (the webhook DPAPI-encrypted with NIX Deck's entropy), the same kinds,
//! texts and 5-minute cooldown per account, kind and tag. A browser page's own alerts (world load
//! reloaded) have no counterpart here.

use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::Result;
use serde_json::{json, Value};

/// AlertKind as NIX Deck numbers it in settings.json.
pub const DIED: u8 = 0;
pub const DISCONNECTED: u8 = 1;
pub const INVENTORY_FULL: u8 = 2;
pub const WORLD_RELOAD: u8 = 3;
pub const LOGIN_PROBLEM: u8 = 4;
pub const HUNTING_STOPPED: u8 = 5;
pub const SOX: u8 = 6;
pub const WHISPER: u8 = 7;
pub const GM_CHAT: u8 = 8;
pub const STALLED: u8 = 9;
/// This client's own: many characters out of the world at once (a server update), one message
/// for the fleet. A new number, so an off-list written before it existed leaves it on.
pub const FLEET_DOWN: u8 = 10;
/// This client's own: a character parked (hunting stopped, still in the world) for 30+ minutes,
/// one message per park.
pub const PARKED_LONG: u8 = 11;
const NAMES: [&str; 12] = ["Died", "Disconnected", "InventoryFull", "WorldReload", "LoginProblem", "HuntingStopped", "Sox", "Whisper", "GmChat", "Stalled", "FleetDown", "ParkedLong"];

/// The alerts dialog's rows (AlertsDialog.Kinds), those this client raises.
pub const KINDS: [(u8, &str); 11] = [
    (FLEET_DOWN, "Many characters out of the game for 3+ minutes (one message for the fleet)"),
    (GM_CHAT, "A GM says something near a character"),
    (WHISPER, "A character gets a PM (one alert per sender every 5 min)"),
    (DIED, "A character died"),
    (DISCONNECTED, "Out of the game for 3+ minutes (and back again)"),
    (INVENTORY_FULL, "Inventory full, hunting stopped"),
    (HUNTING_STOPPED, "Hunting stopped without the deck asking (the reason with it)"),
    (SOX, "SoX item found (Moon and Sun only)"),
    (LOGIN_PROBLEM, "Automatic login gave up (refused, wrong character…)"),
    (STALLED, "Hunting but earning nothing (watchdog)"),
    (PARKED_LONG, "Parked for 30+ minutes (one message per park)"),
];

/// How long a park lasts before PARKED_LONG tells of it.
pub const PARKED_LONG_AFTER: Duration = Duration::from_secs(30 * 60);

const COOLDOWN: Duration = Duration::from_secs(5 * 60);
const DISCONNECT_AFTER: Duration = Duration::from_secs(3 * 60);
/// Watchdog.MaxAutoActions: after this many actions with no progress between, it only alerts.
pub const MAX_AUTO_ACTIONS: u32 = 3;

/// DeckSettings: what this client reads and writes of settings.json.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub webhook: Option<String>,
    pub off: BTreeSet<u8>,
    pub watchdog_on: bool,
    pub watchdog_minutes: u32,
    /// WatchdogAction: 0 alert only, 1 hunting off and on again, 2 restart the account.
    pub watchdog_action: u8,
    /// Not in settings.json: a paired Telegram owner also takes the alerts (nix-fleet sets it each
    /// poll), so they are raised without a Discord webhook too.
    pub telegram: bool,
}

impl Settings {
    /// Whether an alert has anywhere to go (the Discord webhook or the Telegram owner).
    pub fn has_destination(&self) -> bool {
        self.webhook.is_some() || self.telegram
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings { webhook: None, off: BTreeSet::new(), watchdog_on: true, watchdog_minutes: 10, watchdog_action: 0, telegram: false }
    }
}

pub fn settings_path() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("NIXDECK_DATA_DIR") {
        return Some(PathBuf::from(d).join("settings.json"));
    }
    std::env::var("LOCALAPPDATA").ok().map(|d| PathBuf::from(d).join("NixDeck").join("settings.json"))
}

fn raw() -> Value {
    settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// An enum value as System.Text.Json writes it (a number), or by name.
fn kind_of(v: &Value) -> Option<u8> {
    v.as_u64().map(|n| n as u8).or_else(|| v.as_str().and_then(|s| NAMES.iter().position(|n| n.eq_ignore_ascii_case(s)).map(|i| i as u8)))
}

pub fn load() -> Settings {
    let doc = raw();
    let d = Settings::default();
    Settings {
        webhook: doc["WebhookProtected"].as_str().and_then(|s| crate::sys::unprotect(s).ok()).filter(|s| !s.is_empty()),
        off: doc["AlertsOff"].as_array().map(|a| a.iter().filter_map(kind_of).collect()).unwrap_or_default(),
        watchdog_on: doc["WatchdogOn"].as_bool().unwrap_or(d.watchdog_on),
        watchdog_minutes: doc["WatchdogMinutes"].as_u64().map(|m| m as u32).unwrap_or(d.watchdog_minutes),
        watchdog_action: match &doc["WatchdogAction"] {
            Value::String(s) => ["AlertOnly", "RestartHunting", "RestartAccount"].iter().position(|n| n == s).unwrap_or(0) as u8,
            v => v.as_u64().unwrap_or(0).min(2) as u8,
        },
        telegram: false,
    }
}

/// DeckSettings.Save, keeping every field this client does not know; atomic.
pub fn save(s: &Settings) -> Result<()> {
    let Some(path) = settings_path() else { return Ok(()) };
    let mut doc = raw();
    let old = doc["WebhookProtected"].as_str().map(String::from);
    let unchanged = old.as_deref().and_then(|o| crate::sys::unprotect(o).ok()) == s.webhook.as_deref().map(str::trim).map(String::from);
    if !unchanged {
        doc["WebhookProtected"] = match s.webhook.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            Some(w) => json!(crate::sys::protect(w)?),
            None => Value::Null,
        };
        if let Some(o) = &old {
            crate::sys::forget(o);
        }
    }
    doc["AlertsOff"] = json!(s.off);
    doc["WatchdogOn"] = json!(s.watchdog_on);
    doc["WatchdogMinutes"] = json!(s.watchdog_minutes.clamp(3, 180));
    doc["WatchdogAction"] = json!(s.watchdog_action.min(2));
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Readable by the owner only (Unix): it may hold the webhook (sys.rs).
    crate::sys::write_private(&path, serde_json::to_string_pretty(&doc)?.as_bytes())?;
    Ok(())
}

/// Alerts.PostAsync's check: an https Discord webhook URL.
pub fn is_webhook(url: &str) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|u| {
        let host = u.host_str().unwrap_or("");
        u.scheme() == "https" && (host.ends_with("discord.com") || host.ends_with("discordapp.com")) && u.path().starts_with("/api/webhooks/")
    })
}

/// Alerts.PostAsync: one message to a Discord webhook; None on success, else the problem.
pub async fn post(http: &reqwest::Client, webhook: &str, text: &str) -> Option<String> {
    if !is_webhook(webhook) {
        return Some("That is not a Discord webhook URL.".into());
    }
    match http.post(webhook).json(&json!({ "username": "NIX Deck", "content": text })).timeout(Duration::from_secs(10)).send().await {
        Ok(r) if r.status().is_success() => None,
        Ok(r) => Some(format!("Discord answered {}.", r.status().as_u16())),
        Err(e) => Some(format!("Discord could not be reached: {e}")),
    }
}

/// One running account as the watch sees it each poll.
#[derive(Clone, Debug, Default)]
pub struct Obs {
    pub name: String,
    pub phase: String,
    pub error: Option<String>,
    pub dead: bool,
    /// The bot's status line ("hunting · …", "parked (why) · …"), once in the world.
    pub bot: Option<String>,
    pub level: Option<i64>,
    pub region: Option<i64>,
    pub deaths: u32,
    pub sox: i64,
    /// The bot's last SoX pickups, oldest first (bot snapshot `sox`); empty for a bot that has
    /// picked none since it started.
    pub sox_items: Vec<SoxItem>,
    /// The session counters the watchdog compares: kills, XP, gold, items.
    pub progress: (i64, i64, i64, i64),
    /// PMs and GM lines heard since the last poll: line number, channel, sender, text.
    pub chat: Vec<(u64, u8, String, String)>,
}

impl Obs {
    fn hunting(&self) -> bool {
        self.phase == "world" && !self.dead && self.bot.as_deref().is_some_and(|b| b.starts_with("hunting"))
    }
    fn parked(&self) -> Option<&str> {
        let b = self.bot.as_deref()?.strip_prefix("parked (")?;
        // "parked (why) · target …": the reason may hold brackets of its own.
        Some(b.rsplit_once(") · target").map(|(why, _)| why).unwrap_or(b.trim_end_matches(')')))
    }
    fn place(&self) -> String {
        let lv = self.level.map(|l| format!("Lv {l}")).unwrap_or_default();
        let r = self.region.map(|r| format!(" · R{r}")).unwrap_or_default();
        if lv.is_empty() && r.is_empty() {
            String::new()
        } else {
            format!(" ({lv}{r})")
        }
    }
}

/// One sealed item the bot picked up, as the SoX alert names it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SoxItem {
    #[serde(rename = "refId")]
    pub ref_id: u32,
    pub name: String,
    /// +N, when the bag slot it landed in was seen.
    pub plus: Option<u8>,
    /// 1 Star, 2 Moon, 3 Sun (loot::seal_tier).
    pub tier: u8,
    /// Required level, when the item has one.
    pub level: Option<i64>,
    /// Icon path as Fleet::item_icon takes it (`item/china/weapon/sword_09`).
    pub icon: Option<String>,
}

/// A refs icon path (`item\china\weapon\sword_09.ddj`) as Fleet::item_icon and the web
/// page's /icon/ take it: forward slashes, no `.ddj`, lower case.
pub fn icon_path(ddj: &str) -> String {
    let p = ddj.replace('\\', "/").to_lowercase();
    p.strip_suffix(".ddj").map(str::to_string).unwrap_or(p)
}

/// The SoX alert for one item: "🌙 **name** picked up **Moon** · *item +5* (Lv 90) · R23149".
pub fn sox_text(name: &str, item: &SoxItem, region: Option<i64>) -> String {
    let (emoji, tier) = match item.tier {
        2 => ("🌙", "Moon"),
        3 => ("☀️", "Sun"),
        _ => ("⭐", "Star"),
    };
    let plus = item.plus.filter(|p| *p > 0).map(|p| format!(" +{p}")).unwrap_or_default();
    let lv = item.level.filter(|l| *l > 0).map(|l| format!(" (Lv {l})")).unwrap_or_default();
    let r = region.map(|r| format!(" · R{r}")).unwrap_or_default();
    format!("{emoji} **{name}** picked up **{tier}** · *{}{plus}*{lv}{r}", item.name)
}

/// SoX alerts told one by one between two polls, at most; the rest are "+N more" on the last.
const SOX_PER_POLL: usize = 5;

/// What the deck does about a stalled account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    RestartHunting,
    RestartAccount,
}

#[derive(Default, Debug)]
pub struct Out {
    /// Messages to post to Discord (already past the settings, the mute and the cooldown).
    pub post: Vec<String>,
    /// Beside each post: an item icon to show with it (Telegram sends the alert as a photo).
    pub icons: Vec<Option<String>>,
    /// Lines for the character's log.
    pub notes: Vec<String>,
    pub act: Option<Act>,
}

#[derive(Default)]
struct Watch {
    deaths: Option<u32>,
    sox: Option<i64>,
    parked: Option<String>,
    /// When the current park began, and whether PARKED_LONG told of it.
    parked_since: Option<Instant>,
    parked_long_sent: bool,
    left: bool,
    failed: bool,
    in_world_seen: bool,
    out_since: Option<Instant>,
    down_sent: bool,
    // Watchdog.Mark
    key: Option<(i64, i64, i64, i64)>,
    since: Option<Instant>,
    flagged: bool,
    actions: u32,
}

/// AlertWatch and Watchdog for every account, and Alerts' cooldown.
#[derive(Default)]
pub struct Monitor {
    watches: HashMap<String, Watch>,
    last_sent: HashMap<(String, u8, String), Instant>,
}

impl Monitor {
    /// Alerts.Send: past the settings, the account's mute and the cooldown, the text is posted.
    fn send(&mut self, out: &mut Out, s: &Settings, id: &str, mute: bool, kind: u8, tag: &str, text: String, now: Instant) {
        self.send_icon(out, s, id, mute, kind, tag, text, None, now);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_icon(&mut self, out: &mut Out, s: &Settings, id: &str, mute: bool, kind: u8, tag: &str, text: String, icon: Option<String>, now: Instant) {
        if !s.has_destination() || mute || s.off.contains(&kind) {
            return;
        }
        let key = (id.to_string(), kind, tag.to_string());
        if self.last_sent.get(&key).is_some_and(|t| now.duration_since(*t) < COOLDOWN) {
            return;
        }
        self.last_sent.insert(key, now);
        out.post.push(text);
        out.icons.push(icon);
    }

    /// One poll of one account: alerts on changes since the last poll, and the watchdog.
    pub fn check(&mut self, id: &str, label: &str, mute: bool, o: &Obs, s: &Settings, now: Instant) -> Out {
        let mut out = Out::default();
        let mut w = self.watches.remove(id).unwrap_or_default();
        let name = if o.name.is_empty() { label.to_string() } else { o.name.clone() };
        let place = o.place();

        // Out of the world for a while after having been in it (a reconnect), and back again.
        let ended = ["stopped", "ended", "left", "failed"].contains(&o.phase.as_str());
        if o.phase == "world" {
            if w.down_sent {
                self.send(&mut out, s, id, mute, DISCONNECTED, "back", format!("✅ **{name}** is back in the game"), now);
            }
            w.in_world_seen = true;
            w.down_sent = false;
            w.out_since = None;
            w.left = false;
            w.failed = false;
        } else if o.phase == "stopped" {
            // The deck stopped it: nothing to tell.
            w.in_world_seen = false;
            w.out_since = None;
            w.down_sent = false;
        } else if w.in_world_seen && !ended && !o.phase.is_empty() {
            let since = *w.out_since.get_or_insert(now);
            if !w.down_sent && now.duration_since(since) >= DISCONNECT_AFTER {
                w.down_sent = true;
                let text = format!("⚠️ **{name}** has been out of the game for {} min ({})", DISCONNECT_AFTER.as_secs() / 60, o.phase);
                self.send(&mut out, s, id, mute, DISCONNECTED, "down", text, now);
            }
        }
        // ManagerForm.PollChat: a PM (one alert per sender) and a GM's words (each line).
        for (seq, channel, from, text) in &o.chat {
            if *channel == 3 {
                let who = if from.is_empty() { "GM".to_string() } else { format!("GM {from}") };
                self.send(&mut out, s, id, mute, GM_CHAT, &format!("gm{seq}"), format!("🚨 **{who}** near **{name}**: {text}"), now);
            } else {
                self.send(&mut out, s, id, mute, WHISPER, &format!("pm{from}"), format!("💬 **PM to {name}** from **{from}**: {text}"), now);
            }
        }
        // The bot left the world on its own (no way to town, no potions, ...), or the login gave up.
        if o.phase == "left" && !w.left {
            w.left = true;
            let why = o.error.clone().unwrap_or_default();
            self.send(&mut out, s, id, mute, HUNTING_STOPPED, "", format!("⏸️ **{name}** stopped hunting{place}: {why}"), now);
        }
        if o.phase == "failed" && !w.failed {
            w.failed = true;
            let why = o.error.clone().unwrap_or_default();
            self.send(&mut out, s, id, mute, LOGIN_PROBLEM, "", format!("🔑 **{label}**: {why}"), now);
        }

        if o.phase == "world" && o.bot.is_some() {
            if w.deaths.is_some_and(|d| o.deaths > d) {
                self.send(&mut out, s, id, mute, DIED, "", format!("🔴 **{name} died**{place}"), now);
            }
            w.deaths = Some(o.deaths);
            if let Some(x) = w.sox.filter(|x| o.sox > *x) {
                // The newest pickups the bot named, one alert each; a bot restarted since has
                // none to name, and the old text says only that one was found. Only Moon and Sun
                // are told (Stars are sold anyway).
                let new = (o.sox - x) as usize;
                let fresh = &o.sox_items[o.sox_items.len().saturating_sub(new)..];
                if fresh.is_empty() {
                    self.send(&mut out, s, id, mute, SOX, &format!("sox{}", o.sox), format!("✨ **{name} found a SoX item**{place}"), now);
                }
                let worth: Vec<&SoxItem> = fresh.iter().filter(|i| i.tier >= 2).collect();
                let shown = &worth[worth.len().saturating_sub(SOX_PER_POLL)..];
                // Not told: Moon/Sun past the per-poll limit, and pickups the bot no longer keeps.
                let more = worth.len() - shown.len() + new.saturating_sub(fresh.len());
                for (i, item) in shown.iter().enumerate() {
                    let mut text = sox_text(&name, item, o.region);
                    if i + 1 == shown.len() && more > 0 {
                        text.push_str(&format!(" · +{more} more"));
                    }
                    self.send_icon(&mut out, s, id, mute, SOX, &format!("sox{}-{i}", o.sox), text, item.icon.clone(), now);
                }
            }
            w.sox = Some(o.sox);
            let parked = o.parked().map(str::to_string);
            if let Some(why) = parked.as_ref().filter(|_| w.parked.is_none()) {
                if why.starts_with("inventory full") {
                    self.send(&mut out, s, id, mute, INVENTORY_FULL, "", format!("🎒 **{name}: inventory full**, hunting stopped{place}"), now);
                } else {
                    self.send(&mut out, s, id, mute, HUNTING_STOPPED, "", format!("⏸️ **{name}** stopped hunting{place}: {why}"), now);
                }
            }
            if parked.is_none() {
                w.parked_since = None;
                w.parked_long_sent = false;
            } else {
                let since = *w.parked_since.get_or_insert(now);
                if !w.parked_long_sent && now.duration_since(since) >= PARKED_LONG_AFTER {
                    w.parked_long_sent = true;
                    let why = parked.as_deref().unwrap_or("");
                    let text = format!("⏸️ **{name}** has been parked for {}+ min{place}: {why}", PARKED_LONG_AFTER.as_secs() / 60);
                    self.send(&mut out, s, id, mute, PARKED_LONG, "parked", text, now);
                }
            }
            w.parked = parked;
        }

        // Watchdog.Check: hunting, alive, in the world and no counter moving for the limit.
        if s.watchdog_on {
            let limit = Duration::from_secs(60 * s.watchdog_minutes.clamp(3, 180) as u64);
            // Progress is a counter going up; counters starting again (a restart) are not, so the
            // limit of automatic actions holds across the restarts it makes.
            let p = o.progress;
            let gained = w.key.is_some_and(|k| p.0 > k.0 || p.1 > k.1 || p.2 > k.2 || p.3 > k.3);
            if !o.hunting() {
                w.key = None;
                w.since = Some(now);
                w.flagged = false;
            } else if gained {
                w.key = Some(p);
                w.since = Some(now);
                w.flagged = false;
                w.actions = 0;
            } else if w.key != Some(p) {
                w.key = Some(p);
                w.since = Some(now);
                w.flagged = false;
            } else if !w.flagged && w.since.is_some_and(|t| now.duration_since(t) >= limit) {
                w.flagged = true;
                let minutes = w.since.map(|t| now.duration_since(t).as_secs() / 60).unwrap_or(0);
                let give_up = w.actions >= MAX_AUTO_ACTIONS;
                let act = match (give_up, s.watchdog_action) {
                    (false, 1) => Some(Act::RestartHunting),
                    (false, 2) => Some(Act::RestartAccount),
                    _ => None,
                };
                out.notes.push(format!(
                    "watchdog: hunting for {minutes} min with no kills, XP, gold or loot{}",
                    if give_up {
                        format!(" (already tried {MAX_AUTO_ACTIONS} times, only telling you)")
                    } else {
                        match act {
                            Some(Act::RestartHunting) => "; turning hunting off and on again".into(),
                            Some(Act::RestartAccount) => "; restarting the account".into(),
                            None => String::new(),
                        }
                    }
                ));
                self.send(&mut out, s, id, mute, STALLED, "stalled", format!("🟠 **{name}** is hunting but earned nothing for {minutes} min"), now);
                if act.is_some() {
                    // Watchdog.Acted: watch again from now.
                    w.actions += 1;
                    w.since = Some(now);
                    w.flagged = false;
                }
                out.act = act;
            }
        }
        self.watches.insert(id.to_string(), w);
        out
    }

}

/// Characters out at once that make a fleet-down: this many fewer in the game, or under half.
pub const FLEET_DROP: usize = 10;
const FLEET_DOWN_AFTER: Duration = Duration::from_secs(3 * 60);

/// The fleet as a whole: one message when many characters leave the game together and stay out
/// for 3 minutes, one when they are back. The per-account kinds send one message each, so the
/// owner of a big fleet turns them off and then hears nothing of a server going down.
#[derive(Default, Debug)]
pub struct FleetWatch {
    /// Characters in (in the world, or stopped by the deck) when the fleet was last fine.
    base: usize,
    /// Since when the drop has lasted, and the count it is measured against.
    since: Option<(Instant, usize)>,
    down_sent: bool,
}

impl FleetWatch {
    /// One poll: `in_world` characters in the world, `stopped` stopped by the deck (they count as
    /// in, so stopping characters on purpose is no outage), and the errors of those out.
    pub fn check(&mut self, in_world: usize, stopped: usize, errors: &[String], s: &Settings, now: Instant) -> Option<String> {
        let n = in_world + stopped;
        let base = self.since.map(|(_, b)| b).unwrap_or(self.base);
        let lost = base.saturating_sub(n);
        // Two at least for "under half", so one character of a pair reconnecting is not the fleet.
        let dropped = lost >= FLEET_DROP || (lost >= 2 && n * 2 < base);
        let mut text = None;
        if dropped {
            let (since, _) = *self.since.get_or_insert((now, base));
            if !self.down_sent && now.duration_since(since) >= FLEET_DOWN_AFTER {
                self.down_sent = true;
                let why = most_common(errors).map(|e| format!(" · most say: {e}")).unwrap_or_default();
                text = Some(format!("🛑 **Fleet down**: {in_world} of {base} in the game for {}+ min{why}", FLEET_DOWN_AFTER.as_secs() / 60));
            }
        } else {
            if self.down_sent {
                text = Some(format!("✅ **Fleet back**: {in_world} in the game"));
            }
            self.since = None;
            self.down_sent = false;
            self.base = n;
        }
        // The watch goes on with the kind off, so turning it on later starts from the truth.
        text.filter(|_| s.has_destination() && !s.off.contains(&FLEET_DOWN))
    }
}

/// The error most characters out share (a server answer such as "426 client outdated"), cut short.
fn most_common(errors: &[String]) -> Option<String> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for e in errors.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        *count.entry(e).or_default() += 1;
    }
    let (e, _) = count.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))?;
    let short: String = e.chars().take(120).collect();
    Some(if short.len() < e.len() { format!("{short}…") } else { short })
}
