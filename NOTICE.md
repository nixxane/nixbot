# Notice

This program is free software under the GNU Affero General Public License, version 3 or (at your option) any
later version. The licence text is in LICENSE.

## OpenSRO

Parts of this program are ported from OpenSRO (https://github.com/opensro-dev/opensro), licensed
AGPL-3.0-or-later. They were translated from TypeScript and Go to Rust and changed. OpenSRO's authors have not
endorsed this program.

Files that contain ported code:

| File | What |
|---|---|
| `src/client.rs` | the names of the server's goodbye reasons |
| `src/clip.rs` | the movement clipper (terrain, object meshes, links, owner paths, contacts) |
| `src/fleet.rs` | sending a chat message |
| `src/gear.rs`, `src/refs.rs` | which weapon a skill's required items (reqi) ask for, and the wrong-weapon refusal code (`press-admission.ts`) |
| `src/mall.rs` | the Item Mall's projection, receipt and balance, including earned silk (`earnedSilk`, spent with silk; `item-mall-catalog.ts`, `mall.ts`, `item-mall.ts`; `mall-wallet.ts` for earned silk being spent first) |
| `src/nav.rs` | decoding of meshes, grids, terrain and links; the building of a collision window; the one-sided wall test |
| `src/party.rs` | party and party matching state and packets |
| `src/world.rs` | object lists, chat, item use, impacts, movement receipts, item moves, pets, items, spawns, players |
| `app/ui/index.html` | `dxt5Alpha` and `ntxDecode`: decoding the game's minimap textures (native-texture.ts) |

Test data:

| File | What |
|---|---|
| `tests/data/clip-hotan.json` | 400 moves recorded from OpenSRO's clipper |

Comments in these files name the OpenSRO source files they follow.

The game window's script (`app/src/game.js`) follows OpenSRO's client for the simulation worker's name and its
session messages (`engine/runtime/simulation/host.ts`, `engine/contracts/simulation.ts`).

Protocol facts (packet layouts, opcodes, limits, server rules) in `src/chargen.rs`, `src/cmd.rs`, `src/pet_attack.rs`, `src/exchange.rs`,
`src/groups.rs`, `src/training.rs` and other files were also read from OpenSRO's sources; the comments name them.

## bot-lean

`src/catalog.rs` (which name an item without one of its own takes) follows `lean-wardrobe.js`, and the item filter of
`app/ui/index.html` follows the settings and wording of `lean-ui.js` and `lean-loot.js`, of
https://github.com/nixxane/opensro-bot-lean, copyright nixxane, GPL-2.0-or-later (used here under version 3 or later).

## Game data

`src/teleports.txt`, `src/towns.json` and `src/leveling.json` hold facts about the game world (places, prices,
monster levels, skills and items by number). Silkroad Online and its data belong to their owners, who have no part
in this program. No models, textures, maps or other game assets are in this repository; collision maps are read from
the game server's public asset packs, and route data is downloaded, at run time.

## Libraries

The programs are built from Rust crates under their own licences (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode and similar;
five crates the window uses are MPL-2.0, whose source is on crates.io). Each release carries `THIRD-PARTY-<target>.txt`
with every crate's licence text.
