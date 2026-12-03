//! nix-fleet's Telegram bot, the parts without IO: command parsing, the owner lock (pairing),
//! confirmations, name matching and message texts. nix-fleet's own `telegram.rs` polls the Bot API
//! and runs what [`Core::handle`] decides; this file's [`Api`] is the few calls it makes.
//!
//! Only one chat ever controls the fleet: the first private chat that sends `/pair <code>` with
//! the code printed at start. Everything else is ignored without an answer.

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

/// sendMessage's text limit (characters after the HTML is parsed; counted here before, to be safe).
pub const MESSAGE_LIMIT: usize = 4096;
/// sendPhoto's caption limit, counted the same way.
pub const CAPTION_LIMIT: usize = 1024;
/// How long a Confirm button works.
pub const CONFIRM_FOR: Duration = Duration::from_secs(60);
/// Wrong pairing codes (from any chat) before the code is thrown away until the next start.
pub const MAX_WRONG_CODES: u32 = 20;
/// Messages older than this (sent while nix-fleet was down) are not acted on.
pub const STALE_AFTER_S: i64 = 120;
/// One log line per ignored chat in this time.
const QUIET_FOR: Duration = Duration::from_secs(10 * 60);

pub const HELP: &str = "<b>NIX fleet</b>\n\
/status · who is in, by phase, parked and failed\n\
/gold · storage, on characters, earned\n\
/deposit [name|all] · deposit gold now (all by default)\n\
/restart &lt;name|parked|failed|all&gt;\n\
/stop &lt;name|all&gt; · asks to confirm\n\
/start &lt;name|all&gt;\n\
/unpair · forget this chat";

/// Who a command is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    All,
    Parked,
    Failed,
    Name(String),
}

