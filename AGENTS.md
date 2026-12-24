# AGENTS.md

Notes for coding agents (and people) working on nixbot. Read README.md first for what the programs do.

## Layout

| Path | What |
|---|---|
| `src/` | The library (`nix_native`): protocol and world (`client.rs`, `wire.rs`, `world.rs`, `cmd.rs`), the bot (`bot.rs`, `combat.rs`, `potions.rs`, `loot*.rs`, `drop_log.rs`, `town*.rs`, `trips.rs`), walking and routes (`nav.rs`, `clip.rs`, `route*.rs`, `walk*.rs`, `travel.rs`), parties and leveling (`party*.rs`, `groups.rs`, `leveling.rs`, `training.rs`), the fleet (`fleet.rs`), moving characters to the player's server (`export.rs`, `server.rs`), Item Mall (`mall*.rs`), updates (`update.rs`), the game files cache (`packs.rs`) |
| `src/main.rs` | `nix-native`: a probe that logs characters in and measures memory |
| `src/bin/nix-fleet/` | `nix-fleet`: runs saved characters headless; control page (`web.rs`), Telegram bot (`telegram.rs`), updates (`updater.rs`) |
| `src/bin/nix-export.rs` | `nix-export`: accounts and profiles for a Linux host |
| `app/` | `nix-deck`: the window (Tauri). `src/main.rs` is the Rust side, `ui/index.html` the page, `src/game.js` the script that logs the game window in, `src/pack_intercept.rs` / `src/pack_mirror.rs` serve the game files to it |
| `src/*.json`, `src/teleports.txt` | Game world tables (towns, leveling spots, teleporters); `tools/teleport_table.rs` regenerates the last |
| `tests/` | Integration tests, one file per area |
| `tools/third_party.py` | The licence list each release carries |
| `.github/workflows/` | `release.yml`: on every push to `main`, tested Windows and Linux builds kept as the run's download `nixbot-dev-<commit>` (14 days, not a release); on tags `v*`, Windows, Linux and macOS as a release. `ci.yml`: tests on pull requests |

`Cargo.toml` is a workspace: the root package (library and the console programs) and `app` (the window).
`cargo build` at the root builds only the root package; add `--workspace` for the window.

## Before you change anything

- **Start from the current `origin/main`.** `git fetch`, check your branch is not behind it, work on a branch and
  open a pull request. Don't commit to `main` directly.
- **Never touch real player data.** Every test that reads or writes the data folder gets a folder of its own:
  `test_data::own("<tag>")` (`tests/common/test_data.rs`, included with `#[path]`), or `paths::test_data_dir` in
  unit tests inside `src/`. A thread the test starts takes the folder along (`paths::spawn_with_data_dir`). Tests
  never set `NIXDECK_DATA_DIR`: the environment is the whole test program's, shared by tests running side by side.
  As a safety net, still point `NIXDECK_DATA_DIR` and `LOCALAPPDATA` (and `NIXDECK_OUT_DIR` for logs and caches)
  at scratch folders before `cargo test` on a machine with real accounts. A test that writes anywhere else is a bug.
- **No secrets in the repo**: no logins, passwords, tokens, webhook URLs, server addresses of anyone's own hosts, or
  real character names. Test data uses made-up names (`example.test` e-mail addresses).
- **Licences.** The repository is AGPL-3.0-or-later. Code ported from OpenSRO is credited file by file in
  `NOTICE.md`; when you port more from OpenSRO, add it there and name the source file in a comment. Do not copy code
  from other bots or clients: describe behaviour and write it fresh.
- **Bug reports** (`src/bugreport.rs`): the report is built from named fields only, never by dumping the snapshot,
  a profile or a settings file. A new field goes in only if it can't carry logins, passwords, account labels,
  webhooks, server settings or chat; `tests/bugreport.rs` sets each of those and checks none reaches the report.
- **Behaviour.** The bot should play like a careful player of its settings: fix bugs, but don't add new rules
  (thresholds, retries, safety stops) that change how it plays unless that's asked for. Comments say why a rule
  exists.

## Build and test

```
cargo check --workspace --all-targets
cargo test --workspace
cargo build --release --workspace
```

- Tests marked `#[ignore]` need the network, the game's own data files (`GAMEDATA/`, not in the repo) or a long
  measurement; run them with `-- --ignored` only when you have those.
- Tests that use the process-wide planners (`groups.rs`, `leveling.rs` spot claims) share state with other tests in the
  same binary: give them room (wait for a replan) or a lock, never a fixed short tick count.
- Keep the build free of warnings. Keep all three systems building: Windows (MSVC), Linux (glibc, WebKitGTK for the
  window), macOS (Apple Silicon). Platform code goes behind `cfg(windows)` / `cfg(unix)` / `cfg(target_os = "macos")`.
- A test that only passes on one machine is not done: no fixed clocks, no ports other than `127.0.0.1:0`, no files
  outside the test's own folder. CI runners are slow and run tests side by side: a test that depends on how long
  something takes (a cache that forgets after a while, a deadline) sets that time itself, and a test checks only
  its own files, never "nothing else is in the folder". A release build that fails on such a test fails for
  everyone: fix the test, don't skip it on one system.

## Releases

- The version is in `Cargo.toml`, `app/Cargo.toml` and `app/tauri.conf.json`: change all three together (and
  `Cargo.lock`, with `cargo update -w`).
- A push to `main` makes a dev build, a download on that Actions run; the Releases page has only real releases,
  and installed copies never update to dev builds.
- Tag a release only when the owner says so. If a tag's build fails before anything is published, fix it on
  `main` and move the tag to the fix; once a release is published, never move its tag: make the next version.
- A tag `v<version>` (matching `Cargo.toml`) makes a release; installed release builds update to it a day later
  (`src/update.rs`: the repository is `update::REPO`, files `<program>-<target>[.exe]` plus `SHA256SUMS`). Don't
  rename release files without changing `update::asset_name`.
- Builds made by the workflow set `NIX_RELEASE_BUILD=1` (they may replace themselves); a build from source never does.

## Style

- Rust 2021, `cargo fmt` defaults, long lines are fine (up to about 160).
- Plain English in comments and messages, no jargon the player wouldn't know; a log line says what happened and why.
- Errors with `anyhow` and context (`.with_context(|| ...)`); no `unwrap` on data from the server or from files.
- Commit messages: what changed and why, in a sentence or two.
