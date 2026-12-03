//! nix-fleet's side of updates (nix_native::update): the daily check while running, the wait for
//! a quiet moment, and `nix-fleet update`.
//!
//! A release-built nix-fleet with `auto` on applies a release that is a day old: it waits until
//! no character is in town, on a trip, trading or depositing (at most `QUIET_MAX`), puts the new
//! file in place, takes every character out of the world, and starts itself again with the same
//! arguments. Every step is printed and shown in status.json (`update`).

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use nix_native::{
    fleet::Fleet,
    update::{self, Found},
};
use tokio::sync::mpsc;

/// The longest wait for a quiet moment before the update goes in anyway.
const QUIET_MAX: Duration = Duration::from_secs(3600);
/// How often the characters are looked at while waiting.
const QUIET_POLL: Duration = Duration::from_secs(20);
/// A failed check is tried again after this.
const RETRY: Duration = Duration::from_secs(3600);

static LINE: Mutex<Option<String>> = Mutex::new(None);

/// For status.json and the control page.
pub(crate) fn status_line() -> Option<String> {
    LINE.lock().unwrap().clone()
}

fn say(text: String) {
    println!("{} update: {text}", nix_native::logfile::iso_now());
    *LINE.lock().unwrap() = Some(text);
}

fn hours(s: u64) -> String {
    format!("{}h{:02}m", s / 3600, s / 60 % 60)
}

/// Start the daily check. The sender gets the version once the new file is in place and the
/// fleet should restart. None when checks are off.
pub(crate) fn start(fleet: Arc<Fleet>, ids: crate::Ids, data: &Path) -> Option<(tokio::task::JoinHandle<()>, mpsc::Receiver<String>)> {
    if let Ok(exe) = std::env::current_exe() {
        update::clean_up(&exe);
    }
    let settings = update::settings(data);
    if !settings.check {
        say(format!("{} · checks off (update.json)", update::current()));
        return None;
    }
    let auto = settings.auto && update::release_build();
    let (tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(async move {
        loop {
            let next = match update::check(update::unix_now()).await {
                Ok(Found::UpToDate) => {
                    say(format!("{} · up to date", update::current()));
                    update::EVERY
                }
                Ok(Found::Waiting(r, wait)) => {
                    say(format!("{} · {} is out; {} in {}", update::current(), r.version, if auto { "applied" } else { "ready" }, hours(wait)));
                    Duration::from_secs(wait.max(60)).min(update::EVERY)
                }
                Ok(Found::Ready(r)) if !auto => {
                    let how = if update::release_build() { "auto off: run `nix-fleet update`" } else { "a build from source: download it or build it" };
                    say(format!("{} · {} is out ({how})", update::current(), r.version));
                    update::EVERY
                }
                Ok(Found::Ready(r)) => {
                    say(format!("{} · {} is out: waiting for a quiet moment", update::current(), r.version));
                    let since = Instant::now();
                    while !quiet(&fleet, &crate::ids_now(&ids)) && since.elapsed() < QUIET_MAX {
                        tokio::time::sleep(QUIET_POLL).await;
                    }
                    match update::apply(&r, "nix-fleet").await {
                        Ok(_) => {
                            say(format!("{} in place: restarting", r.version));
                            let _ = tx.send(r.version).await;
                            return;
                        }
                        Err(e) => {
                            say(format!("{} · {} failed: {e:#}", update::current(), r.version));
                            RETRY
                        }
                    }
                }
                Err(e) => {
                    say(format!("{} · check failed: {e:#}", update::current()));
                    RETRY
                }
            };
            tokio::time::sleep(next).await;
        }
    });
    Some((task, rx))
}

/// No character of this fleet in town, on a trip, trading or depositing.
fn quiet(fleet: &Fleet, ids: &[String]) -> bool {
    let snap = fleet.snapshot();
    snap["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["id"].as_str().is_some_and(|id| ids.iter().any(|i| i == id)))
        .all(|a| a["running"] != true || a["phase"] != "world" || update::free_to_restart(a["bot"]["status"].as_str().unwrap_or("")))
}

/// Start this program again with the same arguments: on Unix in place of this process (same
/// PID, so a service manager keeps it), elsewhere as a new process before this one ends.
pub(crate) fn restart() -> Result<()> {
    let exe = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = std::process::Command::new(&exe).args(&args).exec();
        Err(e.into())
    }
    #[cfg(not(unix))]
    {
        std::process::Command::new(&exe).args(&args).spawn()?;
        Ok(())
    }
}

/// `nix-fleet update`: the latest release now, without the day's wait.
pub(crate) async fn update_now() -> Result<()> {
    let r = update::latest().await?;
    if !update::newer(&r.version, update::current()) {
        println!("nix-fleet {} is up to date (latest release {})", update::current(), r.version);
        return Ok(());
    }
    let exe = update::apply(&r, "nix-fleet").await?;
    println!("nix-fleet {} → {}: {} replaced. A running nix-fleet uses it after a restart.", update::current(), r.version, exe.display());
    Ok(())
}
