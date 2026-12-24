//! Editing a character's bot profile from the deck (profile_rules.rs holds the rules): the record file
//! (`headless\profiles\<hex name>.json`), copies of it, and the current values (after defaults) for the
//! settings panel.
//!
//! Added here: the Item Mall buyer, `hunt.travel`, the party heals (`party.support`) and zero-setup
//! leveling's switches (`leveling.*`), so the deck can set them. Mastery and stat-point settings are not
//! edited: leveling's build (training.rs) decides those.

use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::loot::CATEGORIES;
use crate::profile_rules::{self, is_name, is_place, is_skill, is_skills, Answer};

/// The rotation lists the bot reads (bot.rs: titan uses unique, a party giant giant).
const ROTATION_LISTS: &[&str] = &["normal", "champion", "giant", "party", "elite", "unique"];

/// Party buffs a profile may hold (the browser bot's list is as long).
const MAX_PARTY_BUFFS: usize = 16;

/// One party buff, as the browser bot keeps it: {id, group, only, gear}. `only` is names (empty =
/// everyone), `gear` is 0 (automatic) or the weapon set to wear: primary, secondary or shield.
fn is_party_buff(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    let whole = |k: &str| o.get(k).and_then(Value::as_i64).is_some_and(|n| (0..=1_000_000).contains(&n));
    let only = o.get("only").is_none_or(|s| s.as_str().is_some_and(|s| s.chars().count() <= 200 && !s.chars().any(char::is_control)));
    let gear = o.get("gear").is_none_or(|g| g.as_i64() == Some(0) || g.as_str().is_some_and(|g| ["primary", "secondary", "shield"].contains(&g)));
    whole("id") && whole("group") && only && gear && o.keys().all(|k| ["id", "group", "only", "gear"].contains(&k.as_str()))
}

/// Most rules for single items: more than the game has items.
const MAX_ITEM_RULES: usize = 30_000;

/// items.rules: by item number, whether to pick it up (else the pickup switches decide) and what to
/// do with it in town. An item without either has no rule.
fn is_item_rules(v: &Value) -> bool {
    let rule = |r: &Value| {
        r.as_object().is_some_and(|o| {
            !o.is_empty()
                && o.iter().all(|(k, v)| match k.as_str() {
                    "pick" => v == "yes" || v == "no",
                    "act" => v.as_str().is_some_and(|a| ["store", "sell", "keep", "drop"].contains(&a)),
                    _ => false,
                })
        })
    };
    v.as_object().is_some_and(|o| o.len() <= MAX_ITEM_RULES && o.iter().all(|(id, r)| id.parse::<u32>().is_ok_and(|n| n.to_string() == *id) && rule(r)))
}

/// The settings this deck adds to the ones `profile_rules` knows.
fn added(path: &str, v: &Value) -> Answer {
    let whole = |lo: i64, hi: i64| v.as_i64().is_some_and(|n| n >= lo && n <= hi);
    let ok = match path.split('.').collect::<Vec<_>>()[..] {
        ["macro", "rotations", list] if ROTATION_LISTS.contains(&list) => is_skills(v),
        ["macro", "buffs"] => is_skills(v),
        ["macro", "imbue"] => is_skill(v),
        ["macro", "imbueBeforeAttack"] | ["hunt", "travel"] => v.is_boolean(),
        ["mall", "on"] | ["mall", "hp" | "mp" | "damageInc" | "damageAbs" | "reverse" | "pet", "on"] => v.is_boolean(),
        ["mall", "budgetSilk"] => whole(0, 1_000_000),
        ["mall", "hp" | "mp" | "damageInc" | "damageAbs" | "reverse", "low"] => whole(0, 10000),
        ["mall", "hp" | "mp" | "damageInc" | "damageAbs" | "reverse", "target"] => whole(1, 10000),
        // Zero-setup leveling (leveling.rs, training.rs), and the return point's town (written by the bot).
        ["leveling", "on" | "spots" | "gear" | "accessories" | "sellOld" | "move" | "skills"] => v.is_boolean(),
        ["leveling", "reserve"] => whole(0, 1_000_000_000),
        ["leveling", "home"] => is_name(v),
        // The level from which leveling goes back as the player's own characters do (0 never), and the
        // last return-scroll point (written by the bot).
        ["leveling", "regularFrom"] => whole(0, 140),
        ["leveling", "recall"] => is_place(v),
        // Auto-equip (town.rs auto_equip): absent means leveling.on.
        ["items", "autoEquip"] => v.is_boolean(),
        // What to pick up (loot.rs), and the rules for single items.
        ["hunt", "pickup", "enabled" | "soxOnly" | "skipStar" | "afterKillOnly"] => v.is_boolean(),
        ["hunt", "pickup", kind] if CATEGORIES.contains(&kind) => v.is_boolean(),
        ["hunt", "pickup", "collector"] => v == "pet" || v == "character",
        ["hunt", "pickup", "by", kind] if CATEGORIES.contains(&kind) => v == "pet" || v == "character",
        ["hunt", "pickup", "include" | "exclude"] => v.as_str().is_some_and(|s| s.chars().count() <= 2000),
        ["hunt", "pickup", "radius"] => whole(30, 1000),
        ["items", "rules"] => is_item_rules(v),
        ["party", "support", "enabled"] => v.is_boolean(),
        ["party", "support", "range"] => whole(5, 60),
        ["party", "support", "heal" | "group" | "mpHeal" | "mpGroup", "pct"] => whole(10, 95),
        ["party", "support", "heal" | "mpHeal", "self"] => v.is_boolean(),
        ["party", "support", "group" | "mpGroup", "count"] => whole(2, 8),
        ["party", "support", "heal" | "group" | "mpHeal" | "mpGroup", "id" | "group"] => whole(0, 1_000_000),
        ["party", "support", "buffs"] => v.as_array().is_some_and(|a| a.len() <= MAX_PARTY_BUFFS && a.iter().all(is_party_buff)),
        // Gold storage (exchange.rs): this character keeps the deck's gold.
        ["goldStorage", "on"] => v.is_boolean(),
        _ => return Answer::NotMine,
    };
    if ok {
        Answer::Yes
    } else {
        Answer::No
    }
}

