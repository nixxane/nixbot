//! The player's own Linux server, reached with the system's `ssh` (built into Windows 10/11,
//! macOS and Linux): NIX Deck's Server window, "Set up server", and Move to VPS / Bring back.
//!
//! - Settings in `<data>/server.json` (host, SSH user, key file, remote folder, control page
//!   port, and per host the player's answer about its gold storage and alert settings:
//!   `reviewed`), written private. Nothing here runs until a host is set.
//! - `ssh` runs with `BatchMode=yes` (keys only, never a password prompt),
//!   `StrictHostKeyChecking=accept-new` (the first key is remembered, a changed one refused) and
//!   a connect timeout. It connects only to the host typed in the Server window.
//! - Data goes over ssh's stdin, never on a command line: the remote command holds only paths
//!   (checked to plain characters and quoted), so no login shows in a process list or a log.
//! - On the server, `nix-fleet call` talks to the running nix-fleet's control page API on
//!   127.0.0.1 with the token from its own data folder: the token never leaves the server.
//!
//! Remote layout (`<folder>`, default `~/nixbot`): `nix-fleet` (the release's Linux build),
//! `data/` (mode 700: accounts.json, profiles, web-token, logs under data/out), and a systemd
//! service `nixbot-fleet` (a user unit, or a system unit when the SSH user is root).

use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// The service's name on the server.
pub const SERVICE: &str = "nixbot-fleet";
/// The control page's port on the server's loopback when none is set.
pub const DEFAULT_PORT: u16 = 8787;
pub const DEFAULT_FOLDER: &str = "~/nixbot";
/// How long ssh may take to connect.
const CONNECT_TIMEOUT_S: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A host name, an address, or a Host alias of the SSH config.
    pub host: String,
    /// Empty: ssh's default (the SSH config's, or this computer's user name).
    pub user: String,
    /// A private key file; empty: ssh's default keys and agent.
    pub key: String,
    /// The folder on the server: `~`, `~/…` or an absolute path.
    pub folder: String,
    /// The control page's port on the server's 127.0.0.1.
    pub port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { host: String::new(), user: String::new(), key: String::new(), folder: DEFAULT_FOLDER.into(), port: DEFAULT_PORT }
    }
}

impl Settings {
    /// Whether a server is set up at all (Move to VPS stays off until then).
    pub fn configured(&self) -> bool {
        !self.host.is_empty()
    }

    /// The settings trimmed and checked; an error says which field is wrong.
    pub fn checked(&self) -> Result<Settings> {
        let s = Settings { host: self.host.trim().into(), user: self.user.trim().into(), key: self.key.trim().into(), folder: self.folder.trim().into(), port: self.port };
        check_host(&s.host)?;
        if !s.user.is_empty() && !valid_user(&s.user) {
            bail!("SSH user: letters, digits, '_', '.' and '-', starting with a letter or '_'");
        }
        if !s.key.is_empty() {
            if s.key.starts_with('-') || s.key.chars().any(char::is_control) {
                bail!("Key file: not a file path");
            }
            if !PathBuf::from(&s.key).is_file() {
                bail!("Key file: {} is not a file on this computer", s.key);
            }
        }
        remote_dir(&s.folder)?;
        if s.port < 1024 {
            bail!("Control page port: 1024 to 65535");
        }
        Ok(s)
    }

    /// How the host is named to the player ("my-vps").
    pub fn name(&self) -> &str {
        &self.host
    }
}

fn check_host(host: &str) -> Result<()> {
    if host.is_empty() {
        bail!("Host: the server's name or address");
    }
    let ok = host.len() <= 253 && !host.starts_with('-') && !host.starts_with('.') && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b));
    if !ok {
        bail!("Host: a name or address (letters, digits, '.', '-', '_', ':' for IPv6); no user@ or port, those have their own fields or go in the SSH config");
    }
    Ok(())
}

fn valid_user(u: &str) -> bool {
    u.len() <= 32 && u.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_') && u.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn settings_path() -> Result<PathBuf> {
    Ok(crate::paths::data_dir().ok_or_else(|| anyhow!("no data folder"))?.join("server.json"))
}

/// server.json, or the defaults (no host) when there is none.
pub fn load() -> Settings {
    settings_path().ok().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()
}

/// Check and save the settings; an empty host turns the feature off.
pub fn save(s: &Settings) -> Result<Settings> {
    let s = if s.host.trim().is_empty() { Settings { host: String::new(), ..s.clone() } } else { s.checked()? };
    if s.host.is_empty() {
        remote_dir(&s.folder)?;
    }
    let path = settings_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // The answers about settings differences (remember) are not the window's: they stay.
    let mut doc = serde_json::to_value(&s)?;
    if let Some(r) = raw_settings().remove("reviewed") {
        doc["reviewed"] = r;
    }
    crate::sys::write_private(&path, serde_json::to_string_pretty(&doc)?.as_bytes()).with_context(|| format!("Cannot save {}", path.display()))?;
    Ok(s)
}