impl Target {
    fn of(arg: &str) -> Target {
        match arg.to_lowercase().as_str() {
            "all" | "*" => Target::All,
            "parked" => Target::Parked,
            "failed" => Target::Failed,
            _ => Target::Name(arg.to_string()),
        }
    }
    fn text(&self) -> &str {
        match self {
            Target::All => "all",
            Target::Parked => "parked",
            Target::Failed => "failed",
            Target::Name(n) => n,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Status,
    Gold,
    Deposit(Target),
    Restart(Target),
    Stop(Target),
    Start(Target),
    Pair(String),
    Unpair,
    /// A command missing its argument: how to write it.
    Usage(&'static str),
    Unknown(String),
}

impl Command {
    /// `/stop` and anything for every character wait for the Confirm button.
    pub fn needs_confirm(&self) -> bool {
        match self {
            Command::Stop(_) | Command::Restart(Target::All) | Command::Start(Target::All) => true,
            // A deposit only sends characters to town early: all is its default.
            _ => false,
        }
    }

    /// The command as the owner would write it (for the log and the confirm question).
    pub fn text(&self) -> String {
        match self {
            Command::Help => "/help".into(),
            Command::Status => "/status".into(),
            Command::Gold => "/gold".into(),
            Command::Deposit(t) => format!("/deposit {}", t.text()),
            Command::Restart(t) => format!("/restart {}", t.text()),
            Command::Stop(t) => format!("/stop {}", t.text()),
            Command::Start(t) => format!("/start {}", t.text()),
            Command::Pair(_) => "/pair".into(),
            Command::Unpair => "/unpair".into(),
            Command::Usage(u) => u.to_string(),
            Command::Unknown(c) => format!("/{c}"),
        }
    }

    /// The fleet action it maps to (the web API's action names), if any.
    pub fn action(&self) -> Option<(&'static str, &Target)> {
        match self {
            Command::Deposit(t) => Some(("deposit", t)),
            Command::Restart(t) => Some(("restart", t)),
            Command::Stop(t) => Some(("stop", t)),
            Command::Start(t) => Some(("start", t)),
            _ => None,
        }
    }
}

/// A message's command; None when it is not one (no leading `/`).
pub fn parse(text: &str) -> Option<Command> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let (word, arg) = match rest.split_once(char::is_whitespace) {
        Some((w, a)) => (w, a.trim()),
        None => (rest, ""),
    };
    // "/status@MyFleetBot": the bot's name after the command.
    let word = word.split('@').next().unwrap_or("").to_lowercase();
    let need = |usage: &'static str, f: fn(Target) -> Command| if arg.is_empty() { Command::Usage(usage) } else { f(Target::of(arg)) };
    Some(match word.as_str() {
        "help" => Command::Help,
        // Telegram sends a bare /start when a chat opens the bot.
        "start" if arg.is_empty() => Command::Help,
        "start" => Command::Start(Target::of(arg)),
        "status" => Command::Status,
        "gold" => Command::Gold,
        "deposit" => Command::Deposit(if arg.is_empty() { Target::All } else { Target::of(arg) }),
        "restart" => need("/restart <name|parked|failed|all>", Command::Restart),
        "stop" => need("/stop <name|all>", Command::Stop),
        "pair" => Command::Pair(arg.to_string()),
        "unpair" => Command::Unpair,
        _ => Command::Unknown(word),
    })
}

/// A six-digit pairing code from random bytes.
pub fn pairing_code(random: &[u8]) -> String {
    let n = random.iter().take(8).fold(0u64, |acc, b| (acc << 8) | *b as u64);
    format!("{:06}", n % 1_000_000)
}

/// What a message is to the owner lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// From the owner's chat.
    Owner,
    /// The right code: this chat is the owner now.
    Paired,
    Ignored,
}

/// The owner lock: the owner's chat id, or the code that makes one.
#[derive(Clone, Debug, Default)]
pub struct Pairing {
    pub owner: Option<i64>,
    code: Option<String>,
    wrong: u32,
}

impl Pairing {
    pub fn new(owner: Option<i64>, code: Option<String>) -> Pairing {
        Pairing { owner, code: if owner.is_some() { None } else { code }, wrong: 0 }
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// A message from `chat`. Only private chats count; without an owner only `/pair <code>`.
    pub fn check(&mut self, chat: i64, private: bool, text: &str) -> Verdict {
        if !private {
            return Verdict::Ignored;
        }
        match self.owner {
            Some(o) if o == chat => return Verdict::Owner,
            Some(_) => return Verdict::Ignored,
            None => {}
        }
        let (Some(Command::Pair(given)), Some(code)) = (parse(text), self.code.as_deref()) else { return Verdict::Ignored };
        if given.trim() == code {
            self.owner = Some(chat);
            self.code = None;
            return Verdict::Paired;
        }
        self.wrong += 1;
        if self.wrong >= MAX_WRONG_CODES {
            self.code = None;
        }
        Verdict::Ignored
    }

    /// `/unpair`: no owner, and no code until the next start.
    pub fn unpair(&mut self) {
        self.owner = None;
        self.code = None;
    }

    /// The `nix-fleet status` header's words.
    pub fn status_line(&self) -> String {
        match (self.owner, &self.code) {
            (Some(_), _) => "telegram: paired".into(),
            (None, Some(c)) => format!("telegram: not paired · send /pair {c} to the bot"),
            (None, None) => "telegram: not paired · restart nix-fleet for a pairing code".into(),
        }
    }
}

/// Commands waiting for their Confirm button, by nonce.
#[derive(Default, Debug)]
pub struct Confirms {
    pending: HashMap<String, (Command, Instant)>,
}

impl Confirms {
    pub fn add(&mut self, nonce: String, cmd: Command, now: Instant) {
        self.pending.retain(|_, (_, at)| now.duration_since(*at) < CONFIRM_FOR);
        self.pending.insert(nonce, (cmd, now));
    }