/// Put (path, value) edits into a raw profile; one refused edit refuses them all.
pub fn apply_edits(profile: &mut Value, edits: &[(String, Value)]) -> Result<()> {
    profile_rules::apply(profile, edits, &added)
}

/// Apply edits to a character's stored record and save it: the new record.
pub fn edit(character: &str, edits: &[(String, Value)]) -> Result<Value> {
    profile_rules::edit(character, edits, &added)
}

/// A backup file becomes the character's record.
pub fn import(character: &str, text: &str, file_name: &str) -> Result<Value> {
    profile_rules::import(character, text, file_name)
}

pub fn file_for(character: &str) -> Result<PathBuf> {
    crate::profile::path_for(character).ok_or_else(|| anyhow!("LOCALAPPDATA is not set"))
}

/// What a character without stored settings shows (a new character, before its first import).
pub fn no_settings(character: &str) -> String {
    format!("No settings for {character} yet: create new ones, copy them from another character, or import a browser bot backup (Bot settings).")
}

/// The stored record ({character, ..., profile}).
pub fn load_record(character: &str) -> Result<Value> {
    let file = file_for(character)?;
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        // A new character: no file yet is the normal case, not an error worth the system's wording.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("{}", no_settings(character)),
        Err(e) => return Err(e).with_context(|| format!("Could not read the settings of {character}")),
    };
    let v: Value = serde_json::from_str(&text).context("The settings file is not JSON")?;
    if !v["profile"].is_object() {
        bail!("The settings file has no profile");
    }
    Ok(v)
}