/// A word for a POSIX shell, single-quoted: `it's` → `'it'\''s'`.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The remote folder as a shell word. ssh runs commands in the user's home, so `~/x` is the
/// relative `'x'` and `~` is `.`; an absolute path is quoted as it is. Only plain path
/// characters, no `..`.
pub fn remote_dir(folder: &str) -> Result<String> {
    let f = folder.trim();
    let bad = || anyhow!("Remote folder: ~/name or /absolute/path, with letters, digits, '.', '_', '-' and '/' only");
    if f.is_empty() || f.len() > 200 || !f.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/~".contains(&b)) {
        return Err(bad());
    }
    let rel = if f == "~" || f == "~/" {
        return Ok(".".into());
    } else if let Some(r) = f.strip_prefix("~/") {
        r
    } else if f.starts_with('/') {
        f
    } else {
        return Err(bad());
    };
    if rel.contains('~') || rel.split('/').any(|p| p == "..") || rel.trim_matches('/').is_empty() {
        return Err(bad());
    }
    Ok(sh_quote(rel.trim_end_matches('/')))
}

/// ssh's arguments for running `remote` on the server (the remote command is one argument: the
/// server's shell reads it).
pub fn ssh_args(s: &Settings, remote: &str) -> Vec<String> {
    let mut a: Vec<String> = ["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new", "-o"].iter().map(|x| x.to_string()).collect();
    a.push(format!("ConnectTimeout={CONNECT_TIMEOUT_S}"));
    a.extend(["-o".into(), "ServerAliveInterval=15".into(), "-T".into()]);
    if !s.key.is_empty() {
        a.extend(["-i".into(), s.key.clone(), "-o".into(), "IdentitiesOnly=yes".into()]);
    }
    if !s.user.is_empty() {
        a.extend(["-l".into(), s.user.clone()]);
    }
    a.push(s.host.clone());
    a.push(remote.to_string());
    a
}

/// The remote command that runs nix-fleet's API client: `METHOD path`, the body on stdin. A
/// query (`?id=…&chat=1`: letters, digits, `_`, `-`, `=` and `&`) makes the path a quoted word.
pub fn call_command(s: &Settings, method: &str, path: &str) -> Result<String> {
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let plain = |t: &str, more: &[u8]| t.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b) || more.contains(&b));
    if !matches!(method, "GET" | "POST") || !route.starts_with("/api/") || !plain(route, b"/") || !plain(query, b"=&") || path.ends_with('?') {
        bail!("not an API call: {method} {path}");
    }
    let d = remote_dir(&s.folder)?;
    let path = if query.is_empty() { path.to_string() } else { sh_quote(path) };
    Ok(format!("{d}/nix-fleet call {method} {path} --data {d}/data"))
}

/// The connection test's remote command: what the server is, and the fleet's state there.
pub fn test_command(s: &Settings) -> Result<String> {
    let d = remote_dir(&s.folder)?;
    Ok(format!(
        "echo nixbot-ok; uname -sm; id -un; if [ -x {d}/nix-fleet ]; then {d}/nix-fleet version; else echo 'nix-fleet: not installed yet (Set up server)'; fi; \
         if [ \"$(id -u)\" = 0 ]; then S=\"systemctl\"; else S=\"systemctl --user\"; fi; echo \"service: $($S is-active {SERVICE} 2>/dev/null || true)\""
    ))
}

/// The remote command that runs a script sent on stdin: the shell reads all of it first, so
/// nothing the script runs can read the rest of it as its own input.
pub const SCRIPT_COMMAND: &str = "sh -c \"$(cat)\" nixbot-setup";

/// The setup script (sent on stdin, `SCRIPT_COMMAND`): install or update nix-fleet from the project's
/// release (`version`, or the latest release when None), checked against SHA256SUMS; the data
/// folder (mode 700) with an empty private accounts.json; the service, started or restarted; and
/// a check that the control page answers. Run again, it updates and restarts.
pub fn setup_script(s: &Settings, version: Option<&str>) -> Result<String> {
    let d = remote_dir(&s.folder)?;
    let version = version.unwrap_or("");
    if !version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)) {
        bail!("bad version {version}");
    }
    let base = if version.is_empty() {
        format!("https://github.com/{}/releases/latest/download", crate::update::REPO)
    } else {
        format!("https://github.com/{}/releases/download/v{version}", crate::update::REPO)
    };
    Ok(SETUP.replace("@DIR@", &d).replace("@PORT@", &s.port.to_string()).replace("@BASE@", &sh_quote(&base)).replace("@SERVICE@", SERVICE))
}

