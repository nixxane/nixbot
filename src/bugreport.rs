//! A bug report from NIX Deck: what the player sees in full before pressing Send, and what goes
//! to NIX Cloud (`REPORT_URL`), which passes it to a private channel on the nixbot Discord.
//! Nothing is sent without that press.
//!
//! The report is built from named fields only, never from a dump: game logins and passwords, the
//! player's alert webhook and Telegram settings, their server's address and SSH settings, account
//! labels (often the login name) and chat (other players' words) are never read into it. The
//! tests check that by construction, with every one of them set.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

/// Where reports go: NIX Cloud's bug report endpoint.
pub const REPORT_URL: &str = "https://run.nixbot.lol/api/bugreport";

/// Most of a character's log a report carries: the last events and session notes, and fewer of the
/// trace lines (vitals, commands sent), which are many and say less.
const LOG_EVENTS: usize = 200;
const LOG_TRACES: usize = 40;
/// The whole report stays under this, shared out between the characters' logs.
pub const MAX_BYTES: usize = 400 * 1024;
const MIN_LOG_BYTES: usize = 1024;
/// What NIX Cloud takes in the "what happened" box.
pub const MAX_DESCRIPTION: usize = 2000;

/// The report as text: a summary of the setup and each character first (the questions every
/// report starts with), then the characters' settings and recent logs.
///
/// `snapshot` is `Fleet::snapshot()`; `settings` gives a character's settings view
/// (`profile_edit::view`, an error when there are none); `logs` is the log folder
/// (`logfile::root()`), `today` its folder of today ("YYYY-MM-DD"), `yesterday` the one before.
pub fn build(snapshot: &Value, settings: &dyn Fn(&str) -> Result<Value>, logs: &Path, today: &str, yesterday: &str, env: &Env) -> String {
    let rows: Vec<&Value> = snapshot["accounts"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let mut out = String::new();
    let _ = writeln!(out, "nixbot {} · {} {} · {}", env.version, env.os, env.arch, if env.release { "release build" } else { "built from source" });
    let _ = writeln!(
        out,
        "updates: check {}, install by itself {} · own server set up: {} · secrets kept in: {}",
        yes(env.update_check),
        yes(env.update_auto),
        yes(env.server_configured),
        snapshot["secretStorage"].as_str().unwrap_or("?")
    );
    let m = &snapshot["memory"];
    let _ = writeln!(out, "memory: {} MB · characters: {} saved, {} in the world", m["workingSetMB"], rows.len(), snapshot["inWorld"]);
    if let Some(e) = snapshot["dataError"].as_str().filter(|e| !e.is_empty()) {
        let _ = writeln!(out, "data folder problem: {e}");
    }
    if let Some(n) = snapshot["protocolNote"].as_str().filter(|n| !n.is_empty()) {
        let _ = writeln!(out, "protocol: {n}");
    }

    // One line each: the questions a report starts with.
    let _ = writeln!(out, "\n== characters ==");
    let views: Vec<(String, std::result::Result<Value, String>)> = rows
        .iter()
        .map(|r| {
            let name = name_of(r);
            let v = if r.get("remote").is_some() { Err("runs on the player's server".to_string()) } else { settings(&name).map_err(|e| format!("{e:#}")) };
            (name, v)
        })
        .collect();
    for (r, (name, view)) in rows.iter().zip(&views) {
        let _ = writeln!(out, "{}", summary_line(r, name, view));
    }

    // In full: the live state and settings, then the log, which gets what room is left.
    let heads: Vec<String> = rows
        .iter()
        .zip(&views)
        .map(|(r, (name, view))| {
            let settings = match view {
                Ok(v) => serde_json::to_string(&settings_of(v)).unwrap_or_default(),
                Err(e) => format!("none ({e})"),
            };
            format!("\n== {name} ==\nlive: {}\nsettings: {settings}\n", serde_json::to_string(&live_of(r)).unwrap_or_default())
        })
        .collect();
    let local = rows.iter().filter(|r| r.get("remote").is_none()).count().max(1);
    let fixed = out.len() + heads.iter().map(String::len).sum::<usize>();
    let budget = (MAX_BYTES.saturating_sub(fixed + 1024) / local).max(MIN_LOG_BYTES);
    for ((r, (name, _)), head) in rows.iter().zip(&views).zip(&heads) {
        out.push_str(head);
        if r.get("remote").is_some() {
            continue;
        }
        match log_tail(logs, name, today, yesterday, budget) {
            Some((day, text)) => {
                let _ = writeln!(out, "log ({day}):\n{text}");
            }
            None => {
                let _ = writeln!(out, "log: none today or yesterday");
            }
        }
    }
    cut_to(scrub_home(&out, env.home.as_deref()), MAX_BYTES)
}

/// `text` within `max` bytes, cut after a whole line, with a note that the rest is left out.
fn cut_to(text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    const NOTE: &str = "(… the rest of the report is left out: too long)";
    let mut end = max - NOTE.len() - 1;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').map_or(0, |i| i + 1);
    format!("{}{NOTE}", &text[..end])
}

/// What the report says about the program and the machine, from outside the snapshot.
pub struct Env {
    pub version: String,
    pub os: &'static str,
    pub arch: &'static str,
    pub release: bool,
    pub update_check: bool,
    pub update_auto: bool,
    pub server_configured: bool,
    /// The user's home folder: paths under it show as "~" (it often carries the person's name).
    pub home: Option<String>,
}

impl Env {
    pub fn here() -> Env {
        let u = crate::paths::data_dir().map(|d| crate::update::settings(&d)).unwrap_or_default();
        Env {
            version: crate::update::current().to_string(),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            release: crate::update::release_build(),
            update_check: u.check,
            update_auto: u.auto,
            server_configured: crate::server::load().configured(),
            home: std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok().filter(|h| h.len() > 3),
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// The character's name: its character, else its label's place is left empty (a label is often the login).
fn name_of(r: &Value) -> String {
    match r["character"].as_str().map(str::trim) {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => format!("(no character name, account {})", r["id"].as_str().unwrap_or("?")),
    }
}

fn summary_line(r: &Value, name: &str, view: &std::result::Result<Value, String>) -> String {
    let settings = match view {
        Ok(_) => "settings: yes".to_string(),
        Err(e) if e.starts_with("No settings for") => "settings: NONE".to_string(),
        Err(e) => format!("settings: ? ({e})"),
    };
    let me = &r["me"];
    let state = if r.get("remote").is_some() {
        "on the player's server".to_string()
    } else if r["running"] == true {
        format!("{} {}", r["phase"].as_str().unwrap_or(""), r["bot"]["status"].as_str().unwrap_or("")).trim().to_string()
    } else {
        format!("stopped{}", r["error"].as_str().filter(|e| !e.is_empty()).map(|e| format!(" ({e})")).unwrap_or_default())
    };
    let p = &r["party"];
    let party = if p["inParty"] == true { format!("party {}/{}", p["size"].as_u64().unwrap_or(0), p["cap"].as_u64().unwrap_or(0)) } else { "no party".into() };
    format!(
        "- {name}: {settings} · {state} · lv {} · {party} · deaths {} · reconnects {}{}",
        me["level"].as_u64().map(|l| l.to_string()).unwrap_or_else(|| "?".into()),
        r["deaths"].as_u64().unwrap_or(0),
        r["reconnects"].as_u64().unwrap_or(0),
        if r["hasLogin"] == false { " · no saved login" } else { "" }
    )
}

/// The live state, field by field (fields without a value left out).
fn live_of(r: &Value) -> Value {
    let me = &r["me"];
    let bot = &r["bot"];
    without_nulls(json!({
        "group": r["group"], "server": r["server"], "hasLogin": r["hasLogin"], "running": r["running"], "phase": r["phase"],
        "error": r["error"], "pingMs": r["pingMs"], "uptimeS": r["uptimeS"], "deaths": r["deaths"], "reconnects": r["reconnects"],
        "decodeErrors": r["decodeErrors"],
        "me": { "level": me["level"], "hp": me["hp"], "mp": me["mp"], "dead": me["dead"], "gold": me["gold"], "region": me["region"], "x": me["x"], "y": me["y"], "z": me["z"] },
        "party": party_of(&r["party"]),
        "bot": {
            "status": bot["status"], "center": bot["center"], "radius": bot["radius"], "lastEventAgeS": bot["lastEventAgeS"],
            "events": bot["events"].as_array().map(|e| e.iter().filter_map(Value::as_str).filter(|t| !is_chat(crate::fleet::event_text(t))).collect::<Vec<_>>()),
        },
    }))
}

/// `v` without null fields, and without objects left empty by that.
fn without_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| (k, without_nulls(v)))
                .filter(|(_, v)| !v.is_null() && !v.as_object().is_some_and(|o| o.is_empty()))
                .collect(),
        ),
        v => v,
    }
}