    /// The command of a pressed button, once, within [`CONFIRM_FOR`].
    pub fn take(&mut self, nonce: &str, now: Instant) -> Option<Command> {
        let (cmd, at) = self.pending.remove(nonce)?;
        (now.duration_since(at) < CONFIRM_FOR).then_some(cmd)
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

pub fn callback_data(nonce: &str) -> String {
    format!("ok:{nonce}")
}

pub fn parse_callback(data: &str) -> Option<&str> {
    data.strip_prefix("ok:").filter(|n| !n.is_empty())
}

/// Chats ignored lately, so each is logged once in a while.
#[derive(Default, Debug)]
pub struct Quiet {
    last: HashMap<i64, Instant>,
}

impl Quiet {
    pub fn should_log(&mut self, chat: i64, now: Instant) -> bool {
        if self.last.len() > 1000 {
            self.last.clear();
        }
        match self.last.get(&chat) {
            Some(t) if now.duration_since(*t) < QUIET_FOR => false,
            _ => {
                self.last.insert(chat, now);
                true
            }
        }
    }
}

/// What nix-fleet does about an update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// sendMessage (HTML); with a nonce, under a Confirm button.
    Reply { chat: i64, text: String, confirm: Option<String> },
    /// answerCallbackQuery.
    Answer { callback: String, text: String },
    /// Run a command for the owner (and answer in `chat`).
    Run { chat: i64, cmd: Command },
    /// Save this chat as the owner.
    Paired(i64),
    /// Forget the owner.
    Unpaired,
    /// A line for the fleet log.
    Log(String),
}

/// The bot's decisions: the owner lock, confirmations and replies that need no fleet.
#[derive(Default, Debug)]
pub struct Core {
    pub pairing: Pairing,
    pub confirms: Confirms,
    quiet: Quiet,
}

impl Core {
    pub fn new(owner: Option<i64>, code: Option<String>) -> Core {
        Core { pairing: Pairing::new(owner, code), ..Default::default() }
    }

    /// One update from getUpdates. `now_unix` dates messages; `nonce` makes a Confirm nonce.
    pub fn handle(&mut self, update: &Value, now: Instant, now_unix: i64, nonce: &mut dyn FnMut() -> String) -> Vec<Effect> {
        if let Some(m) = update.get("message").filter(|m| m.is_object()) {
            return self.message(m, now, now_unix, nonce);
        }
        if let Some(q) = update.get("callback_query").filter(|q| q.is_object()) {
            return self.callback(q, now);
        }
        vec![]
    }

    fn message(&mut self, m: &Value, now: Instant, now_unix: i64, nonce: &mut dyn FnMut() -> String) -> Vec<Effect> {
        let Some(chat) = m["chat"]["id"].as_i64() else { return vec![] };
        let private = m["chat"]["type"] == "private";
        let text = m["text"].as_str().unwrap_or("");
        if m["date"].as_i64().is_some_and(|d| now_unix - d > STALE_AFTER_S) {
            return vec![];
        }
        match self.pairing.check(chat, private, text) {
            Verdict::Ignored => {
                if private && self.quiet.should_log(chat, now) {
                    return vec![Effect::Log(format!("telegram: ignored a message from chat {chat} (not the owner)"))];
                }
                vec![]
            }
            Verdict::Paired => vec![
                Effect::Paired(chat),
                Effect::Log(format!("telegram: paired with chat {chat}")),
                Effect::Reply { chat, text: format!("Paired: this chat controls the fleet and gets its alerts now.\n\n{HELP}"), confirm: None },
            ],
            Verdict::Owner => {
                let reply = |text: String| vec![Effect::Reply { chat, text, confirm: None }];
                let Some(cmd) = parse(text) else { return reply("Send a command: /help".into()) };
                match cmd {
                    Command::Help => reply(HELP.into()),
                    Command::Pair(_) => reply("Already paired.".into()),
                    Command::Usage(u) => reply(format!("Usage: {}", escape(u))),
                    Command::Unknown(c) => reply(format!("Unknown command /{}. /help", escape(&c))),
                    Command::Unpair => {
                        self.pairing.unpair();
                        self.confirms.clear();
                        vec![
                            Effect::Unpaired,
                            Effect::Log(format!("telegram: /unpair by owner (chat {chat})")),
                            Effect::Reply { chat, text: "Unpaired. A new pairing code is printed at the next start of nix-fleet.".into(), confirm: None },
                        ]
                    }
                    cmd if cmd.needs_confirm() => {
                        let n = nonce();
                        let text = format!("{}?", escape(&cmd.text()));
                        self.confirms.add(n.clone(), cmd, now);
                        vec![Effect::Reply { chat, text, confirm: Some(n) }]
                    }
                    cmd => vec![Effect::Run { chat, cmd }],
                }
            }
        }
    }