const SETUP: &str = r#"set -eu
fail() { echo "nixbot: $*" >&2; exit 3; }
[ "$(uname -s)" = Linux ] || fail "the server must run Linux (it runs $(uname -s))"
case "$(uname -m)" in
  x86_64|amd64) T=x86_64-unknown-linux-gnu ;;
  aarch64|arm64) T=aarch64-unknown-linux-gnu ;;
  *) fail "no nix-fleet build for $(uname -m)" ;;
esac
command -v curl >/dev/null 2>&1 || fail "curl is missing on the server (Debian/Ubuntu: apt install curl)"
command -v sha256sum >/dev/null 2>&1 || fail "sha256sum is missing on the server (coreutils)"
command -v systemctl >/dev/null 2>&1 || fail "no systemd on the server: run nix-fleet by hand (README, Running on a server)"
umask 077
mkdir -p @DIR@/data
D=$(cd @DIR@ && pwd)
chmod 700 "$D/data"
[ -f "$D/data/accounts.json" ] || printf '[]\n' > "$D/data/accounts.json"
chmod 600 "$D/data/accounts.json"
A="nix-fleet-$T"
BASE=@BASE@
TMP="$D/.download"
rm -rf "$TMP"; mkdir -p "$TMP"
echo "downloading $A from $BASE"
curl -fsSL --retry 2 -o "$TMP/SHA256SUMS" "$BASE/SHA256SUMS" || fail "cannot download SHA256SUMS from $BASE"
curl -fsSL --retry 2 -o "$TMP/$A" "$BASE/$A" || fail "cannot download $A from $BASE (no build for this server?)"
WANT=$(awk -v n="$A" '{ f = $2; sub(/^\*/, "", f); if (f == n) { print tolower($1); exit } }' "$TMP/SHA256SUMS")
GOT=$(sha256sum "$TMP/$A" | awk '{ print $1 }')
[ -n "$WANT" ] || fail "SHA256SUMS does not list $A"
[ "$WANT" = "$GOT" ] || fail "$A: SHA-256 $GOT is not the listed $WANT: not used"
chmod 700 "$TMP/$A"
mv -f "$TMP/$A" "$D/nix-fleet"
rm -rf "$TMP"
"$D/nix-fleet" version
if [ "$(id -u)" = 0 ]; then
  UNIT=/etc/systemd/system/@SERVICE@.service; S="systemctl"; WANTED=multi-user.target
else
  export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
  mkdir -p "$HOME/.config/systemd/user"
  UNIT="$HOME/.config/systemd/user/@SERVICE@.service"; S="systemctl --user"; WANTED=default.target
fi
cat > "$UNIT" <<EOF
[Unit]
Description=nixbot fleet (nix-fleet, set up by NIX Deck)
After=network-online.target
Wants=network-online.target

[Service]
ExecStart="$D/nix-fleet" run --data "$D/data" --web 127.0.0.1:@PORT@
Restart=always
RestartSec=10
TimeoutStopSec=90

[Install]
WantedBy=$WANTED
EOF
chmod 644 "$UNIT"
$S daemon-reload
$S enable @SERVICE@.service >/dev/null 2>&1 || fail "cannot enable the service ($S enable @SERVICE@)"
$S restart @SERVICE@.service || fail "the service did not start: $S status @SERVICE@"
if [ "$(id -u)" != 0 ]; then
  if [ "$(loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null || true)" != yes ]; then
    if loginctl enable-linger "$(id -un)" >/dev/null 2>&1; then echo "linger: on (the fleet keeps running after you log out)"
    else echo "NOTE: run 'sudo loginctl enable-linger $(id -un)' on the server, or the fleet stops when you log out and does not start at boot"; fi
  fi
fi
i=0
until [ -s "$D/data/web-token" ] && "$D/nix-fleet" call GET /api/status --data "$D/data" </dev/null >/dev/null 2>&1; do
  i=$((i + 1))
  [ $i -lt 30 ] || fail "the control page does not answer: see '$S status @SERVICE@' on the server"
  sleep 1
done
echo "nixbot-setup-ok $D"
"#;