/// The party (party.rs `summary`), field by field: who is in it, at what level, and what the bot says about it.
fn party_of(p: &Value) -> Value {
    if p.is_null() {
        return Value::Null;
    }
    json!({
        "inParty": p["inParty"], "size": p["size"], "cap": p["cap"], "itemShare": p["itemShare"], "leader": p["leader"], "lead": p["lead"],
        "down": p["down"], "status": p["status"], "raising": p["raising"],
        "members": p["members"].as_array().map(|m| m.iter().map(|m| json!({ "name": m["name"], "level": m["level"], "leader": m["leader"] })).collect::<Vec<_>>()),
    })
}

/// The settings view's parts that say how the bot plays.
fn settings_of(v: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in ["editedAt", "hunt", "potion", "town", "party", "leveling", "items", "support", "mall", "goldStorage", "buffs", "rotations"] {
        if let Some(x) = v.get(k) {
            out.insert(k.to_string(), x.clone());
        }
    }
    Value::Object(out)
}

/// A bot event that is chat: other players' words (and the player's own), never in a report.
pub fn is_chat(event: &str) -> bool {
    ["PM from ", "GM ", "chat: ", "sent "].iter().any(|p| {
        event.strip_prefix(p).is_some_and(|rest| {
            // "sent <channel>[ to <name>]: <text>": only chat starts so; other events may start with "sent".
            *p != "sent " || ["Game", "All", "General", "PM", "GM", "Party", "Guild", "Global", "Notice", "Stall", "Union", "#"].iter().any(|c| rest.starts_with(c) && rest.contains(": "))
        })
    })
}

