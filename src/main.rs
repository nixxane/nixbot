//! nix-native: native sessions for NIX Deck's saved accounts, with memory measured.
//!
//!   nix-native --account <label> [--account <label> ...] [--seconds 180]
//!   nix-native --all [--seconds 300]
//!   (or NIXDECK_TEST_ID / NIXDECK_TEST_PASSWORD / NIXDECK_TEST_CHARACTER for one ad-hoc login)
//!
//! Read-only without --hunt or --town-now: logs in, enters the world, keeps the connection healthy and
//! decodes the world, and sends no gameplay commands. Entering a character that is already in the world elsewhere
//! (a NIX Deck window or headless) takes it over: the other session gets BYE 6.
//! Writes out/probe.json.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use nix_native::{
    client::{self, Live, Login},
    sys,
};
use serde_json::{json, Value};

fn saved_accounts() -> Result<Vec<Value>> {
    let path = PathBuf::from(std::env::var("LOCALAPPDATA")?).join("NixDeck").join("accounts.json");
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    Ok(serde_json::from_str::<Vec<Value>>(text.trim_start_matches('\u{feff}'))?)
}

fn login_for(a: &Value, api: &str) -> Result<Login> {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let (Some(l), Some(p)) = (a["LoginProtected"].as_str(), a["PasswordProtected"].as_str()) else {
        bail!("{} has no saved login", s("Label"));
    };
    Ok(Login {
        label: s("Label"),
        api: api.to_string(),
        id: sys::unprotect(l)?,
        password: sys::unprotect(p)?,
        server: s("Server"),
        character: s("Character"),
        hunt: false,
        town_now: false,
        stop: None,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let api = opt("--api").unwrap_or_else(|| "https://opensro.online/api".into());
    let seconds: u64 = opt("--seconds").and_then(|s| s.parse().ok()).unwrap_or(180);
    let wanted: Vec<String> =
        args.windows(2).filter(|w| w[0] == "--account").map(|w| w[1].to_lowercase()).collect();

    let mut logins = vec![];
    if let (Ok(id), Ok(password)) = (std::env::var("NIXDECK_TEST_ID"), std::env::var("NIXDECK_TEST_PASSWORD")) {
        logins.push(Login {
            label: "env".into(),
            api: api.clone(),
            id,
            password,
            server: std::env::var("NIXDECK_TEST_SERVER").unwrap_or_default(),
            character: std::env::var("NIXDECK_TEST_CHARACTER").unwrap_or_default(),
            hunt: false,
        town_now: false,
        stop: None,
        });
    } else {
        let all = args.iter().any(|a| a == "--all");
        for a in saved_accounts()? {
            let label = a["Label"].as_str().unwrap_or("").to_lowercase();
            if all || wanted.contains(&label) {
                match login_for(&a, &api) {
                    Ok(l) => logins.push(l),
                    Err(e) => eprintln!("skip: {e:#}"),
                }
            }
        }
    }
    let town_now = args.iter().any(|a| a == "--town-now");
    let hunt = town_now || args.iter().any(|a| a == "--hunt");
    for l in &mut logins {
        l.hunt = hunt;
        l.town_now = town_now;
    }
    if logins.is_empty() {
        bail!("no accounts: pass --account <label> (NIX Deck's account label), --all, or NIXDECK_TEST_ID/PASSWORD");
    }

    let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
    let base_mem = sys::memory();
    let started = Instant::now();
    println!("process before sessions: working set {} MB, private {} MB", base_mem.0, base_mem.1);

    let mut lives = vec![];
    for (i, login) in logins.into_iter().enumerate() {
        let live: client::Shared = Arc::new(Mutex::new(Live::default()));
        lives.push((login.label.clone(), live.clone()));
        let http = http.clone();
        // The login limiter allows a burst of 10 per IP, then one per 6 s.
        let delay = if i < 8 { i as u64 } else { 8 + (i as u64 - 8) * 7 };
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let _ = client::run(login, live, http).await;
        });
    }

    let mut timeline = vec![];
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    tick.tick().await;
    while started.elapsed().as_secs() < seconds {
        tokio::select! {
            _ = tick.tick() => {}
            _ = tokio::signal::ctrl_c() => { println!("stopped"); break; }
        }
        let mem = sys::memory();
        let mut in_world = 0;
        println!("── {}s  working set {} MB  private {} MB", started.elapsed().as_secs(), mem.0, mem.1);
        for (label, live) in &lives {
            let l = live.lock().unwrap();
            if l.phase == "world" {
                in_world += 1;
            }
            match (&l.world, &l.error) {
                (_, Some(e)) => println!("  {label:14} {}: {e}", l.phase),
                (Some(w), _) => {
                    let me = &w["me"];
                    println!(
                        "  {label:14} {} lv{} hp {} mp {} gold {} @{} ({},{}) | ents {} | near {} | bag {} | frames {} errs {} | ping {:?}ms",
                        me["name"].as_str().unwrap_or(""), me["level"], me["hp"].as_str().unwrap_or(""), me["mp"].as_str().unwrap_or(""),
                        me["gold"], me["region"], me["x"], me["z"], w["entities"], w["nearestMonsters"].as_array().map(|a| a.len()).unwrap_or(0),
                        w["bagItems"], w["frames"], w["decodeErrors"], l.ping_ms
                    );
                    if let Some(b) = w.get("bot") {
                        println!("  {:14} bot: {} | {}", "", b["status"].as_str().unwrap_or(""), b["events"].as_array().and_then(|e| e.last()).and_then(|e| e.as_str()).unwrap_or(""));
                    }
                }
                _ => println!("  {label:14} {}", l.phase),
            }
        }
        timeline.push(json!({ "s": started.elapsed().as_secs(), "inWorld": in_world, "workingSetMB": mem.0, "privateMB": mem.1 }));
        write_report(&lives, base_mem, &timeline, started)?;
    }
    let (in_world, per, mem) = write_report(&lives, base_mem, &timeline, started)?;
    println!(
        "
{in_world} in world · private {} MB (was {} before sessions) · ≈{} MB private per character · out/probe.json",
        mem.1,
        base_mem.1,
        per.map(|p| p.to_string()).unwrap_or("-".into())
    );
    Ok(())
}

