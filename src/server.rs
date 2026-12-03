//! The player's own Linux server, reached with the system's `ssh` (built into Windows 10/11,
//! macOS and Linux): NIX Deck's Server window, "Set up server", and Move to VPS / Bring back.
//!
//! - Settings in `<data>/server.json` (host, SSH user, key file, remote folder, control page
//!   port), written private. Nothing here runs until a host is set.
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
    crate::sys::write_private(&path, serde_json::to_string_pretty(&s)?.as_bytes()).with_context(|| format!("Cannot save {}", path.display()))?;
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

/// The remote command that runs nix-fleet's API client: `METHOD path`, the body on stdin.
pub fn call_command(s: &Settings, method: &str, path: &str) -> Result<String> {
    if !matches!(method, "GET" | "POST") || !path.starts_with("/api/") || !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b)) {
        bail!("not an API call: {method} {path}");
    }
    let d = remote_dir(&s.folder)?;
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
    Ok(Output { ok: status.success(), stdout, stderr })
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

/// Run an API call of the server's nix-fleet (`nix-fleet call`) with `body` on stdin: its JSON
/// answer, or an error that says why (unreachable, not set up, refused).
pub fn call(s: &Settings, method: &str, path: &str, body: &[u8], wait: Duration) -> Result<serde_json::Value> {
    let o = run(s, &call_command(s, method, path)?, body, wait)?;
    if !o.ok {
        let e = o.stderr.trim();
        if e.contains("nix-fleet: not found") || e.contains("No such file") {
            bail!("nix-fleet is not installed on {}: Server → Set up server", s.host);
        }
        if let Some(msg) = e.lines().rev().find_map(|l| l.strip_prefix("nix-fleet: ")) {
            bail!("{}: {msg}", s.host);
        }
        bail!("{}", explain(s, &o));
    }
    serde_json::from_str(o.stdout.trim()).with_context(|| format!("{} answered something that is not JSON", s.host))
}