/// The end of the character's log of `today`, else of `yesterday`: its last events and notes and
/// fewer trace lines, chat left out, within `budget` bytes (whole lines, the oldest dropped first).
pub fn log_tail(logs: &Path, character: &str, today: &str, yesterday: &str, budget: usize) -> Option<(String, String)> {
    let file_name = format!("{}.log", crate::logfile::safe_name(character));
    let (day, text) = [today, yesterday].iter().find_map(|d| std::fs::read_to_string(logs.join(d).join(&file_name)).ok().map(|t| (d.to_string(), t)))?;
    // "HH:MM:SS.mmm K text"
    let lines: Vec<(&str, char, &str)> = text
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, ' ');
            let (time, kind, rest) = (it.next()?, it.next()?, it.next().unwrap_or(""));
            let kind = kind.chars().next().filter(|_| kind.len() == 1)?;
            Some((time, kind, rest))
        })
        .filter(|(_, kind, rest)| !(*kind == 'E' && is_chat(rest)))
        .collect();
    let (mut events, mut traces) = (0, 0);
    let mut keep = vec![false; lines.len()];
    for (i, (_, kind, _)) in lines.iter().enumerate().rev() {
        if *kind == 'T' {
            if traces < LOG_TRACES {
                traces += 1;
                keep[i] = true;
            }
        } else if events < LOG_EVENTS {
            events += 1;
            keep[i] = true;
        }
    }
    let mut kept: Vec<String> = lines.iter().zip(&keep).filter(|(_, k)| **k).map(|((t, k, r), _)| format!("{t} {k} {r}")).collect();
    let mut size: usize = kept.iter().map(|l| l.len() + 1).sum();
    let mut dropped = 0;
    while size > budget && !kept.is_empty() {
        size -= kept.remove(0).len() + 1;
        dropped += 1;
    }
    let mut out = String::new();
    if dropped > 0 {
        let _ = writeln!(out, "(… {dropped} older lines left out)");
    }
    out.push_str(&kept.join("\n"));
    Some((day, out))
}