/// What a remote command did.
#[derive(Debug)]
pub struct Output {
    pub ok: bool,
    /// The remote command's exit code (127: the shell found no such program).
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Run `remote` on the server with `input` on its stdin; at most `wait`, then it is cut.
pub fn run(s: &Settings, remote: &str, input: &[u8], wait: Duration) -> Result<Output> {
    let s = s.checked()?;
    let mut cmd = Command::new("ssh");
    cmd.args(ssh_args(&s, remote)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| anyhow!("cannot run ssh ({e}): install the OpenSSH client (on Windows: Settings → Optional features → OpenSSH Client)"))?;
    let mut stdin = child.stdin.take().context("ssh stdin")?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut out);
            }
            out
        })
    };
    let out = read(child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let until = Instant::now() + wait;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break Some(st);
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = writer.join();
    let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).to_string();
    let Some(status) = status else { bail!("{} did not answer within {} s", s.host, wait.as_secs()) };
    Ok(Output { ok: status.success(), code: status.code(), stdout, stderr })
}

/// ssh's own failure in words (exit 255: it never reached the command).
pub fn explain(s: &Settings, o: &Output) -> String {
    let e = o.stderr.trim();
    let line = e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if e.contains("Permission denied") {
        format!("{} refused the key: add this computer's public key to ~/.ssh/authorized_keys there, or set the key file", s.host)
    } else if e.contains("Could not resolve hostname") {
        format!("Cannot find the host {}", s.host)
    } else if e.contains("timed out") || e.contains("Connection refused") || e.contains("No route to host") {
        format!("Cannot reach {}: {line}", s.host)
    } else if e.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        format!("{}'s host key changed since the last connection: check the server, then remove its line from ~/.ssh/known_hosts", s.host)
    } else if line.is_empty() {
        format!("{}: the command failed", s.host)
    } else {
        line.to_string()
    }
}

/// Why a `nix-fleet call` failed, in words. The program missing is the shell's exit 127 (or no
/// such file); `nix-fleet: not found (404)` is the API's own answer (an older nix-fleet that has
/// no such call), passed on as it is.
pub fn call_failure(s: &Settings, o: &Output) -> String {
    let e = o.stderr.trim();
    if let Some(msg) = e.lines().rev().find_map(|l| l.strip_prefix("nix-fleet: ")) {
        return format!("{}: {msg}", s.host);
    }
    if o.code == Some(127) || e.contains("No such file") {
        return format!("nix-fleet is not installed on {}: Server → Set up server", s.host);
    }
    explain(s, o)
}

/// Run an API call of the server's nix-fleet (`nix-fleet call`) with `body` on stdin: its JSON
/// answer, or an error that says why (unreachable, not set up, refused).
pub fn call(s: &Settings, method: &str, path: &str, body: &[u8], wait: Duration) -> Result<serde_json::Value> {
    let o = run(s, &call_command(s, method, path)?, body, wait)?;
    if !o.ok {
        bail!("{}", call_failure(s, &o));
    }
    serde_json::from_str(o.stdout.trim()).with_context(|| format!("{} answered something that is not JSON", s.host))
}

// ───────────────────── characters on the server, shown in the deck ─────────────────────

/// The fields of a snapshot row (fleet.rs Fleet::snapshot) that NIX Deck shows for a running
/// character: on the row of a character that runs on the server they come from the server.
const LIVE_FIELDS: [&str; 13] = ["me", "party", "bot", "stats", "deaths", "pingMs", "uptimeS", "reconnects", "chatUnread", "chatUnreadGm", "monsters", "bagItems", "error"];