    fn callback(&mut self, q: &Value, now: Instant) -> Vec<Effect> {
        let (Some(id), Some(from)) = (q["id"].as_str(), q["from"]["id"].as_i64()) else { return vec![] };
        // Only the owner's own button, in the owner's private chat.
        let chat = q["message"]["chat"]["id"].as_i64();
        if self.pairing.owner != Some(from) || chat.is_some_and(|c| c != from) {
            return vec![];
        }
        let answer = |text: &str| Effect::Answer { callback: id.to_string(), text: text.to_string() };
        match q["data"].as_str().and_then(parse_callback).and_then(|n| self.confirms.take(n, now)) {
            Some(cmd) => vec![answer("OK"), Effect::Run { chat: from, cmd }],
            None => vec![answer("Expired: send the command again")],
        }
    }
}

/// HTML-escape for parse mode HTML.
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A Discord alert's text (`**bold**`) as Telegram HTML.
pub fn discord_to_html(s: &str) -> String {
    let parts: Vec<String> = escape(s).split("**").map(String::from).collect();
    if parts.len() % 2 == 0 {
        // An odd number of `**`: leave them as they are.
        return escape(s);
    }
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(if i % 2 == 1 { "<b>" } else { "</b>" });
        }
        out.push_str(&italics(p));
    }
    out
}

/// `*italic*` (the SoX alert's item name) within one bold or plain run; an odd `*` is left as is.
fn italics(p: &str) -> String {
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 || parts.len() % 2 == 0 {
        return p.to_string();
    }
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(if i % 2 == 1 { "<i>" } else { "</i>" });
        }
        out.push_str(part);
    }
    out
}

/// A text that fits sendMessage: (text, whether it is HTML). A text too long loses its markup
/// (so no tag is cut in half) and is cut, ending in "…".
pub fn fit(html: &str) -> (String, bool) {
    fit_to(html, MESSAGE_LIMIT)
}

/// [`fit`] to another limit (a photo's caption: [`CAPTION_LIMIT`]).
pub fn fit_to(html: &str, limit: usize) -> (String, bool) {
    if html.chars().count() <= limit {
        return (html.to_string(), true);
    }
    let mut plain = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => plain.push(c),
            _ => {}
        }
    }
    let plain = plain.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    if plain.chars().count() <= limit {
        return (plain, false);
    }
    let mut cut: String = plain.chars().take(limit - 1).collect();
    cut.push('…');
    (cut, false)
}

/// The ids whose character name or label is `query`, ignoring case.
pub fn match_name(rows: &[(String, String, String)], query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    rows.iter().filter(|(_, character, label)| character.trim().to_lowercase() == q || label.trim().to_lowercase() == q).map(|(id, _, _)| id.clone()).collect()
}

/// status.json's rows as (id, character, label).
fn rows_of(status: &Value) -> Vec<(String, String, String)> {
    status["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
            (s("id"), s("character"), s("label"))
        })
        .collect()
}

fn phase(a: &Value) -> &str {
    a["phase"].as_str().unwrap_or("")
}

fn is_failed(a: &Value) -> bool {
    matches!(phase(a), "failed" | "left")
}

fn is_parked(a: &Value) -> bool {
    phase(a).starts_with("parked")
}

/// The account ids a target names in status.json (a status as nix-fleet writes it).
pub fn select(status: &Value, t: &Target) -> Vec<String> {
    let all = status["accounts"].as_array().cloned().unwrap_or_default();
    let ids = |f: &dyn Fn(&Value) -> bool| all.iter().filter(|a| f(a)).filter_map(|a| a["id"].as_str().map(String::from)).collect();
    match t {
        Target::All => ids(&|_| true),
        Target::Parked => ids(&is_parked),
        Target::Failed => ids(&is_failed),
        Target::Name(n) => match_name(&rows_of(status), n),
    }
}

