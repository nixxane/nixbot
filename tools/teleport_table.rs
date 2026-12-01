//! Generates src/teleports.txt, the table of teleporters and ferries travel.rs uses, from the game's
//! own text data (the server's `server_dep/silkroad/textdata`: teleportdata.txt, teleportlink.txt,
//! npcpos.txt, teleportbuilding.txt; UTF-16 with BOM, CRLF, tab separated) and src/towns.json (the
//! five town statues with a ground height).
//!
//! Standard library only, so that it builds without the project:
//!
//! ```text
//! rustc --edition 2021 -O tools/teleport_table.rs -o target/teleport_table
//! target/teleport_table <textdata folder> src/towns.json > src/teleports.txt
//! ```
//!
//! What goes in (the meanings can be confirmed in OpenSRO's server, portal.go):
//! - a teleporter with an object to select (teleportdata column 3, not 0) whose position is known
//!   (npcpos.txt for guides, ferries and docks; teleportbuilding.txt and towns.json for statues), in
//!   world 1 (column 12), landing in no dungeon (column 5 not negative), not a fortress gate
//!   (building types 4, 1, 1, 1), and not the thieves' den (ids 12, 13, 27: rides lead in, none out);
//! - a link (teleportlink.txt) whose ends are both in and whose destination has a landing.

#![allow(dead_code)]

use std::{collections::BTreeMap, path::Path};

/// Teleport ids left out by name: the thieves' den.
const LEFT_OUT: [u32; 3] = [12, 13, 27];

/// One row of a game text file: its columns.
type Row = Vec<String>;

/// A text file of the game: UTF-16 (with or without BOM) or UTF-8, tab separated. `in_use`: the
/// file's column 0 says whether a row is in use (1); npcpos.txt has no such column.
pub fn read_rows(bytes: &[u8], in_use: bool) -> Vec<Row> {
    let text = if bytes.starts_with(&[0xff, 0xfe]) || (bytes.len() > 1 && bytes[1] == 0 && bytes[0] != 0) {
        let start = if bytes.starts_with(&[0xff, 0xfe]) { 2 } else { 0 };
        let units: Vec<u16> = bytes[start..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).trim_start_matches('\u{feff}').to_string()
    };
    text.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty() && !l.starts_with("//"))
        .map(|l| l.split('\t').map(|c| c.trim().to_string()).collect::<Row>())
        .filter(|r| !in_use || r.first().map(String::as_str) == Some("1"))
        .collect()
}

fn col(r: &Row, i: usize) -> &str {
    r.get(i).map(String::as_str).unwrap_or("")
}

fn int(r: &Row, i: usize) -> i64 {
    col(r, i).parse::<f64>().map(|v| v as i64).unwrap_or(0)
}

fn num(r: &Row, i: usize) -> f64 {
    col(r, i).parse::<f64>().unwrap_or(0.0)
}

// ───────────────────────────── a little JSON (towns.json) ─────────────────────────────

#[derive(Debug, Clone)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(n, _)| n == k).map(|(_, j)| j),
            _ => None,
        }
    }
    fn num(&self) -> Option<f64> {
        if let Json::Num(n) = self {
            Some(*n)
        } else {
            None
        }
    }
    fn str(&self) -> Option<&str> {
        if let Json::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }
}

pub fn parse_json(s: &str) -> Result<Json, String> {
    let b = s.as_bytes();
    let mut i = 0;
    let v = value(b, &mut i)?;
    ws(b, &mut i);
    if i != b.len() {
        return Err(format!("trailing data at {i}"));
    }
    Ok(v)
}

fn ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