/// A character on the player's server as the deck shows its own: its row in this deck's
/// snapshot gets the server's live fields (nix-fleet's `/api/status` `view`, and for the selected
/// one its `/api/status?detail=` detail: the bot's events and the monsters in view), so every tab,
/// the bars and the map read it as they read a local character. What the row still held from its
/// last session here goes first, so nothing old shows as the server's. The row stays
/// `running: false` (nothing here runs it, so no local action reaches it) and gets `vps`: the
/// server's own words (phase, gold per hour, gold storage, the last event), whether it runs and
/// is in the world there, and whether the answer had the detail (`detail`) and the view (`full`).
///
/// `stale`: the last answer is old (the server did not answer the last poll, or none came for a
/// while). The row still shows it, but says so (`vps.stale`) and does not count as running or in
/// the world there: nothing old reads as live.
///
/// A server whose nix-fleet sends no `view` (0.1.0) still fills what its status has: name,
/// level, gold, HP, region, the bot's state and last event, and the stats. Rows on another host
/// than `host`, and rows running here, are left alone; a row the server did not list gets no `vps`.
pub fn merge_status(snapshot: &mut serde_json::Value, host: &str, status: &serde_json::Value, detail: &serde_json::Value, stale: bool) {
    use serde_json::json;
    let Some(rows) = snapshot["accounts"].as_array_mut() else { return };
    for row in rows.iter_mut() {
        if row["remote"].as_str() != Some(host) || row["running"] == true {
            continue;
        }
        if let Some(o) = row.as_object_mut() {
            for k in LIVE_FIELDS {
                o.remove(k);
            }
        }
        let Some(id) = row["id"].as_str().map(String::from) else { continue };
        let Some(v) = status["accounts"].as_array().into_iter().flatten().find(|r| r["id"].as_str() == Some(&id)) else { continue };
        let full = v["view"].is_object();
        let mut live = if full {
            v["view"].clone()
        } else {
            // An older nix-fleet: what its status row carries, in the snapshot's shape.
            let phase = v["phase"].as_str().unwrap_or("");
            let running = !["", "failed", "waiting to start", "stopped", "ended"].contains(&phase);
            json!({
                "running": running, "phase": if running && v["level"].is_number() { "world" } else { "" },
                "me": if v["character"].is_string() && v["level"].is_number() { json!({ "name": v["character"], "level": v["level"], "gold": v["gold"], "hp": v["hp"], "region": v["region"] }) } else { json!(null) },
                "bot": { "status": v["bot"], "lastEventAgeS": v["lastEventAgeS"], "events": v["lastEvent"].as_str().map(|e| vec![e]).unwrap_or_default() },
                "stats": v["stats"], "deaths": v["deaths"], "pingMs": v["pingMs"], "uptimeS": v["uptimeS"], "reconnects": v["reconnects"], "error": v["error"],
            })
        };
        let detailed = detail["id"].as_str() == Some(&id) && detail["row"].is_object();
        if detailed {
            for (k, x) in detail["row"].as_object().into_iter().flatten() {
                live[k.as_str()] = x.clone();
            }
        }
        for k in LIVE_FIELDS {
            if let Some(x) = live.get(k).filter(|x| !x.is_null()) {
                row[k] = x.clone();
            }
        }
        let running = live["running"] == true && !stale;
        row["vps"] = json!({
            "phase": v["phase"], "goldPerHour": v["goldPerHour"], "goldStorage": v["goldStorage"], "lastEvent": v["lastEvent"], "lastEventAgeS": v["lastEventAgeS"],
            "running": running, "inWorld": running && live["phase"] == "world", "detail": detailed, "full": full, "stale": stale,
        });
    }
}

/// The deck's Storage tab with the server's characters: their rows (and character entries) from
/// the server's `/api/stock` in place of the copies this deck kept when they moved, marked with
/// `remote: host`. `names` are the characters on the server.
pub fn merge_stock(local: &serde_json::Value, server: &serde_json::Value, names: &[String], host: &str) -> serde_json::Value {
    use serde_json::{json, Value};
    let away = |v: &Value| v["character"].as_str().is_some_and(|c| names.iter().any(|n| n == c));
    let mark = |v: &Value| {
        let mut v = v.clone();
        v["remote"] = json!(host);
        v
    };
    let pick = |key: &str| -> Vec<Value> {
        let mine = local[key].as_array().into_iter().flatten().filter(|v| !away(v)).cloned();
        let theirs = server[key].as_array().into_iter().flatten().filter(|v| away(v)).map(mark);
        mine.chain(theirs).collect()
    };
    json!({ "rows": pick("rows"), "characters": pick("characters") })
}

// ───────────────────── the deck's settings and the server's ─────────────────────
//
// Gold storage and alert settings are set in this deck. While characters run on the server the
// deck compares its own with the server's (the server's `/api/status?view=1`: `goldStorage.settings`
// and `alertSettings`, the same as `GET /api/gold-storage` and `GET /api/alert-settings`) and,
// when they differ, asks the player before sending anything, naming the host and each difference.
// A status poll only notices a difference; it never sends. What is sent is merged field by field,
// so the server keeps what this deck did not set: its webhook when this deck has none, the alert
// kinds this deck does not show, the gold storage fields this deck does not know.

/// The most the server's control page takes in one settings call (nix-fleet web.rs BODY_LIMIT).
pub const SETTINGS_BODY_LIMIT: usize = 4 * 1024;

/// One difference between this deck's settings and the server's, in words ("trigger 1,000,000,000 → 500,000,000").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// "gold" or "alerts".
    pub kind: &'static str,
    /// The setting: a gold storage field, "webhook", "off:<alert kind>", or a watchdog field.
    pub field: String,
    pub words: String,
}

/// 1000000000 → "1,000,000,000".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn shown(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => "(not set)".into(),
        serde_json::Value::String(s) if s.trim().is_empty() => "(empty)".into(),
        serde_json::Value::String(s) => s.trim().to_string(),
        other => other.to_string(),
    }
}

/// A gold storage value as the dialog names it.
fn gold_word(field: &str, v: &serde_json::Value) -> String {
    let text = v.as_str().map(str::trim).filter(|s| !s.is_empty());
    match field {
        "storage" if v.is_string() || v.is_null() => text.unwrap_or("off").to_string(),
        "allow" if v.is_string() || v.is_null() => text.unwrap_or("any of its characters").to_string(),
        "trigger" | "keep" if v.is_u64() => grouped(v.as_u64().unwrap_or(0)),
        _ => shown(v),
    }
}