/// 1234567 → "1,234,567".
pub fn group_digits(n: i64) -> String {
    let t = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in t.chars().enumerate() {
        if i > 0 && (t.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// A number written as a number or a string (the stock file writes gold as a string).
fn num(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn name_of(a: &Value) -> String {
    a["character"].as_str().filter(|n| !n.is_empty()).or(a["label"].as_str()).unwrap_or("?").to_string()
}

/// Gold: (storage character's gold on hand, gold on the others, earned since start).
fn gold_sums(status: &Value) -> (i64, i64, i64) {
    let (mut storage, mut chars, mut picked) = (0, 0, 0);
    for a in status["accounts"].as_array().into_iter().flatten() {
        let g = num(&a["gold"]).unwrap_or(0);
        if a["goldStorage"] == true {
            storage += g;
        } else {
            chars += g;
            picked += num(&a["stats"]["gold"]).unwrap_or(0);
        }
    }
    (storage, chars, picked)
}

fn storage_line(status: &Value, warehouse: Option<i64>) -> Option<String> {
    let g = &status["goldStorage"];
    if g["on"] != true {
        return None;
    }
    let (on_hand, _, _) = gold_sums(status);
    let total = on_hand + warehouse.unwrap_or(0);
    let parts = match warehouse {
        Some(w) => format!(" ({} on hand, {} in its storage)", group_digits(on_hand), group_digits(w)),
        None => String::new(),
    };
    Some(format!("storage {}: {}{parts}", escape(g["storage"].as_str().unwrap_or("?")), group_digits(total)))
}

/// `/status`: in the world of all, by phase, gold, and the parked and failed with their last event.
pub fn status_text(status: &Value, warehouse: Option<i64>) -> String {
    let rows = status["accounts"].as_array().cloned().unwrap_or_default();
    let mut phases: BTreeMap<String, usize> = BTreeMap::new();
    for a in &rows {
        let p = phase(a);
        let p = if p.starts_with("parked") { "parked" } else if p.is_empty() { "?" } else { p };
        *phases.entry(p.to_string()).or_default() += 1;
    }
    let mut by: Vec<(String, usize)> = phases.into_iter().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let up = status["uptimeS"].as_u64().map(|s| format!(" · up {}", crate::fleet::age_text(s))).unwrap_or_default();
    let mut out = format!("<b>Fleet</b>: {} of {} in the world{up}\n", status["inWorld"].as_u64().unwrap_or(0), rows.len());
    out.push_str(&by.iter().map(|(p, n)| format!("{} {n}", escape(p))).collect::<Vec<_>>().join(" · "));
    out.push('\n');
    let (_, chars, _) = gold_sums(status);
    if let Some(s) = storage_line(status, warehouse) {
        out.push_str(&s);
        out.push('\n');
    }
    out.push_str(&format!("on characters: {}\n", group_digits(chars)));
    let trouble: Vec<&Value> = rows.iter().filter(|a| is_parked(a) || is_failed(a)).collect();
    if !trouble.is_empty() {
        out.push_str("\n<b>Parked / failed</b>\n");
        for a in trouble {
            let ev = match (&a["lastEvent"], a["lastEventAgeS"].as_u64()) {
                (Value::String(t), Some(age)) => format!("{} {}", crate::fleet::age_text(age), crate::fleet::event_text(t)),
                (Value::String(t), None) => t.clone(),
                _ => a["error"].as_str().unwrap_or("").to_string(),
            };
            let ev: String = ev.chars().take(90).collect();
            out.push_str(&format!("• <b>{}</b> {}: {}\n", escape(&name_of(a)), escape(phase(a)), escape(&ev)));
        }
    }
    out.trim_end().to_string()
}

/// `/gold`: storage, on characters, total, and what the characters earned since the start: pickups
/// and sales less costs (gold handed to the storage character still counts, stats.rs handed).
pub fn gold_text(status: &Value, warehouse: Option<i64>) -> String {
    let (on_hand, chars, picked) = gold_sums(status);
    let storage = on_hand + warehouse.unwrap_or(0);
    let mut out = String::from("<b>Gold</b>\n");
    match storage_line(status, warehouse) {
        Some(s) => out.push_str(&format!("{s}\n")),
        None => out.push_str("no gold storage character set\n"),
    }
    out.push_str(&format!("on characters: {}\n", group_digits(chars)));
    out.push_str(&format!("<b>total: {}</b>\n", group_digits(storage + chars)));
    let hours = status["uptimeS"].as_f64().unwrap_or(0.0) / 3600.0;
    let rate = if hours >= 0.25 { format!(" ({}/h)", group_digits((picked as f64 / hours).round() as i64)) } else { String::new() };
    out.push_str(&format!("earned since start: {}{rate}", group_digits(picked)));
    out
}

/// A sendPhoto request body: multipart/form-data built by hand (reqwest's `multipart` would
/// need a feature and a stream body no test can read). The caption is fitted to its limit.
pub struct PhotoUpload {
    pub content_type: String,
    pub body: Vec<u8>,
}

pub fn photo_upload(chat: i64, html: &str, png: &[u8]) -> PhotoUpload {
    let (caption, is_html) = fit_to(html, CAPTION_LIMIT);
    // A boundary that appears in no part (an icon's bytes could hold any text).
    let mut n = 0u32;
    let boundary = loop {
        let b = format!("nixfleet-{n:08x}");
        let b_bytes = b.as_bytes();
        if !png.windows(b_bytes.len()).any(|w| w == b_bytes) && !caption.contains(&b) {
            break b;
        }
        n += 1;
    };
    let mut body = Vec::with_capacity(png.len() + caption.len() + 512);
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    };
    field("chat_id", &chat.to_string());
    field("caption", &caption);
    if is_html {
        field("parse_mode", "HTML");
    }
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"icon.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes());
    body.extend_from_slice(png);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    PhotoUpload { content_type: format!("multipart/form-data; boundary={boundary}"), body }
}

/// The Bot API calls nix-fleet makes. The token is in every URL, so no error carries a URL.
pub struct Api {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Api {
    /// `base` is `https://api.telegram.org` (a test may point it elsewhere).
    pub fn new(base: &str, token: &str) -> anyhow::Result<Api> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(75)).build()?;
        Ok(Api { http, base: base.trim_end_matches('/').to_string(), token: token.trim().to_string() })
    }

    /// One Bot API method; its `result`, or the problem in words (never with the token).
    pub async fn call(&self, method: &str, body: &Value) -> Result<Value, String> {
        let url = format!("{}/bot{}/{method}", self.base, self.token);
        self.answer_of(method, self.http.post(url).json(body)).await
    }

    /// Send a request and read the Bot API's answer: its `result`, or the problem in words.
    async fn answer_of(&self, method: &str, req: reqwest::RequestBuilder) -> Result<Value, String> {
        let r = req.send().await.map_err(|e| self.redact(&format!("{method}: {}", e.without_url())))?;
        let status = r.status().as_u16();
        let v: Value = r.json().await.map_err(|e| self.redact(&format!("{method}: HTTP {status}: {}", e.without_url())))?;
        if v["ok"] == true {
            return Ok(v["result"].clone());
        }
        Err(self.redact(&format!("{method}: HTTP {status}: {}", v["description"].as_str().unwrap_or("no description"))))
    }

    fn redact(&self, s: &str) -> String {
        if self.token.is_empty() {
            s.to_string()
        } else {
            s.replace(&self.token, "<token>")
        }
    }

    /// getUpdates, long-polled for `timeout_s`.
    pub async fn updates(&self, offset: i64, timeout_s: u64) -> Result<Vec<Value>, String> {
        let v = self.call("getUpdates", &json!({ "offset": offset, "timeout": timeout_s, "allowed_updates": ["message", "callback_query"] })).await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    /// sendMessage, fitted to the limit; with a nonce, under a Confirm button.
    pub async fn send(&self, chat: i64, html: &str, confirm: Option<&str>) -> Result<(), String> {
        let (text, is_html) = fit(html);
        let mut body = json!({ "chat_id": chat, "text": text, "disable_web_page_preview": true });
        if is_html {
            body["parse_mode"] = json!("HTML");
        }
        if let Some(n) = confirm {
            body["reply_markup"] = json!({ "inline_keyboard": [[{ "text": "Confirm", "callback_data": callback_data(n) }]] });
        }
        self.call("sendMessage", &body).await.map(|_| ())
    }

    /// sendPhoto: a PNG uploaded with the HTML as its caption (fitted to the caption limit).
    pub async fn send_photo(&self, chat: i64, html: &str, png: &[u8]) -> Result<(), String> {
        let up = photo_upload(chat, html, png);
        let url = format!("{}/bot{}/sendPhoto", self.base, self.token);
        let req = self.http.post(url).header(reqwest::header::CONTENT_TYPE, up.content_type).body(up.body);
        self.answer_of("sendPhoto", req).await.map(|_| ())
    }

    pub async fn answer(&self, callback: &str, text: &str) -> Result<(), String> {
        self.call("answerCallbackQuery", &json!({ "callback_query_id": callback, "text": text })).await.map(|_| ())
    }
}
