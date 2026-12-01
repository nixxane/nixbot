# nixbot

The NIX native client.

A headless client and bot for OpenSRO servers, in Rust. It logs in, enters the world and plays a character
without a browser or the game's scripts.

**Use it only where the server's rules allow bots.** It is not affiliated with or endorsed by OpenSRO or the owners
of Silkroad Online. Automated play can get an account banned; that is your own risk.

## What is in it

| Program | What it does |
|---|---|
| `nix-deck` | The window: add accounts, start and stop characters, edit their bot settings, read their logs, and **Play** a character in the game's web client (closing it gives the character back to the bot) |
| `nix-fleet` | Runs saved characters with their bot profiles; optional control page and Telegram bot |
| `nix-native` | Logs one or more characters in and measures memory; plays only with `--hunt` or `--town-now` |
| `nix-export` | Writes saved accounts and profiles for a Linux host (passwords in plain text) |

The bot hunts, loots, uses potions and buffs, visits towns, walks and travels, works in parties and levels characters.

## Build

Needs a stable Rust toolchain (tested with 1.99). On Linux also the OpenSSL headers (`libssl-dev`, `pkg-config`), and
for the window WebKitGTK (`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libsoup-3.0-dev`). On Windows the window uses
WebView2, which Windows 10 and 11 include.

```
cargo build --release --workspace
```

The programs are in `target/release`. `cargo build --release` alone builds the programs without the window (for a
server).

## Accounts and profiles

Everything is read from one data folder: `--data <dir>`, else `NIXDECK_DATA_DIR`, else `/var/lib/nixdeck` (Unix) or
`%LOCALAPPDATA%\NixDeck` (Windows). (`nix-native` and `nix-export` take no `--data`.)

- `accounts.json`: a list of objects with `Id` (any unique text), `Label`, `Group`, `Server`, `Character`,
  `LoginProtected` and `PasswordProtected`. The last two are either encrypted for the Windows user (DPAPI) or
  `plain:` followed by the base64 of the value. **Base64 is not encryption**: keep the file readable by you only
  (Unix: `chmod 600`, which is required).
- `headless/profiles/<hex of the character name>.json`: the character's bot profile.

`nix-deck` makes and edits these files; on a server, copy them over or use `nix-export`.

```
nix-fleet run --only <label> --dry-run
nix-fleet run --only <label> --web 127.0.0.1:8080
nix-fleet status
```

The first line shows what would start, without logging in. Do not put the control page on a public address; use an
SSH tunnel.

## Updates

`nix-deck` and `nix-fleet` check GitHub for a new release at start and once a day. A downloaded release build installs a
release once it is a day old: it waits until no character is in town, trading or depositing, takes them out of the
world, swaps in the new file (checked against the release's SHA-256 list) and starts again. `nix-fleet update` takes
the latest release at once. A build from source only reports new releases.

`update.json` in the data folder turns this down: `{"auto": false}` only reports, `{"check": false}` never contacts
GitHub.

When the game server moves to a newer release protocol than a build knows, the characters keep hunting on it; gold
trades, storage deposits and Item Mall buys wait until the update that knows it, and a character whose sessions keep
failing on it stops.

## Tests

```
cargo test
```

Set `NIXDECK_DATA_DIR` and `LOCALAPPDATA` to scratch folders first if you keep real accounts on the machine. Ignored
tests need the network, the game's own data files or a long measurement. "SPEC" in test comments means the written
specification a part was made from, which is not in this repository.

## Licence

AGPL-3.0-or-later, see [LICENSE](LICENSE). Parts are ported from OpenSRO, see [NOTICE.md](NOTICE.md).