fn value(b: &[u8], i: &mut usize) -> Result<Json, String> {
    ws(b, i);
    match b.get(*i) {
        Some(b'{') => {
            *i += 1;
            let mut out = vec![];
            loop {
                ws(b, i);
                if b.get(*i) == Some(&b'}') {
                    *i += 1;
                    return Ok(Json::Obj(out));
                }
                let Json::Str(k) = value(b, i)? else { return Err(format!("key expected at {i}")) };
                ws(b, i);
                if b.get(*i) != Some(&b':') {
                    return Err(format!("':' expected at {i}"));
                }
                *i += 1;
                out.push((k, value(b, i)?));
                ws(b, i);
                match b.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b'}') => {}
                    _ => return Err(format!("',' or '}}' expected at {i}")),
                }
            }
        }
        Some(b'[') => {
            *i += 1;
            let mut out = vec![];
            loop {
                ws(b, i);
                if b.get(*i) == Some(&b']') {
                    *i += 1;
                    return Ok(Json::Arr(out));
                }
                out.push(value(b, i)?);
                ws(b, i);
                match b.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b']') => {}
                    _ => return Err(format!("',' or ']' expected at {i}")),
                }
            }
        }
        Some(b'"') => {
            *i += 1;
            let mut out = String::new();
            while let Some(&c) = b.get(*i) {
                *i += 1;
                match c {
                    b'"' => return Ok(Json::Str(out)),
                    b'\\' => {
                        let e = *b.get(*i).ok_or("escape at the end")?;
                        *i += 1;
                        match e {
                            b'n' => out.push('\n'),
                            b't' => out.push('\t'),
                            b'r' => out.push('\r'),
                            b'b' => out.push('\u{8}'),
                            b'f' => out.push('\u{c}'),
                            b'u' => {
                                let h = std::str::from_utf8(b.get(*i..*i + 4).ok_or("short \\u")?).map_err(|e| e.to_string())?;
                                *i += 4;
                                out.push(char::from_u32(u32::from_str_radix(h, 16).map_err(|e| e.to_string())?).unwrap_or('\u{fffd}'));
                            }
                            other => out.push(other as char),
                        }
                    }
                    _ => {
                        // Copy the whole UTF-8 sequence.
                        let start = *i - 1;
                        let len = if c < 0x80 { 1 } else if c >= 0xf0 { 4 } else if c >= 0xe0 { 3 } else { 2 };
                        let end = (start + len).min(b.len());
                        out.push_str(&String::from_utf8_lossy(&b[start..end]));
                        *i = end;
                    }
                }
            }
            Err("unterminated string".into())
        }
        Some(b't') if b[*i..].starts_with(b"true") => {
            *i += 4;
            Ok(Json::Bool(true))
        }
        Some(b'f') if b[*i..].starts_with(b"false") => {
            *i += 5;
            Ok(Json::Bool(false))
        }
        Some(b'n') if b[*i..].starts_with(b"null") => {
            *i += 4;
            Ok(Json::Null)
        }
        Some(_) => {
            let start = *i;
            while *i < b.len() && (b[*i].is_ascii_digit() || b"+-.eE".contains(&b[*i])) {
                *i += 1;
            }
            std::str::from_utf8(&b[start..*i]).ok().and_then(|t| t.parse().ok()).map(Json::Num).ok_or(format!("value expected at {start}"))
        }
        None => Err("value expected at the end".into()),
    }
}

// ───────────────────────────── the table ─────────────────────────────

/// A town statue from towns.json: (town name, region, x, y, z).
type Statue = (String, i64, f64, f64, f64);

fn statues(towns: &Json) -> BTreeMap<i64, Statue> {
    let mut out = BTreeMap::new();
    if let Json::Arr(list) = towns {
        for t in list {
            let Some(g) = t.get("services").and_then(|s| s.get("gate")) else { continue };
            let n = |k: &str| g.get(k).and_then(Json::num);
            if let (Some(r), Some(region), Some(x), Some(y), Some(z)) = (n("refObjId"), n("regionId"), n("x"), n("y"), n("z")) {
                let name = t.get("name").and_then(Json::str).unwrap_or("").to_string();
                out.insert(r as i64, (name, region as i64, x, y, z));
            }
        }
    }
    out
}

/// What kind of teleporter a code name is (for the player's labels).
fn kind(code: &str, statue: bool) -> &'static str {
    if statue {
        "statue"
    } else if code.contains("FERRY") {
        "ferry"
    } else if code.contains("FLYSHIP") {
        "airship"
    } else if code.contains("TUNNEL") {
        "tunnel"
    } else {
        "guide"
    }
}

fn g(v: f64) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