/// Paths under the home folder as "~": the folder's name is often the person's own. Also as it
/// is written inside the JSON lines (Windows' backslashes doubled there).
fn scrub_home(text: &str, home: Option<&str>) -> String {
    match home {
        Some(h) => {
            let escaped = h.replace('\\', "\\\\");
            let text = if escaped != h { text.replace(&escaped, "~") } else { text.to_string() };
            text.replace(h, "~")
        }
        None => text.to_string(),
    }
}

/// Sends the report as shown, with the player's description, to `url`; the description is cut
/// to what NIX Cloud takes.
pub async fn send(url: &str, report: &str, description: &str, env: &Env) -> Result<()> {
    let description: String = description.trim().chars().take(MAX_DESCRIPTION).collect();
    let body = json!({ "version": env.version, "os": format!("{} {}", env.os, env.arch), "description": description, "report": report });
    let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent(format!("nix-deck/{}", env.version)).build()?;
    let res = client.post(url).json(&body).send().await.context("Could not reach NIX Cloud to send the report")?;
    let status = res.status();
    if status.is_success() {
        return Ok(());
    }
    let msg = res.json::<Value>().await.ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or_else(|| format!("NIX Cloud answered {status}"));
    bail!("{msg}")
}

/// The folder of the local day `days` before today, as the logs name it ("YYYY-MM-DD").
pub fn day_folder(days_back: i64) -> String {
    let today = crate::logfile::today_name();
    match crate::logfile::day_number_of(&today) {
        Some(n) => {
            let t = crate::dates::utc_of((n - days_back) * 86_400_000);
            format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
        }
        None => today,
    }
}

/// Where the logs are.
pub fn logs_root() -> PathBuf {
    crate::logfile::root()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_is_known() {
        for chat in ["PM from Someone: hi there", "GM Admin: no bots", "chat: hello", "sent Party: lets go", "sent All: hi", "sent PM to Someone: hey", "sent #12: x"] {
            assert!(is_chat(chat), "{chat}");
        }
        for not in ["sent to town: bag full", "sent the pet home", "GMT", "chatting", "walked to the spot"] {
            assert!(!is_chat(not), "{not}");
        }
    }

    #[test]
    fn home_folder_hidden() {
        assert_eq!(scrub_home("C:\\Users\\Kim\\AppData\\x", Some("C:\\Users\\Kim")), "~\\AppData\\x");
        // Inside a JSON line the backslashes are doubled.
        assert_eq!(scrub_home(r#"{"dir":"C:\\Users\\Kim\\AppData"}"#, Some("C:\\Users\\Kim")), r#"{"dir":"~\\AppData"}"#);
        assert_eq!(scrub_home("/x", None), "/x");
    }

    #[test]
    fn a_long_report_is_cut_after_a_whole_line() {
        let text: String = (0..100).map(|i| format!("line {i} ÄÖÜ\n")).collect();
        let cut = cut_to(text.clone(), 300);
        assert!(cut.len() <= 300, "{}", cut.len());
        assert!(cut.ends_with("(… the rest of the report is left out: too long)"));
        assert!(cut.starts_with("line 0 ÄÖÜ\nline 1"));
        assert_eq!(cut_to(text.clone(), 10_000), text);
    }
}