/// The differences between this deck's gold storage settings (exchange::settings_json) and the
/// server's (its gold-storage.json whole): every field this deck has; a field only the server
/// has is the server's business. The dialog's own `characters` and `warning` are not settings.
pub fn gold_changes(local: &serde_json::Value, server: &serde_json::Value) -> Vec<Change> {
    let rank = |k: &str| ["storage", "trigger", "keep", "allow"].iter().position(|x| *x == k).unwrap_or(9);
    let mut out: Vec<Change> = local
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !matches!(k.as_str(), "characters" | "warning"))
        .filter(|(k, v)| &server[k.as_str()] != *v)
        .map(|(k, v)| {
            let label = match k.as_str() {
                "keep" => "kept",
                "allow" => "allow list",
                other => other,
            };
            Change { kind: "gold", field: k.clone(), words: format!("{label} {} → {}", gold_word(k, &server[k.as_str()]), gold_word(k, v)) }
        })
        .collect();
    out.sort_by_key(|c| rank(&c.field));
    out
}

/// What the deck sends to the server's `POST /api/gold-storage`: the server's settings with this
/// deck's fields over them, so a field only the server has stays as it is.
pub fn gold_body(local: &serde_json::Value, server: &serde_json::Value) -> serde_json::Value {
    let mut doc = server.as_object().cloned().unwrap_or_default();
    for (k, v) in local.as_object().into_iter().flatten() {
        doc.insert(k.clone(), v.clone());
    }
    doc.remove("characters");
    doc.remove("warning");
    serde_json::Value::Object(doc)
}

/// Whether the storage character (this deck's setting) can be the server's: it must run there,
/// in the same nix-fleet as the depositors. `rows`: the server's status rows (its characters);
/// `here`: this deck's characters that run on this PC. Gold storage off is always fine.
pub fn storage_check(storage: &str, host: &str, rows: &serde_json::Value, here: &[String]) -> Result<(), String> {
    let name = storage.trim();
    if name.is_empty() {
        return Ok(());
    }
    let is = |v: &serde_json::Value| v.as_str().is_some_and(|n| n.trim().eq_ignore_ascii_case(name));
    if rows.as_array().into_iter().flatten().any(|r| is(&r["character"]) || is(&r["label"])) {
        return Ok(());
    }
    if here.iter().any(|n| n.trim().eq_ignore_ascii_case(name)) {
        return Err(format!("{name}, the storage character, runs on this PC, not on {host}: gold storage stays as {host} has it"));
    }
    Err(format!("{name}, the storage character, is not one of {host}'s characters: gold storage stays as {host} has it"))
}

