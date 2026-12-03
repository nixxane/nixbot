//! The player's server (src/server.rs): settings checks, quoting and the ssh command lines. No
//! test runs ssh or contacts a host; the settings file goes to a temporary data folder.

use nix_native::server::{self, Settings};

fn settings(host: &str, folder: &str) -> Settings {
    Settings { host: host.into(), folder: folder.into(), ..Settings::default() }
}

#[test]
fn shell_quoting() {
    assert_eq!(server::sh_quote("abc"), "'abc'");
    assert_eq!(server::sh_quote("it's"), r"'it'\''s'");
    assert_eq!(server::sh_quote("$(rm -rf ~); `x`"), "'$(rm -rf ~); `x`'");
    assert_eq!(server::sh_quote(""), "''");
}

#[test]
fn remote_folders() {
    assert_eq!(server::remote_dir("~/nixbot").unwrap(), "'nixbot'");
    assert_eq!(server::remote_dir("~/bots/nix-1.0/").unwrap(), "'bots/nix-1.0'");
    assert_eq!(server::remote_dir("~").unwrap(), ".");
    assert_eq!(server::remote_dir("/opt/nixbot").unwrap(), "'/opt/nixbot'");
    assert_eq!(server::remote_dir("~/").unwrap(), ".", "~/ is the home");
    for bad in ["", "nixbot", "/", "~/../etc", "/opt/../root", "~/a b", "~/a;rm", "~/$(id)", "~/a'b", "~user/x", "~/x/~", "/opt/nix\nbot", "C:\\nix"] {
        assert!(server::remote_dir(bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn settings_checks() {
    assert!(settings("my-vps.example.test", "~/nixbot").checked().is_ok());
    assert!(settings("192.0.2.10", "~/nixbot").checked().is_ok());
    assert!(settings("2001:db8::1", "/srv/nix").checked().is_ok());
    let trimmed = Settings { host: "  vps-a  ".into(), user: " deploy ".into(), ..Settings::default() }.checked().unwrap();
    assert_eq!((trimmed.host.as_str(), trimmed.user.as_str()), ("vps-a", "deploy"));
    for host in ["", "-oProxyCommand=x", "user@host", "host name", "host;id", ".hidden", "h\nx"] {
        assert!(settings(host, "~/nixbot").checked().is_err(), "host {host:?} must be refused");
    }
    for user in ["-l", "a b", "root;id", "1abc", "x$y"] {
        let s = Settings { user: user.into(), ..settings("vps", "~/nixbot") };
        assert!(s.checked().is_err(), "user {user:?} must be refused");
    }
    let key = Settings { key: "-oProxyCommand=x".into(), ..settings("vps", "~/nixbot") };
    assert!(key.checked().is_err());
    let missing = Settings { key: "no-such-key-file.test".into(), ..settings("vps", "~/nixbot") };
    assert!(missing.checked().unwrap_err().to_string().contains("not a file"));
    let low = Settings { port: 80, ..settings("vps", "~/nixbot") };
    assert!(low.checked().is_err());
    assert!(!Settings::default().configured());
}

#[test]
fn ssh_command_lines() {
    let s = Settings { user: "deploy".into(), ..settings("vps-a", "~/nixbot") };
    let a = server::ssh_args(&s, "echo hi");
    let joined = a.join(" ");
    assert!(joined.contains("-o BatchMode=yes") && joined.contains("-o StrictHostKeyChecking=accept-new") && joined.contains("ConnectTimeout="), "{joined}");
    assert!(!a.iter().any(|x| x == "-i"), "no key option without a key file: {joined}");
    let host_at = a.iter().position(|x| x == "vps-a").unwrap();
    assert_eq!(a[host_at - 2..host_at], ["-l".to_string(), "deploy".to_string()]);
    assert_eq!(a.last().unwrap(), "echo hi", "the remote command is one argument after the host");
    assert_eq!(host_at, a.len() - 2);

    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data");
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join(format!("key-{}", std::process::id()));
    std::fs::write(&key, "not a real key").unwrap();
    let k = Settings { key: key.to_string_lossy().into(), ..settings("vps-a", "~/nixbot") };
    let a = server::ssh_args(&k.checked().unwrap(), "true");
    let i = a.iter().position(|x| x == "-i").unwrap();
    assert_eq!(a[i + 1], key.to_string_lossy());
    assert!(a.join(" ").contains("IdentitiesOnly=yes"));
    let _ = std::fs::remove_file(&key);

    // The API call: paths only, quoted; never a body, token or login on the command line.
    let c = server::call_command(&s, "POST", "/api/accounts").unwrap();
    assert_eq!(c, "'nixbot'/nix-fleet call POST /api/accounts --data 'nixbot'/data");
    let abs = server::call_command(&settings("vps", "/opt/nix-bot"), "GET", "/api/status").unwrap();
    assert_eq!(abs, "'/opt/nix-bot'/nix-fleet call GET /api/status --data '/opt/nix-bot'/data");
    assert!(server::call_command(&s, "DELETE", "/api/accounts").is_err());
    assert!(server::call_command(&s, "GET", "/api/x;id").is_err());
    assert!(server::call_command(&s, "GET", "/etc/passwd").is_err());

    let t = server::test_command(&s).unwrap();
    assert!(t.starts_with("echo nixbot-ok") && t.contains("'nixbot'/nix-fleet version") && t.contains(server::SERVICE), "{t}");
}

#[test]
fn setup_script() {
    let s = Settings { port: 9123, ..settings("vps", "~/nixbot") };
    let v = server::setup_script(&s, Some("1.2.3")).unwrap();
    assert!(v.contains("BASE='https://github.com/nixxane/nixbot/releases/download/v1.2.3'"), "the app's own version");
    assert!(v.contains("mkdir -p 'nixbot'/data") && v.contains("D=$(cd 'nixbot' && pwd)"));
    assert!(v.contains("chmod 700 \"$D/data\"") && v.contains("chmod 600 \"$D/data/accounts.json\""), "a private data folder");
    assert!(v.contains("sha256sum") && v.contains("SHA256SUMS") && v.contains("not used"), "checked against SHA256SUMS");
    assert!(v.contains("--web 127.0.0.1:9123"), "the control page on the server's loopback only");
    assert!(v.contains("systemctl --user") && v.contains("/etc/systemd/system/nixbot-fleet.service") && v.contains("enable-linger"));
    assert!(v.contains("Restart=always") && v.contains("restart nixbot-fleet.service"), "run again: update and restart");
    assert!(!v.contains('@'), "every placeholder is filled");
    let latest = server::setup_script(&s, None).unwrap();
    assert!(latest.contains("/releases/latest/download'"));
    assert!(server::setup_script(&s, Some("1.0;id")).is_err());
    assert!(server::SCRIPT_COMMAND.starts_with("sh -c \"$(cat)\""), "the script is read whole before it runs");
}

#[test]
fn settings_file() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("server-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the only test in this binary that reads or sets the environment.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
    assert!(!server::load().configured(), "off until a host is set");
    let saved = server::save(&Settings { host: " vps-a ".into(), ..Settings::default() }).unwrap();
    assert_eq!(saved.host, "vps-a");
    assert_eq!(server::load(), saved);
    assert!(dir.join("server.json").exists());
    assert!(server::save(&settings("bad host", "~/nixbot")).is_err());
    assert_eq!(server::load().host, "vps-a", "a refused save changes nothing");
    let off = server::save(&settings("", "~/nixbot")).unwrap();
    assert!(!off.configured() && !server::load().configured());
    let _ = std::fs::remove_dir_all(&dir);
}