fn write_report(
    lives: &[(String, client::Shared)],
    base_mem: (f64, f64),
    timeline: &[Value],
    started: Instant,
) -> Result<(usize, Option<f64>, (f64, f64))> {
    let mem = sys::memory();
    let in_world = lives.iter().filter(|(_, l)| l.lock().unwrap().phase == "world").count();
    let per = if in_world > 0 { Some(((mem.1 - base_mem.1) / in_world as f64 * 10.0).round() / 10.0) } else { None };
    let sessions: Vec<Value> = lives
        .iter()
        .map(|(label, l)| {
            let l = l.lock().unwrap();
            json!({ "account": label, "phase": l.phase, "error": l.error, "bye": l.bye, "pingMs": l.ping_ms.map(|p| p as u64),
                    "streamPos": l.stream_pos, "secondsInWorld": l.in_world_at.map(|t| t.elapsed().as_secs()), "world": l.world })
        })
        .collect();
    let report = json!({
        "seconds": started.elapsed().as_secs(), "inWorld": in_world,
        "memory": { "beforeSessions": { "workingSetMB": base_mem.0, "privateMB": base_mem.1 },
                    "end": { "workingSetMB": mem.0, "privateMB": mem.1 }, "privatePerCharacterMB": per },
        "timeline": timeline, "sessions": sessions,
    });
    let out = nix_native::paths::out_dir();
    std::fs::create_dir_all(&out)?;
    std::fs::write(out.join("probe.json"), serde_json::to_string_pretty(&report)?)?;
    Ok((in_world, per, mem))
}