/// The alert settings as the deck and the server compare them (Fleet::alert_settings without the
/// webhook): the kinds this build shows that are off, the watchdog, and a short hash of the
/// webhook so it is never sent back.
pub fn alert_view(a: &serde_json::Value) -> serde_json::Value {
    use sha2::{Digest, Sha256};
    let webhook = a["webhook"].as_str().unwrap_or("").trim();
    let hash = if webhook.is_empty() { String::new() } else { Sha256::digest(webhook.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect() };
    let mut off: Vec<u64> = a["off"].as_array().into_iter().flatten().filter_map(|k| k.as_u64()).filter(|k| crate::alerts::KINDS.iter().any(|(s, _)| u64::from(*s) == *k)).collect();
    off.sort_unstable();
    off.dedup();
    let mut kinds: Vec<u64> = crate::alerts::KINDS.iter().map(|(k, _)| u64::from(*k)).collect();
    kinds.sort_unstable();
    serde_json::json!({
        "webhookHash": hash, "off": off, "kinds": kinds,
        "watchdogOn": a["watchdogOn"], "watchdogMinutes": a["watchdogMinutes"], "watchdogAction": a["watchdogAction"],
    })
}

fn ids(v: &serde_json::Value, k: &str) -> Vec<u64> {
    v[k].as_array().into_iter().flatten().filter_map(|x| x.as_u64()).collect()
}

/// The differences between this deck's alert settings and the server's (both alert_view). An
/// empty webhook here means "leave the server's as it is", never "remove it". The kinds off are
/// compared only for the kinds both know (a deck and a server of different versions show
/// different kinds, and each keeps the setting of a kind it does not show).
pub fn alert_changes(local: &serde_json::Value, server: &serde_json::Value) -> Vec<Change> {
    let mut out = vec![];
    let change = |field: String, words: String| Change { kind: "alerts", field, words };
    let (mine, theirs) = (local["webhookHash"].as_str().unwrap_or(""), server["webhookHash"].as_str().unwrap_or(""));
    if !mine.is_empty() && mine != theirs {
        let words = if theirs.is_empty() { "Discord webhook: none → this deck's" } else { "Discord webhook: the server's → this deck's" };
        out.push(change("webhook".into(), words.into()));
    }
    let my_kinds = ids(local, "kinds");
    let their_kinds = if server["kinds"].is_array() { ids(server, "kinds") } else { my_kinds.clone() };
    let (my_off, their_off) = (ids(local, "off"), ids(server, "off"));
    let on_off = |off: bool| if off { "off" } else { "on" };
    for k in my_kinds.iter().filter(|k| their_kinds.contains(k)) {
        let (a, b) = (my_off.contains(k), their_off.contains(k));
        if a != b {
            let text = crate::alerts::KINDS.iter().find(|(x, _)| u64::from(*x) == *k).map_or_else(|| format!("kind {k}"), |(_, t)| t.to_string());
            out.push(change(format!("off:{k}"), format!("alert \"{text}\" {} → {}", on_off(b), on_off(a))));
        }
    }
    let watchdog = |v: &serde_json::Value, field: &str| -> String {
        match (field, v) {
            ("watchdogOn", serde_json::Value::Bool(b)) => on_off(!b).to_string(),
            ("watchdogMinutes", v) if v.is_u64() => format!("{} min", v.as_u64().unwrap_or(0)),
            ("watchdogAction", v) if v.is_u64() => ["only tell", "turn hunting off and on", "restart the account"].get(v.as_u64().unwrap_or(9) as usize).map_or_else(|| shown(v), |s| s.to_string()),
            _ => shown(v),
        }
    };
    for (field, label) in [("watchdogOn", "watchdog"), ("watchdogMinutes", "watchdog after"), ("watchdogAction", "watchdog then")] {
        if !local[field].is_null() && local[field] != server[field] {
            out.push(change(field.into(), format!("{label} {} → {}", watchdog(&server[field], field), watchdog(&local[field], field))));
        }
    }
    out
}

/// What the deck sends to the server's `POST /api/alert-settings` (Fleet::save_alert_settings
/// changes only the fields given): only the settings that differ. The webhook only when this
/// deck has one (in full: it travels over ssh's stdin); the kinds off as this deck has them for
/// the kinds it shows, as the server has them for the others. Telegram stays the server's own.
pub fn alert_patch(local: &serde_json::Value, server: &serde_json::Value) -> serde_json::Value {
    let mine = alert_view(local);
    let changes = alert_changes(&mine, server);
    let mut patch = serde_json::Map::new();
    if changes.iter().any(|c| c.field == "webhook") {
        patch.insert("webhook".into(), serde_json::json!(local["webhook"].as_str().unwrap_or("").trim()));
    }
    if changes.iter().any(|c| c.field.starts_with("off:")) {
        let my_kinds = ids(&mine, "kinds");
        let mut off: Vec<u64> = ids(&mine, "off");
        off.extend(ids(server, "off").into_iter().filter(|k| !my_kinds.contains(k)));
        off.sort_unstable();
        off.dedup();
        patch.insert("off".into(), serde_json::json!(off));
    }
    for c in changes.iter().filter(|c| c.field.starts_with("watchdog")) {
        patch.insert(c.field.clone(), local[c.field.as_str()].clone());
    }
    serde_json::Value::Object(patch)
}

/// This deck's settings beside the server's: what differs and can be sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub host: String,
    /// What "Send mine" would change on the server.
    pub changes: Vec<Change>,
    /// Why gold storage is not offered (its storage character is not on the server).
    pub storage_note: Option<String>,
    /// The server's own gold storage warning (its storage character does not run there).
    pub warning: Option<String>,
    /// The server's nix-fleet is too old to compare (no settings in its status).
    pub too_old: bool,
    /// The differences in short (with the webhooks' hashes): a choice is remembered for these.
    pub fingerprint: String,
}

impl Review {
    pub fn gold(&self) -> bool {
        self.changes.iter().any(|c| c.kind == "gold")
    }
    pub fn alerts(&self) -> bool {
        self.changes.iter().any(|c| c.kind == "alerts")
    }
    /// "my-vps: storage 9910 → Keeper, trigger 1,000,000,000 → 500,000,000".
    pub fn words(&self) -> String {
        format!("{}: {}", self.host, self.changes.iter().map(|c| c.words.as_str()).collect::<Vec<_>>().join(", "))
    }
}

