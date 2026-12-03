//! The fleet's Telegram bot: alerts to the owner's phone, and a few commands from it.
//!
//! - `<data>/telegram-token`: the bot's token from @BotFather (mode 600). No file, no bot.
//! - `<data>/telegram-owner`: the owner's chat id, written at pairing (mode 600).
//!
//! Outbound only: getUpdates long-polled (50 s), no webhook and no port. Without an owner a
//! six-digit code is printed at start (and in `nix-fleet status`); the first private chat that
//! sends `/pair <code>` is the owner, and every other chat is ignored without an answer. The
//! decisions are in the library (`nix_native::telegram::Core`), which the tests drive.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use nix_native::{
    fleet::{AlertRelay, Fleet, Relayed},
    telegram::{self as tg, Api, Command, Core, Effect},
};

const API: &str = "https://api.telegram.org";
const POLL_S: u64 = 50;

/// The `nix-fleet status` header's words (status.json's `telegram`), None while the bot is off.
static LINE: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn status_line() -> Option<String> {
    LINE.lock().unwrap().clone()
}

fn set_line(core: &Core) {
    *LINE.lock().unwrap() = Some(core.pairing.status_line());
}

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn log(text: &str) {
    println!("{} {text}", nix_native::logfile::iso_now());
}

/// The token, or None (the bot is off) when the file is missing or empty.
fn read_token(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(t) if !t.trim().is_empty() => {
            crate::check_private(path)?;
            Ok(Some(t.trim().to_string()))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

fn read_owner(path: &Path) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Replace a small private file whole (mode 600 on Unix).
fn write_private(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).with_context(|| tmp.display().to_string())?;
        f.write_all(text.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, text).with_context(|| tmp.display().to_string())?;
    std::fs::rename(&tmp, path).with_context(|| path.display().to_string())?;
    Ok(())
}

fn nonce() -> String {
    crate::web::random_bytes().map(|b| hex::encode(&b[..6])).unwrap_or_else(|_| format!("{:x}", now_unix()))
}

struct Bot {
    api: Api,
    core: Mutex<Core>,
    active: Arc<AtomicBool>,
    owner_file: PathBuf,
    fleet: Arc<Fleet>,
    ids: crate::Ids,
    started: Instant,
}

/// Start the bot when `<data>/telegram-token` holds a token; returns its task.
pub(crate) fn start(fleet: Arc<Fleet>, ids: crate::Ids, started: Instant, data: &Path) -> Result<Option<tokio::task::JoinHandle<()>>> {
    let token_file = data.join("telegram-token");
    let Some(token) = read_token(&token_file)? else {
        println!("telegram: off (no token in {})", token_file.display());
        return Ok(None);
    };
    let owner_file = data.join("telegram-owner");
    let owner = read_owner(&owner_file);
    let code = match owner {
        Some(_) => None,
        None => Some(tg::pairing_code(&crate::web::random_bytes()?)),
    };
    let core = Core::new(owner, code.clone());
    set_line(&core);
    match &code {
        Some(c) => println!("telegram: not paired · send /pair {c} to the bot from your own private chat"),
        None => println!("telegram: paired · alerts and commands go to the owner's chat"),
    }
    let active = Arc::new(AtomicBool::new(owner.is_some()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Relayed>();
    fleet.set_alert_relay(Some(AlertRelay { tx, active: active.clone() }));
    let bot = Arc::new(Bot { api: Api::new(API, &token)?, core: Mutex::new(core), active, owner_file, fleet, ids, started });
    drop(token);

    let sender = bot.clone();
    tokio::spawn(async move {
        while let Some(Relayed { text, icon }) = rx.recv().await {
            let Some(owner) = sender.core.lock().unwrap().pairing.owner else { continue };
            let html = tg::discord_to_html(&text);
            // A SoX pickup comes with its item's icon: a photo, or the plain message when the
            // icon cannot be read or Telegram refuses the photo.
            if let Some(path) = icon {
                match sender.fleet.item_icon(&path).await {
                    Ok(png) => match sender.api.send_photo(owner, &html, &png).await {
                        Ok(()) => continue,
                        Err(e) => eprintln!("telegram: alert photo not sent ({e}), sending the text"),
                    },
                    Err(e) => eprintln!("telegram: icon {path} not read: {e:#}"),
                }
            }
            if let Err(e) = sender.api.send(owner, &html, None).await {
                eprintln!("telegram: alert not sent: {e}");
            }
        }
    });
    Ok(Some(tokio::spawn(async move { bot.poll().await })))
}

impl Bot {
    async fn poll(self: Arc<Self>) {
        let mut offset = 0i64;
        let mut backoff = Duration::from_secs(5);
        loop {
            match self.api.updates(offset, POLL_S).await {
                Ok(updates) => {
                    backoff = Duration::from_secs(5);
                    for u in updates {
                        if let Some(id) = u["update_id"].as_i64() {
                            offset = offset.max(id + 1);
                        }
                        let mut n = nonce;
                        let effects = self.core.lock().unwrap().handle(&u, Instant::now(), now_unix(), &mut n);
                        for e in effects {
                            self.apply(e).await;
                        }
                    }
                }
                Err(e) => {
                    eprintln!("telegram: {e} (again in {} s)", backoff.as_secs());
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                }
            }
        }
    }

    async fn reply(&self, chat: i64, text: &str) {
        if let Err(e) = self.api.send(chat, text, None).await {
            eprintln!("telegram: reply not sent: {e}");
        }
    }

    async fn apply(&self, e: Effect) {
        match e {
            Effect::Log(t) => log(&t),
            Effect::Paired(chat) => {
                if let Err(e) = write_private(&self.owner_file, &chat.to_string()) {
                    eprintln!("telegram: owner not saved: {e:#}");
                }
                self.active.store(true, Ordering::Relaxed);
                set_line(&self.core.lock().unwrap());
            }
            Effect::Unpaired => {
                self.active.store(false, Ordering::Relaxed);
                if let Err(e) = std::fs::remove_file(&self.owner_file) {
                    eprintln!("telegram: {} not removed: {e}", self.owner_file.display());
                }
                set_line(&self.core.lock().unwrap());
            }
            Effect::Reply { chat, text, confirm } => {
                if let Err(e) = self.api.send(chat, &text, confirm.as_deref()).await {
                    eprintln!("telegram: reply not sent: {e}");
                }
            }
            Effect::Answer { callback, text } => {
                if let Err(e) = self.api.answer(&callback, &text).await {
                    eprintln!("telegram: callback not answered: {e}");
                }
            }
            Effect::Run { chat, cmd } => {
                log(&format!("telegram: {} by owner", cmd.text()));
                let text = self.run(&cmd);
                self.reply(chat, &text).await;
            }
        }
    }

    /// The storage character's storage gold (its stock file), if it was seen.
    fn warehouse(&self, status: &serde_json::Value) -> Option<i64> {
        let row = status["accounts"].as_array()?.iter().find(|a| a["goldStorage"] == true)?;
        let (_, doc) = self.fleet.stock_of(row["id"].as_str()?).ok()?;
        let g = &doc["storage"]["gold"];
        g.as_i64().or_else(|| g.as_str()?.parse().ok())
    }

    /// Run a command the owner sent (or confirmed); the reply's text.
    fn run(&self, cmd: &Command) -> String {
        let status = crate::status_of(&self.fleet, &crate::ids_now(&self.ids), self.started, false);
        match cmd {
            Command::Status => return tg::status_text(&status, self.warehouse(&status)),
            Command::Gold => return tg::gold_text(&status, self.warehouse(&status)),
            _ => {}
        }
        let Some((action, target)) = cmd.action() else { return "Nothing to do.".into() };
        let targets = tg::select(&status, target);
        if targets.is_empty() {
            return match target {
                tg::Target::Name(n) => format!("No character or label named {}.", tg::escape(n)),
                _ => "No character to do that for.".into(),
            };
        }
        let accounts = nix_native::fleet::saved_accounts().unwrap_or_default();
        let name_of = |id: &str| accounts.iter().find(|a| a.id == id).map(|a| if a.character.is_empty() { a.label.clone() } else { a.character.clone() }).unwrap_or_else(|| id.to_string());
        for t in &targets {
            nix_native::logfile::note(&name_of(t), &format!("telegram (owner): {action}"));
        }
        if action == "deposit" {
            return match self.fleet.deposit_now(&targets) {
                Ok(asked) if asked.is_empty() => "Nobody to send: no running character other than the storage one.".into(),
                Ok(asked) => format!("Deposit asked of {}: {}", asked.len(), tg::escape(&asked.join(", "))),
                Err(e) => tg::escape(&format!("{e:#}")),
            };
        }
        let n = targets.len();
        let names: Vec<String> = targets.iter().take(10).map(|t| name_of(t)).collect();
        let more = if n > names.len() { format!(" and {} more", n - names.len()) } else { String::new() };
        crate::web::queue(self.fleet.clone(), targets, action, "telegram");
        format!("{action}: {n} queued ({}{more})", tg::escape(&names.join(", ")))
    }
}