/// A readable name from a skill codename: SKILL_CH_WATER_RESURRECTION_D_04 → "Water Resurrection D 4".
pub fn pretty(codename: &str) -> String {
    let parts: Vec<&str> = codename.split('_').filter(|p| !p.is_empty()).collect();
    let skip = |p: &str| matches!(p, "SKILL" | "CH" | "EU" | "MALL");
    parts
        .iter()
        .filter(|p| !skip(p))
        .map(|p| {
            if let Ok(n) = p.parse::<u32>() {
                n.to_string()
            } else if p.len() == 1 {
                p.to_string()
            } else {
                let lower = p.to_lowercase();
                let mut c = lower.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The learned skills a picker offers: per group the highest learned level (as `Bot::learned` casts
/// a profile entry with a group), with what it is for (attack: needs a monster target; buff: lasts
/// on the caster; friend and area: `friend`, `area`) and its `kind` and `weaponKinds` (`skill_kind`,
/// `gear::needs`). A skill without a group (0) is an entry of its own: the bot casts such an entry
/// only as that exact skill, except in a heal slot (`party.support.heal` and the like), where an entry
/// without a group is no heal at all (support.rs).
pub fn learned_skills(learned: &[u32], refs: &crate::refs::RefView) -> Vec<Value> {
    let mut best: std::collections::HashMap<(u32, u32), (u32, u32)> = std::collections::HashMap::new();
    for &id in learned {
        let Some(s) = refs.skill(id) else { continue };
        if s.basic_attack {
            continue;
        }
        let e = best.entry((s.group, if s.group == 0 { id } else { 0 })).or_insert((s.level, id));
        if s.level > e.0 {
            *e = (s.level, id);
        }
    }
    let mut out: Vec<Value> = best
        .into_iter()
        .filter_map(|((group, _), (level, id))| {
            let s = refs.skill(id)?;
            let attack = s.target_required && !s.target_self && s.targets & 4 != 0;
            let buff = !attack && lasts(s);
            Some(json!({
                "id": id, "group": group, "level": level, "name": pretty(&s.name), "code": &*s.name,
                "attack": attack, "buff": buff, "friend": friend(s), "area": area(s), "mp": s.mp,
                "kind": skill_kind(s), "weaponKinds": crate::gear::needs(s).unwrap_or_default(),
            }))
        })
        .collect();
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out
}

/// Stays on after the cast: for a time, or until it is ended (`status`: a bard's dances, guard march
/// and hit rate march, whose rows carry no duration).
fn lasts(s: &crate::refs::SkillRef) -> bool {
    s.duration_ms > 0 || s.status
}

/// Castable on a party member (ally 16, party 32): what the deck's heal, MP heal and party buff
/// pickers offer.
pub fn friend(s: &crate::refs::SkillRef) -> bool {
    !s.ground && s.target_required && s.targets & (16 | 32) != 0
}

/// Cast without a target: what the deck's group heal and group MP heal pickers offer.
pub fn area(s: &crate::refs::SkillRef) -> bool {
    !s.ground && !s.target_required
}

/// What `learned_skills` was last made from, so a session makes it again only when this changes:
/// the learned list's length and last skill (a skill that levels up replaces its old level in
/// place, at the end: world.rs), and the skill reference rows known (rows that arrive later name
/// skills learned before).
pub fn learned_key(learned: &[u32], refs: &crate::refs::RefView) -> (usize, Option<u32>, usize) {
    (learned.len(), learned.last().copied(), refs.skill_rows())
}

/// What a learned skill is for, in the words of the settings a picker fills, from the bot's own
/// reading of the skill references (the first rule that fits):
/// - `imbue`: a weapon imbue, by codename family: every element's imbue is a `*_GIGONGTA` family
///   (fire, lightning, cold), not only the one zero-setup leveling sets as `macro.imbue`.
/// - `attack`: needs a monster target (target required, not on oneself, monster bit 4), as the
///   deck's rotation picker and leveling's attack families take it. A debuff on a monster is one.
/// - `buff`: lasts a while (an effect duration, or until it is ended: `lasts`), as buff upkeep (combat.rs) and the deck's buff
///   pickers take it; one that is also `friend` is a party buff there. A heal that lasts is one too.
/// - `passive`: nothing to press: no target, no ground spot, no MP, no action time, no cooldown.
/// - `heal`: `friend` (the deck's heal and MP heal pickers) with a group (a heal slot holding no group
///   is no heal: support.rs), and not for corpses (128: a resurrection, which party raise casts).
///   The references cannot tell a group heal from other skills cast without a target (teleports,
///   detection, attacks around oneself), so those are `other`; `area` is the deck's own filter for
///   the group heal slots.
/// - `other`: anything else.
pub fn skill_kind(s: &crate::refs::SkillRef) -> &'static str {
    if crate::refs::family(&s.name).0.ends_with("_GIGONGTA") {
        "imbue"
    } else if s.target_required && !s.target_self && s.targets & 4 != 0 {
        "attack"
    } else if lasts(s) {
        "buff"
    } else if !s.target_required && !s.ground && s.mp == 0 && s.mp_percent == 0 && s.action_ms == 0 && s.cooldown_ms == 0 {
        "passive"
    } else if friend(s) && s.group != 0 && s.targets & 128 == 0 {
        "heal"
    } else {
        "other"
    }
}

/// The order of `skill_kind`'s kinds in `account_skills`.
const KINDS: [&str; 6] = ["attack", "buff", "heal", "imbue", "passive", "other"];

/// nix-fleet's `/api/account` `skills`: the learned skills (`learned_skills`) as a picker outside the
/// deck stores them: {id, group, level, name, kind, friend, area, weaponKinds}, by kind, then group,
/// level and id. `id` and `group` are what a profile entry holds (`macro.rotations`, `macro.buffs`,
/// `macro.imbue`, `party.support.*`): with a group the bot casts the highest learned level of it, so
/// the entry keeps working after the skill levels up; without one (0) only that skill, and in a heal
/// slot (`party.support.heal`, `group`, `mpHeal`, `mpGroup`) nothing. `weaponKinds` is empty when any
/// weapon will do (or the skill asks for items a weapon change cannot give).
pub fn account_skills(learned: &[Value]) -> Vec<Value> {
    let rank = |s: &Value| {
        let kind = KINDS.iter().position(|k| s["kind"] == *k).unwrap_or(KINDS.len());
        (kind, s["group"].as_u64(), s["level"].as_u64(), s["id"].as_u64())
    };
    let mut out: Vec<Value> = learned
        .iter()
        .map(|s| {
            json!({
                "id": s["id"], "group": s["group"], "level": s["level"], "name": s["name"], "kind": s["kind"],
                "friend": s["friend"], "area": s["area"], "weaponKinds": s["weaponKinds"],
            })
        })
        .collect();
    out.sort_by_key(rank);
    out
}

/// A new character's settings (Create characters): the template's, with zero-setup leveling on and
/// starting from Jangan (its return point), its own rotation and buffs to come from leveling, and
/// nothing that belongs to the template's play: no party to join, no Item Mall purchases.
pub fn new_leveler(template: &str, character: &str) -> Result<()> {
    copy(template, character)?;
    make_leveler(character)
}

/// "Create new settings" for a character that has none: hunting where it stands, potions and their
/// refills, gold and SoX gear and elixirs picked up. It chooses no skills, spot, party or purchases by silk.
pub fn new_plain(character: &str) -> Result<()> {
    profile_rules::update(character, |record| {
        if record.is_object() {
            bail!("{character} has settings already");
        }
        let on = |kinds: &[&str]| profile_rules::monster_classes().iter().map(|c| (c.to_string(), json!(kinds.contains(c)))).collect::<Map<String, Value>>();
        let supply = json!({ "on": true, "low": 30, "target": 300 });
        *record = json!({
            "character": character,
            "fileName": "new settings",
            "version": "",
            "importedAt": crate::logfile::iso_now(),
            "profile": {
                "hunt": {
                    "radius": 300, "onDeath": "revive", "travel": true, "classes": on(&["normal", "champion", "party"]),
                    "pickup": {
                        "enabled": true, "collector": "pet", "petOrCharacter": true, "by": {}, "radius": 300, "retries": 2, "afterKillOnly": false,
                        "gold": true, "equipment": true, "elixirs": true, "potions": false, "powders": false, "magicStones": false,
                        "attrStones": false, "alchemy": false, "others": false,
                        "soxOnly": true, "skipStar": false, "include": "", "exclude": "",
                    },
                },
                "potion": {
                    "enabled": true, "hp": { "on": true, "pct": 60 }, "mp": { "on": true, "pct": 40 },
                    "restock": { "hp": supply, "mp": supply, "town": { "enabled": true } },
                },
            },
        });
        Ok(())
    })?;
    Ok(())
}

/// A new character's settings when the deck has no character to copy them from (a fresh account's
/// first character): the bot's defaults, then what `new_leveler` sets. The monster classes are set
/// here because a profile without them hunts every class, and the party switch `make_leveler` turns
/// on would then leave party monsters as the only class; a level 1 character hunts normal, champion
/// and party monsters (the settings page's usual choice), not giants, elites, uniques or titans.
pub fn new_leveler_from_defaults(character: &str) -> Result<()> {
    profile_rules::update(character, |record| {
        let before = record.is_object().then(|| record.clone());
        let classes: Map<String, Value> = profile_rules::monster_classes().iter().map(|c| (c.to_string(), json!(matches!(*c, "normal" | "champion" | "party")))).collect();
        // Pickup as the leveling characters' own settings have it: gold, equipment (SoX) and elixirs,
        // by the pickup pet once it is out (the character collects until then). Without a pickup
        // section nothing is picked up, gold included, and the window has no pickup settings.
        let pickup = json!({
            "enabled": true, "collector": "pet", "by": {}, "radius": 300, "retries": 2, "afterKillOnly": false,
            "gold": true, "equipment": true, "elixirs": true, "potions": false, "powders": false, "magicStones": false,
            "attrStones": false, "alchemy": false, "others": false,
            "soxOnly": false, "skipStar": false, "include": "", "exclude": "",
            "soxSound": true, "soxSoundFrom": "star", "petFullSound": true,
        });
        let mut profile = json!({ "hunt": { "classes": classes, "pickup": pickup }, "leveling": {} });
        // A record already under this name keeps its town section and return points, as a copy does.
        if let Some(town) = before.as_ref().map(|b| &b["profile"]["town"]).filter(|t| t.is_object()) {
            profile["town"] = town.clone();
        }
        keep_own_home(before.as_ref(), &mut profile);
        *record = json!({
            "character": character,
            "fileName": "default settings",
            "version": "",
            "importedAt": crate::logfile::iso_now(),
            "profile": profile,
        });
        Ok(())
    })?;
    make_leveler(character)
}

/// Zero-setup leveling's settings on a new character's record (`new_leveler`).
fn make_leveler(character: &str) -> Result<()> {
    let towns = crate::town::towns();
    let arrival = towns.iter().find(|t| t.key == "CH").ok_or_else(|| anyhow!("no Jangan in the town table"))?.arrival;
    // The level 1 spot near Jangan, so the first walk out of town is the long one along the game's
    // route corridors (the town's own short straight walk catches on the palace stairs).
    let jangan = crate::leveling::Spots::default().spot(&crate::leveling::data().spots, 1, &arrival, &arrival, &arrival).map(|p| p.spot.pos).unwrap_or(arrival);
    let mut edits: Vec<(String, Value)> = vec![
        ("leveling.on".into(), json!(true)),
        ("potion.speedScroll".into(), json!(true)),
        ("leveling.home".into(), json!("CH")),
        // Gear before gold: a new character's income would not clear the usual 5000 for a long time.
        ("leveling.reserve".into(), json!(1000)),
        // Party mobs give the most XP and gold (x9 gold heaps); the template may have them off.
        ("hunt.classes.party".into(), json!(true)),
        ("hunt.center".into(), json!({ "regionId": jangan.region, "x": jangan.x, "y": jangan.y, "z": jangan.z })),
        ("party.joinMain".into(), json!(false)),
        ("party.autoRecruit".into(), json!(false)),
        ("party.autoAcceptMatching".into(), json!(false)),
        ("party.invite".into(), json!(false)),
        ("party.support.enabled".into(), json!(false)),
        // The Item Mall buys only the pickup pet (88 silk); the template's bags and scrolls stay off.
        ("mall.on".into(), json!(false)),
        ("mall.pet.on".into(), json!(true)),
        ("mall.budgetSilk".into(), json!(88)),
        ("mall.reverse.on".into(), json!(false)),
        ("macro.buffs".into(), json!([])),
    ];
    for c in ROTATION_LISTS {
        edits.push((format!("macro.rotations.{c}"), json!([])));
    }
    edit(character, &edits)?;
    // The pickup pet collects once it is out (leveling buys one at level 5); until then the
    // character picks up what the pet would (loot.rs pet_or_character).
    profile_rules::update(character, |record| {
        if let Some(pickup) = record["profile"]["hunt"]["pickup"].as_object_mut() {
            pickup.insert("collector".into(), json!("pet"));
            pickup.insert("by".into(), json!({}));
        }
        Ok(())
    })?;
    Ok(())
}

/// leveling.home is the game's return point for this character (the bot writes it when the
/// server confirms one), and leveling.recall the game's last return-scroll point: game state, not
/// settings. A copied or imported profile keeps the target's own, and never takes the source's.
pub fn keep_own_home(before: Option<&Value>, profile: &mut Value) {
    let own = |key: &str, ok: fn(&Value) -> bool| before.map(|b| b["profile"]["leveling"][key].clone()).filter(ok);
    let kept = [("home", own("home", Value::is_string)), ("recall", own("recall", Value::is_object))];
    if let Some(l) = profile.get_mut("leveling").and_then(Value::as_object_mut) {
        for (key, value) in kept {
            match value {
                Some(v) => {
                    l.insert(key.into(), v);
                }
                None => {
                    l.remove(key);
                }
            }
        }
    }
}

/// Only the item filter of one character's settings copied over another's: what to pick up
/// (hunt.pickup: the kinds, SoX only, include and exclude, radius) and the rules for single items
/// (items.rules). Everything else (hunting spot, skills, potions, town, party) stays the target's
/// own. The target needs settings already: a whole copy or an import makes them.
pub fn copy_item_filter(source: &str, target: &str) -> Result<()> {
    let from = load_record(source)?;
    let filter = [("hunt", "pickup"), ("items", "rules")].map(|(a, b)| (a, b, from["profile"][a][b].clone()));
    profile_rules::update(target, |record| {
        if !record["profile"].is_object() {
            bail!("{target} has no settings yet: copy all settings to it first, or import them");
        }
        for (a, b, value) in filter {
            let section = &mut record["profile"][a];
            if !section.is_object() {
                *section = json!({});
            }
            let section = section.as_object_mut().expect("an object");
            // The source has none: the target's goes too, so both pick up the same (the defaults).
            if value.is_null() {
                section.remove(b);
            } else {
                section.insert(b.to_string(), value);
            }
        }
        record["editedAt"] = json!(crate::logfile::iso_now());
        Ok(())
    })?;
    Ok(())
}

/// What a copy can leave as the target has it: its hunting spot; its skills (rotations, buffs, heals);
/// its part in a party (leader or member, the names).
pub const KEEP: [&str; 3] = ["spot", "skills", "party"];

/// NIX Deck "Copy bot settings": the source's profile becomes the target's, keeping the target's
/// own town section (locked slots).
pub fn copy(source: &str, target: &str) -> Result<()> {
    copy_keeping(source, target, &[])
}

/// `copy`, leaving these (KEEP) as the target has them (none, when it has no settings yet).
pub fn copy_keeping(source: &str, target: &str, keep: &[String]) -> Result<()> {
    if let Some(k) = keep.iter().find(|k| !KEEP.contains(&k.as_str())) {
        bail!("nothing called {k} to keep");
    }
    let keeps = |k: &str| keep.iter().any(|x| x == k);
    let from = load_record(source)?;
    let mut profile = from["profile"].clone();
    profile_rules::update(target, |record| {
        let before = record.is_object().then(|| record.clone());
        if let Some(before) = before.as_ref().filter(|b| b["profile"]["town"].is_object()) {
            profile["town"] = before["profile"]["town"].clone();
        } else if let Some(p) = profile.as_object_mut() {
            p.remove("town");
        }
        keep_own_home(before.as_ref(), &mut profile);
        // One without settings has none of these to keep: it gets none, not the source's.
        let own = before.as_ref().map(|b| b["profile"].clone()).unwrap_or_default();
        if keeps("spot") {
            put(&mut profile, "hunt", "center", &own["hunt"]["center"]);
        }
        let source_support = profile["party"]["support"].clone();
        if keeps("party") {
            put_all(&mut profile, "party", &own["party"]);
            put(&mut profile, "party", "support", &source_support);
        }
        if keeps("skills") {
            put_all(&mut profile, "macro", &own["macro"]);
            put(&mut profile, "party", "support", &own["party"]["support"]);
        }
        *record = json!({
            "character": target,
            "fileName": format!("copied from {source}"),
            "version": from["version"],
            "importedAt": crate::logfile::iso_now(),
            "profile": profile,
        });
        Ok(())
    })?;
    Ok(())
}

/// `section.key` as given; null takes it out.
fn put(profile: &mut Value, section: &str, key: &str, value: &Value) {
    if !profile[section].is_object() {
        if value.is_null() {
            return;
        }
        profile[section] = json!({});
    }
    let section = profile[section].as_object_mut().expect("an object");
    if value.is_null() {
        section.remove(key);
    } else {
        section.insert(key.into(), value.clone());
    }
}

/// A whole section as given; null takes it out.
fn put_all(profile: &mut Value, section: &str, value: &Value) {
    let Some(p) = profile.as_object_mut() else { return };
    if value.is_null() {
        p.remove(section);
    } else {
        p.insert(section.into(), value.clone());
    }
}

fn at<'a>(v: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(v, |n, k| &n[k])
}

/// The settings panel's values, after the native bot's defaults (profile.rs, town.rs, party.rs,
/// mall.rs). `skills` names buffs by skill id.
pub fn view(record: &Value, skill_name: &dyn Fn(u32) -> Option<String>) -> Value {
    let p = &record["profile"];
    let b = |path: &str, d: bool| at(p, path).as_bool().unwrap_or(d);
    let n = |path: &str, d: i64| at(p, path).as_i64().unwrap_or(d);
    let s = |path: &str, d: &str| at(p, path).as_str().unwrap_or(d).to_string();
    let supply = |k: &str, low: i64, target: i64| json!({ "on": b(&format!("potion.restock.{k}.on"), false), "low": n(&format!("potion.restock.{k}.low"), low), "target": n(&format!("potion.restock.{k}.target"), target) });
    let mall = |k: &str, low: i64, target: i64| json!({ "on": b(&format!("mall.{k}.on"), false), "low": n(&format!("mall.{k}.low"), low), "target": n(&format!("mall.{k}.target"), target) });
    let heal = |k: &str, extra: &str, d: Value| {
        let id = n(&format!("party.support.{k}.id"), 0);
        let name = (id > 0).then(|| skill_name(id as u32).map(|n| pretty(&n))).flatten().unwrap_or_default();
        let value = if d.is_boolean() { json!(b(&format!("party.support.{k}.{extra}"), false)) } else { json!(n(&format!("party.support.{k}.{extra}"), d.as_i64().unwrap_or(2))) };
        json!({ "id": id, "group": n(&format!("party.support.{k}.group"), 0), "pct": n(&format!("party.support.{k}.pct"), 60), extra: value, "name": name })
    };
    // bot.rs: no classes set means every class; once any is set, a missing one is off.
    let any = p["hunt"]["classes"].as_object().is_some_and(|m| !m.is_empty());
    let classes: Map<String, Value> = profile_rules::monster_classes().iter().map(|c| (c.to_string(), json!(b(&format!("hunt.classes.{c}"), !any)))).collect();
    let buffs: Vec<Value> = p["macro"]["buffs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let id = x["id"].as_u64()? as u32;
            Some(json!({ "group": x["group"], "id": id, "enabled": x["enabled"].as_bool().unwrap_or(true), "name": skill_name(id).map(|n| pretty(&n)).unwrap_or_default(), "entry": x }))
        })
        .collect();
    // The weapon imbue (combat.rs imbue); id 0 is none.
    let imbue = n("macro.imbue.id", 0);
    let imbue_name = (imbue > 0).then(|| skill_name(imbue as u32).map(|n| pretty(&n))).flatten().unwrap_or_default();
    // The pickup settings as the bot reads them (loot.rs Pickup::from_profile).
    let pickup = crate::loot::Pickup::from_profile(p);
    let collector = |kind: &str| if pickup.by.get(kind).map_or(pickup.collector_pet, |b| b == "pet") { "pet" } else { "character" };
    json!({
        "pickup": {
            "enabled": pickup.enabled, "soxOnly": pickup.sox_only, "skipStar": pickup.skip_star, "afterKillOnly": pickup.after_kill_only,
            "collector": if pickup.collector_pet { "pet" } else { "character" },
            "include": s("hunt.pickup.include", ""), "exclude": s("hunt.pickup.exclude", ""), "radius": pickup.radius.round(),
            // Each kind: "off", or who collects it.
            "kinds": CATEGORIES.iter().map(|k| (k.to_string(), json!(if pickup.kinds.get(*k) == Some(&true) { collector(k) } else { "off" }))).collect::<Map<String, Value>>(),
        },
        "itemRules": pickup.rules.iter().filter_map(|(id, (pick, act))| {
            let known: Map<String, Value> = [("pick", pick), ("act", act)].into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.to_string(), json!(v))).collect();
            (!known.is_empty()).then(|| (id.to_string(), Value::Object(known)))
        }).collect::<Map<String, Value>>(),
        "character": record["character"],
        "editedAt": record["editedAt"],
        "hunt": {
            "center": p["hunt"]["center"],
            "radius": n("hunt.radius", 300),
            "onDeath": s("hunt.onDeath", "stop"),
            "classes": classes,
            "travel": b("hunt.travel", true),
            "skipPillars": b("hunt.skipPillars", false),
            "exclude": s("hunt.exclude", ""),
        },
        "potion": {
            "enabled": b("potion.enabled", true),
            "hp": { "on": b("potion.hp.on", false), "pct": n("potion.hp.pct", 60) },
            "mp": { "on": b("potion.mp.on", false), "pct": n("potion.mp.pct", 40) },
            "vigor": { "on": b("potion.vigor.on", false), "hpPct": n("potion.vigor.hpPct", 0), "mpPct": n("potion.vigor.mpPct", 0) },
            "cure": { "on": b("potion.cure.on", false) },
            "speedScroll": b("potion.speedScroll", false),
        },
        "town": {
            "enabled": b("potion.restock.town.enabled", false),
            "storeSox": b("potion.restock.town.storeSox", true),
            "sellBag": b("potion.restock.town.sellBag", false),
            "sellStar": b("potion.restock.town.sellStar", false),
            "petFull": b("potion.restock.town.petFull", true),
            "petFree": n("potion.restock.town.petFree", 1),
            "broken": b("potion.restock.town.broken", true),
            "wear": { "on": b("potion.restock.town.wear.on", false), "pct": n("potion.restock.town.wear.pct", 15) },
            "noXp": { "on": b("potion.restock.town.noXp.on", false), "minutes": n("potion.restock.town.noXp.minutes", 10) },
            "every": { "on": b("potion.restock.town.every.on", false), "minutes": n("potion.restock.town.every.minutes", 60) },
            "keep": s("potion.restock.town.keep", ""),
            "storeLevels": s("potion.restock.town.storeLevels", ""),
            "supplies": { "hp": supply("hp", 20, 0), "mp": supply("mp", 20, 0), "vigor": supply("vigor", 20, 0), "cure": supply("cure", 20, 0) },
        },
        "party": {
            "joinMain": b("party.joinMain", false),
            "mainName": s("party.mainName", ""),
            "autoRecruit": b("party.autoRecruit", false),
            "autoAcceptMatching": b("party.autoAcceptMatching", false),
            "title": s("party.title", ""),
            "min": n("party.min", 1),
            "max": n("party.max", 90),
            "purpose": n("party.purpose", 0),
            "acceptNames": s("party.acceptNames", ""),
            "invite": b("party.invite", false),
            "inviteNames": s("party.inviteNames", ""),
            "acceptRes": b("party.acceptRes", false),
            "autoRes": b("party.autoRes", false),
            "resRadius": n("party.resRadius", 600),
            "expShare": b("party.expShare", false),
            "itemShare": b("party.itemShare", false),
            "levelGroups": b("party.levelGroups", true),
        },
        "leveling": {
            "on": b("leveling.on", false),
            "spots": b("leveling.spots", true),
            "gear": b("leveling.gear", true),
            "accessories": b("leveling.accessories", true),
            "sellOld": b("leveling.sellOld", true),
            "move": b("leveling.move", true),
            "skills": b("leveling.skills", true),
            "reserve": n("leveling.reserve", 5000),
            "regularFrom": n("leveling.regularFrom", 60),
            "home": s("leveling.home", ""),
        },
        "items": {
            "autoEquip": b("items.autoEquip", b("leveling.on", false)),
        },
        "support": {
            "enabled": b("party.support.enabled", false),
            "range": n("party.support.range", 30),
            "heal": heal("heal", "self", json!(false)),
            "group": heal("group", "count", json!(2)),
            "mpHeal": heal("mpHeal", "self", json!(false)),
            "mpGroup": heal("mpGroup", "count", json!(2)),
            // The party buffs as stored ({id, group, only, gear}), with the skill's name.
            "buffs": p["party"]["support"]["buffs"].as_array().into_iter().flatten().filter_map(|x| {
                let id = x["id"].as_u64()? as u32;
                let name = skill_name(id).map(|n| pretty(&n)).unwrap_or_default();
                Some(json!({ "id": id, "group": x["group"].as_u64().unwrap_or(0), "only": x["only"].as_str().unwrap_or(""), "gear": x["gear"], "name": name }))
            }).collect::<Vec<_>>(),
        },
        "mall": {
            "on": b("mall.on", false),
            "budgetSilk": n("mall.budgetSilk", 0),
            "pet": { "on": b("mall.pet.on", false) },
            "reverse": mall("reverse", 1, 5),
            "resurrect": mall("resurrect", 5, 20),
            "hp": mall("hp", 10, 1000),
            "mp": mall("mp", 10, 1000),
            "damageInc": mall("damageInc", 5, 20),
            "damageAbs": mall("damageAbs", 5, 20),
        },
        "pet": { "attack": { "on": b("pet.attack.on", false), "recall": b("pet.attack.recall", true), "radius": n("pet.attack.radius", 15), "timeout": n("pet.attack.timeout", 3), "resend": n("pet.attack.resend", 5) } },
        "goldStorage": { "on": b("goldStorage.on", false) },
        "buffs": buffs,
        "imbue": { "id": imbue, "group": n("macro.imbue.group", 0), "name": imbue_name },
        "rotations": ROTATION_LISTS.iter().map(|c| {
            let list: Vec<Value> = p["macro"]["rotations"][*c].as_array().into_iter().flatten().filter_map(|x| {
                let id = x["id"].as_u64()? as u32;
                Some(json!({ "id": id, "group": x["group"], "name": skill_name(id).map(|n| pretty(&n)).unwrap_or_default() }))
            }).collect();
            (c.to_string(), Value::Array(list))
        }).collect::<Map<String, Value>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::skill_kind;
    use crate::refs::SkillRef;

    fn skill(name: &str) -> SkillRef {
        SkillRef {
            group: 1,
            level: 1,
            name: name.into(),
            token: false,
            status: false,
            target_required: false,
            target_self: true,
            ground: false,
            basic_attack: false,
            cooldown_ms: 0,
            cooldown_group: 0,
            action_ms: 0,
            mp: 0,
            mp_percent: 0,
            duration_ms: 60_000,
            weapon_kinds: [255, 255],
            required_items: None,
            targets: 1,
            range: 0,
            mastery_level: 0,
            masteries: [(0, 0); 2],
            prerequisites: [(0, 0); 3],
            sp_cost: 0,
            trainable: true,
            req_str: 0,
            req_int: 0,
        }
    }

    #[test]
    fn every_element_imbue_reads_as_imbue() {
        for name in ["SKILL_CH_FIRE_GIGONGTA_A_09", "SKILL_CH_LIGHTNING_GIGONGTA_B_08", "SKILL_CH_COLD_GIGONGTA_A_01"] {
            assert_eq!(skill_kind(&skill(name)), "imbue", "{name}");
        }
        assert_eq!(skill_kind(&skill("SKILL_CH_FIRE_GONGUP_A_01")), "buff");
        // A bard's dance has no duration: it stays on until ended.
        let dance = SkillRef { duration_ms: 0, status: true, mp: 63, action_ms: 3000, target_self: false, ..skill("SKILL_EU_BARD_DANCEA_CASTER_A_01") };
        assert_eq!(skill_kind(&dance), "buff");
        assert_eq!(skill_kind(&SkillRef { status: false, ..dance }), "other");
    }
}
