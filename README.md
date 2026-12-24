# nixbot

The NIX native client: a headless client and bot for OpenSRO servers, in Rust. It logs in, enters the world and plays
characters without a browser or the game's scripts, and a window (NIX Deck) runs them, edits their settings and lets
you play any of them yourself.

**Use it only where the server's rules allow bots.**

[![Support on Ko-fi](https://img.shields.io/badge/Ko--fi-support-ff5e5b?logo=ko-fi&logoColor=white)](https://ko-fi.com/nix100)

## What is in it

| Program | What it does |
|---|---|
| `nix-deck` | The window: add accounts, create characters, start and stop them, edit their bot settings, read their logs, and **Play** a character in the game's web client (closing it gives the character back to the bot) |
| `nix-fleet` | Runs saved characters with no window (a server, a VPS); optional control page and Telegram bot |
| `nix-native` | Logs characters in and measures memory; plays only with `--hunt` or `--town-now` |
| `nix-export` | Writes saved accounts and profiles for a Linux host (passwords in plain text) |

The bot hunts, loots, uses potions and buffs, visits towns, walks and travels, and works in parties.

## Download

Releases are on the [Releases](../../releases) page. Installed copies update to them by themselves (see Updates).

Testers: every push to `main` is also built for Windows and Linux. Open the newest **release** run under
[Actions](../../actions/workflows/release.yml) and download **nixbot-dev-…** from its Artifacts (signed in to GitHub;
kept 14 days). Installed copies never update to these.

| System | Files |
|---|---|
| Windows 10/11 (x64) | `nix-deck-x86_64-pc-windows-msvc.exe`, `nix-fleet-…exe`, … |
| Linux (x64, glibc 2.35 or newer) | `nix-deck-x86_64-unknown-linux-gnu`, `nix-fleet-…`, … |
| macOS (Apple Silicon) | `nix-deck-aarch64-apple-darwin`, `nix-fleet-…`, … |

- **Windows:** run the `.exe`. The window uses WebView2, which Windows 10 and 11 include.
- **Linux:** `chmod +x` the files. The window needs WebKitGTK 4.1 and GTK 3 (Debian/Ubuntu:
  `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0`). `nix-fleet` needs neither.
- **macOS:** `chmod +x` the files. They are not signed: the first time, right-click the program and choose
  **Open**, or run `xattr -d com.apple.quarantine nix-deck-aarch64-apple-darwin`.

`SHA256SUMS` lists every file's hash; `THIRD-PARTY-<target>.txt` the licences of the libraries in it.

## Build from source

Every system needs Rust (stable, from [rustup.rs](https://rustup.rs)); tested with 1.99.

### Windows

1. Install the **Visual Studio Build Tools** with "Desktop development with C++" (the MSVC linker and the Windows SDK).
2. Install Rust with `rustup-init.exe` (the default `x86_64-pc-windows-msvc` toolchain).
3. Build:

   ```
   cargo build --release --workspace
   ```

### Linux (Debian, Ubuntu)

```
sudo apt install build-essential pkg-config libssl-dev
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev librsvg2-dev
cargo build --release --workspace
```

The second line is for the window only. On a server, skip it and build without the window:
`cargo build --release`.

Other distributions: the same libraries by their names there (Fedora: `openssl-devel webkit2gtk4.1-devel
gtk3-devel libsoup3-devel`; Arch: `openssl webkit2gtk-4.1 gtk3 libsoup3`).

### macOS

```
xcode-select --install
cargo build --release --workspace
```

The Command Line Tools are all it needs: the window uses the system's WebKit, and TLS uses the system's Security
framework. On an Intel Mac the same command builds for Intel. For the other kind of Mac, add its target:

```
rustup target add x86_64-apple-darwin
cargo build --release --workspace --target x86_64-apple-darwin
```

### After building

The programs are in `target/release` (or `target/<target>/release` with `--target`). `cargo build --release` without
`--workspace` builds everything but the window.

## Item filter, party and experience

- **Item filter** tab: what is picked up and by whom, the last 200 drops with what became of each and why, and rules
  for single items (always or never pick up; store, sell or keep in town) with a search over every item of the game.
  Quick buttons set the usual groups. The item list comes from the game's published files and needs no character in
  the world.
- The selected character shows its **experience in percent** of the level and the percent gained per hour of hunting
  (both also in **Stats**, with the hours to the next level), and its **party** with each member's level, HP and MP.
- The **Inventory** tab and the bot settings have a search. A character without settings can get new ones there.

Drops are not sent by a server (VPS): for characters there the tab shows the settings only.

## Start and outages

All of this is off until switched on under **About & Updates**, and kept in `start.json` in the data folder:

- open NIX Deck with Windows (the user's Run entry; not with `NIXDECK_DATA_DIR` set), and start every character with a
  saved login when it opens;
- after an internet outage of 10 minutes, start the characters again that gave up reconnecting: then, 5 minutes later,
  15 minutes later, and every 30 minutes until all are back. Characters you stopped stay out.

## Where the data is

| | Windows | Linux, macOS |
|---|---|---|
| `nix-deck` | `%LOCALAPPDATA%\NixDeck` | `~/.local/share/nixdeck` |
| `nix-fleet` | `%LOCALAPPDATA%\NixDeck` | `/var/lib/nixdeck` (a service) |

`NIXDECK_DATA_DIR` overrides both, and `nix-fleet --data <dir>` overrides that. To run `nix-fleet` on the accounts
the window made on Linux or macOS: `nix-fleet run --data ~/.local/share/nixdeck`.

- `accounts.json`: the accounts. Where the logins are kept:
  - **Windows:** in the file, encrypted for your Windows user (DPAPI).
  - **macOS:** in the file, encrypted with one key kept in the **Keychain** (service `nixbot`, item `key`).
    macOS asks once whether nixbot may read it (choose **Always Allow**), and again after an update, since
    the builds are not signed by Apple.
  - **Linux with a desktop:** in the file, encrypted with one key kept in the keyring (GNOME Keyring, KWallet,
    through the Secret Service).
  - **No keyring** (a server) and files from `nix-export`: in the file as `plain:` plus base64, which is **not
    encryption**. NIX Deck writes the file readable by you only (`chmod 600`), and `nix-fleet` refuses one that
    others can read.
  - `NIXBOT_KEYSTORE=off` keeps them in the file on macOS and Linux too (as with no keyring).

  The account dialog says which of these applies on your system. A login saved in a keyring can be read only on
  that computer, by your user: to move accounts to a server, use `nix-export` there.
- `headless/profiles/`: each character's bot settings.
- `out/logs/<date>/<character>.log`: the logs (`NIXDECK_OUT_DIR` puts `out` elsewhere).

## Move to VPS (the Server window)

NIX Deck can run characters on your own Linux server (a VPS) and bring them back, one click each. It uses this
computer's `ssh` (built into Windows 10/11, macOS and Linux) with a key: no passwords.

1. Make sure `ssh <user>@<host>` logs in with your key (the server's `~/.ssh/authorized_keys`).
2. **Server** in the top bar: the host, SSH user, key file (empty: your default keys) and the folder there
   (default `~/nixbot`). **Test connection**, **Save**, then **Set up server**: it downloads this version's
   `nix-fleet` from the releases onto the server (checked against `SHA256SUMS`), and runs it as the service
   `nixbot-fleet` (a user service; a system one when the user is root). Run it again to update. As a normal user,
   `sudo loginctl enable-linger <user>` keeps the service running after you log out and starts it at boot.
3. Right-click a character → **Move to …**, or a group's **To VPS**. It stops here (leaving the world), goes to the
   server with its login and bot settings inside the SSH connection, and starts there. The row shows **VPS** with
   its state, level and gold there, and Start / Stop / Restart on VPS. **Bring back** stops it there and brings its
   settings home; if the server cannot be reached, nothing changes here.

A character never runs in both places: a moved one is listed in `remote.json` and this deck refuses to start it.
On the server the logins are in `<folder>/data/accounts.json`, readable by your server user only but **not
encrypted** (as with `nix-export`). The control page listens on the server's `127.0.0.1` only; its token stays
there (`nix-fleet call` reads it).

While characters run on the server, this deck compares its **Gold storage** and **Alerts / Watchdog** settings (the
Discord webhook, the kinds off, the watchdog) with the server's: after a save, after a move, and with the **Review**
button of the note the deck shows when they differ. It never sends them without asking: the question names the server
and each difference ("my-vps: storage CharS → Keeper, trigger 1,000,000,000 → 500,000,000"), and **Keep the
server's** is remembered for those differences (in `server.json`). Only what differs is sent, so the server keeps
the rest: a webhook set there stays when this deck has none, and so do the alert kinds this deck does not show. Gold
storage is sent only when the storage character is one of the server's characters (it must run in the same
nix-fleet as the depositors). Telegram is set up on the server and stays its own. After the last character comes
back, the server keeps the settings it had.

## Game files

**About & Updates → Game files** downloads the game's asset packs (about 3 GB, the list at
`opensro.online/assets/packs/manifest.json`, mobile-only ASTC textures left out) once, in the background, 3 at a
time, each checked against its SHA-256. Game windows then load them from disk instead of the network. It is off by
default; **Download**, **Pause** and **Remove** are there, and the choice is saved in `game-files.json` in the data
folder.

- **Folder:** the OpenSRO launcher's (`%LOCALAPPDATA%\online.opensro.desktop\asset-packs`, or
  `~/Library/Application Support/online.opensro.desktop/asset-packs` on macOS and
  `~/.local/share/online.opensro.desktop/asset-packs` on Linux) when it exists, so files it already downloaded are
  used and not fetched twice; the setting is then on from the start. Otherwise `asset-packs` in the data folder. In
  the launcher's folder only packs the game no longer lists are deleted, and Remove only turns the setting off.
- **Windows:** the game window answers its own pack requests from the folder (WebView2 request interception).
- **macOS, Linux:** the game window is told to read packs from `sropack://localhost/...`, which the app answers from
  the folder. This needs the game page's support for it.
- A pack not downloaded yet (or a range the folder cannot answer exactly) still comes from the game's server.

## Running on a server

```
nix-fleet run --only <label> --dry-run
nix-fleet run --web 127.0.0.1:8080
nix-fleet status
```

`--dry-run` shows what would start, without logging in. `--only` and `--skip` pick accounts by label. The control page
stays on `127.0.0.1`; reach it through an SSH tunnel (`ssh -L 8080:127.0.0.1:8080 <server>`), never a public address.
`nix-fleet` writes `status.json` in the data folder every 5 seconds; `nix-fleet status` prints it.

## Updates

`nix-deck` and `nix-fleet` check this repository's releases at start and once a day. A downloaded build installs a
release once it is a day old: it waits until no character is in town, trading, depositing or being played, takes them
out of the world, swaps in the new file (checked against `SHA256SUMS`) and starts them again. `nix-fleet update` takes
the latest release at once. A build from source only reports new releases.

`update.json` in the data folder turns this down: `{"auto": false}` only reports, `{"check": false}` never contacts
GitHub.

When the game server moves to a newer release protocol than a build knows, the characters keep hunting on it; gold
trades, storage deposits and Item Mall buys wait for the update that knows it, and a character whose sessions keep
failing on it stops.

## Bug reports

**Report a bug** in the top bar opens a box for what happened, and below it everything that is sent with it, in
full: the version and system, and each character's status, settings and recent log (events and session notes, the
last few trace lines). Game logins and passwords, the alert webhook, the server settings, account labels and chat
are never in it, and paths in the home folder show as `~`. Nothing is sent until you press **Send**; then it goes to
NIX Cloud (`run.nixbot.lol/api/bugreport`), which passes it to a private channel of the nixbot Discord and keeps
nothing itself. `src/bugreport.rs` builds it; `tests/bugreport.rs` checks what it leaves out.

## Tests

```
cargo test --workspace
```

Each test uses a data folder of its own; on a machine with real accounts, also point `NIXDECK_DATA_DIR` and
`LOCALAPPDATA` at scratch folders first, as a safety net. Ignored tests need the network, the game's own data files or a long measurement. "SPEC" in
test comments means the written specification a part was made from, which is not in this repository.

Working on the code: see [AGENTS.md](AGENTS.md). Contributions: see [CONTRIBUTING.md](CONTRIBUTING.md).

## Support

nixbot is free, and every feature stays free. If it saves you time, you can buy me a coffee on
[Ko-fi](https://ko-fi.com/nix100).

The window asks once: a small card after your characters have botted 100 hours together, or when one reaches level
90, whichever comes first. It never comes back, the hours are counted on your computer only (`tipjar.json` in the
data folder) and nothing is sent anywhere. The headless fleet never asks.

## Licence

AGPL-3.0-or-later, see [LICENSE](LICENSE). Parts are ported from OpenSRO, see [NOTICE.md](NOTICE.md).