/// Compare this deck's gold storage settings (exchange::settings_json) and alert settings
/// (Fleet::alert_settings, the webhook included) with the server's `/api/status?view=1` answer.
/// `here`: this deck's characters that run on this PC.
pub fn review(host: &str, local_gold: &serde_json::Value, local_alerts: &serde_json::Value, status: &serde_json::Value, here: &[String]) -> Review {
    use sha2::{Digest, Sha256};
    let gs = &status["goldStorage"]["settings"];
    let av = &status["alertSettings"];
    let warning = status["goldStorage"]["warning"].as_str().filter(|w| !w.is_empty()).map(String::from);
    if !gs.is_object() || !av.is_object() {
        return Review { host: host.into(), too_old: true, warning, ..Review::default() };
    }
    let mut changes = gold_changes(local_gold, gs);
    let mut storage_note = None;
    if !changes.is_empty() {
        if let Err(why) = storage_check(local_gold["storage"].as_str().unwrap_or(""), host, &status["accounts"], here) {
            storage_note = Some(why);
            changes.clear();
        }
    }
    let mine = alert_view(local_alerts);
    changes.extend(alert_changes(&mine, av));
    let print = serde_json::json!({ "host": host, "changes": changes, "mine": mine["webhookHash"], "theirs": av["webhookHash"] }).to_string();
    let fingerprint = Sha256::digest(print.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect();
    Review { host: host.into(), changes, storage_note, warning, too_old: false, fingerprint }
}

/// The player's answer for one host, kept in server.json (`reviewed`): "keep" (the server's
/// settings stay) or "send", for the differences with this fingerprint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewed {
    pub fingerprint: String,
    pub choice: String,
}

fn raw_settings() -> serde_json::Map<String, serde_json::Value> {
    settings_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// The answer remembered for this host, if any.
pub fn reviewed(host: &str) -> Option<Reviewed> {
    raw_settings().get("reviewed").and_then(|r| r.get(host)).and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Remember the player's answer for this host's differences.
pub fn remember(host: &str, fingerprint: &str, choice: &str) -> Result<()> {
    let mut doc = raw_settings();
    let reviewed = doc.entry("reviewed").or_insert_with(|| serde_json::json!({}));
    if !reviewed.is_object() {
        *reviewed = serde_json::json!({});
    }
    reviewed[host] = serde_json::json!(Reviewed { fingerprint: fingerprint.into(), choice: choice.into() });
    let path = settings_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::sys::write_private(&path, serde_json::to_string_pretty(&doc)?.as_bytes()).with_context(|| format!("Cannot save {}", path.display()))
}

/// Whether to ask the player about these differences: there are some, and they did not keep
/// the server's for exactly these.
pub fn should_ask(r: &Review, remembered: Option<&Reviewed>) -> bool {
    !r.changes.is_empty() && !remembered.is_some_and(|m| m.choice == "keep" && m.fingerprint == r.fingerprint)
}

/// What a status poll shows (it never sends): a quiet note, with a Review button when there are
/// differences to decide on. None when there is nothing to say.
pub fn poll_note(r: &Review, remembered: Option<&Reviewed>) -> Option<serde_json::Value> {
    let host = &r.host;
    if r.too_old {
        return Some(serde_json::json!({ "text": format!("Update nix-fleet on {host} (Server → Set up server) to compare its gold storage and alert settings with this deck's."), "review": false }));
    }
    if should_ask(r, remembered) {
        let what = match (r.gold(), r.alerts()) {
            (true, true) => "gold storage and alert settings differ",
            (true, false) => "gold storage settings differ",
            _ => "alert settings differ",
        };
        return Some(serde_json::json!({ "text": format!("{host}'s {what} from this deck's."), "review": true }));
    }
    r.warning.as_ref().map(|w| serde_json::json!({ "text": format!("{host}: {w}"), "review": false }))
}

/// A body for a settings call, refused here when the server's control page would refuse it as
/// too large (only a long allow list makes it so).
pub fn settings_body(host: &str, body: &serde_json::Value) -> Result<Vec<u8>, String> {
    let bytes = body.to_string().into_bytes();
    if bytes.len() > SETTINGS_BODY_LIMIT {
        return Err(push_hint(host, "too large (413)"));
    }
    Ok(bytes)
}

/// Why the settings could not be sent, for the player. Nothing is sent again by itself: the
/// note stays until the player reviews the differences again.
pub fn push_hint(host: &str, why: &str) -> String {
    if why.contains("(404)") {
        format!("Nothing was sent: the nix-fleet on {host} is too old for these settings. Update it (Server → Set up server).")
    } else if why.contains("(413)") {
        format!("Nothing was sent: too large for {host} (the gold storage allow list is too long). Shorten it under Gold storage.")
    } else if why.contains("(400)") {
        format!("{host} refused them: {why}")
    } else {
        format!("{host} could not be reached, nothing was sent ({why}). Review again once it answers.")
    }
}