/// The table, as text, from the four game files' rows and towns.json.
pub fn generate(data: &[Row], links: &[Row], npcs: &[Row], buildings: &[Row], towns: &Json) -> Result<String, String> {
    let statues = statues(towns);
    // Object positions: guides from npcpos.txt (the first row of a reference), buildings from
    // teleportbuilding.txt (fortress gates known as such).
    let mut npc_at: BTreeMap<i64, (i64, f64, f64, f64)> = BTreeMap::new();
    for r in npcs {
        npc_at.entry(int(r, 0)).or_insert((int(r, 1), num(r, 2), num(r, 3), num(r, 4)));
    }
    let mut building: BTreeMap<i64, (bool, i64, f64, f64)> = BTreeMap::new();
    for r in buildings {
        let fortress = (9..=12).map(|c| int(r, c)).collect::<Vec<_>>() == [4, 1, 1, 1];
        building.insert(int(r, 1), (fortress, int(r, 41), num(r, 43), num(r, 45)));
    }
    let mut out = String::new();
    out.push_str("# Teleporters and ferries of the game, generated by tools/teleport_table.rs from the game's\n");
    out.push_str("# teleportdata.txt, teleportlink.txt, npcpos.txt and teleportbuilding.txt, with the statues' places\n");
    out.push_str("# from src/towns.json. Do not edit; generate it again.\n");
    out.push_str("# T id ref code kind town region x y z landing-region landing-x landing-y landing-z landing-radius return-point\n");
    let mut kept: BTreeMap<i64, bool> = BTreeMap::new();
    let mut rows = vec![];
    for r in data {
        let (id, reference, world, landing) = (int(r, 1), int(r, 3), int(r, 12), int(r, 5));
        if reference == 0 || world != 1 || landing < 0 || LEFT_OUT.contains(&(id as u32)) {
            continue;
        }
        let code = col(r, 2);
        // Where the object stands.
        let (statue, town, at) = if let Some((name, region, x, y, z)) = statues.get(&reference) {
            (true, name.clone(), (*region, *x, *y, *z))
        } else if let Some((fortress, region, x, z)) = building.get(&reference) {
            if *fortress {
                continue;
            }
            // A building without a ground height (its own y is the model's): unknown, 0.
            (true, String::new(), (*region, *x, 0.0, *z))
        } else if let Some(p) = npc_at.get(&reference) {
            (false, String::new(), *p)
        } else {
            continue;
        };
        if at.0 <= 0 || at.0 & 0x8000 != 0 {
            continue;
        }
        kept.insert(id, landing > 0);
        rows.push(format!(
            "T\t{id}\t{reference}\t{code}\t{}\t{}\t{}\t{}\t{}\t{}\t{landing}\t{}\t{}\t{}\t{}\t{}\n",
            kind(code, statue),
            if town.is_empty() { "-".to_string() } else { town.replace(['\t', ' '], "_") },
            at.0,
            g(at.1),
            g(at.2),
            g(at.3),
            g(num(r, 6)),
            g(num(r, 7)),
            g(num(r, 8)),
            g(num(r, 9)),
            int(r, 10)
        ));
    }
    for r in rows {
        out.push_str(&r);
    }
    out.push_str("# L from to fee min-level max-level no-transport (levels 0 0: any)\n");
    for r in links {
        let (from, to) = (int(r, 1), int(r, 2));
        if !kept.contains_key(&from) || kept.get(&to) != Some(&true) {
            continue;
        }
        let (mut min, mut max, mut no_transport) = (0, 0, 0);
        for k in 0..5 {
            let c = 6 + 3 * k;
            match int(r, c) {
                1 => {
                    min = int(r, c + 1);
                    max = int(r, c + 2);
                }
                2 => no_transport = 1,
                _ => {}
            }
        }
        out.push_str(&format!("L\t{from}\t{to}\t{}\t{min}\t{max}\t{no_transport}\n", int(r, 3)));
    }
    Ok(out)
}

/// The table from a folder with the four game files and towns.json's text.
pub fn generate_from(folder: &Path, towns_json: &str) -> Result<String, String> {
    let read = |name: &str, in_use: bool| std::fs::read(folder.join(name)).map(|b| read_rows(&b, in_use)).map_err(|e| format!("{name}: {e}"));
    let towns = parse_json(towns_json).map_err(|e| format!("towns.json: {e}"))?;
    generate(&read("teleportdata.txt", true)?, &read("teleportlink.txt", true)?, &read("npcpos.txt", false)?, &read("teleportbuilding.txt", true)?, &towns)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: {} <textdata folder> <towns.json> [output]", args.first().map(String::as_str).unwrap_or("teleport_table"));
        std::process::exit(2);
    }
    let towns = std::fs::read_to_string(&args[2]).unwrap_or_else(|e| {
        eprintln!("{}: {e}", args[2]);
        std::process::exit(1)
    });
    match generate_from(Path::new(&args[1]), &towns) {
        Ok(text) => match args.get(3) {
            Some(out) => std::fs::write(out, text).unwrap_or_else(|e| {
                eprintln!("{out}: {e}");
                std::process::exit(1)
            }),
            None => print!("{text}"),
        },
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}
