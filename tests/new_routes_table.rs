//! The teleporter table (SPEC 6.1): the generator (tools/teleport_table.rs) on the game's own files
//! in GAMEDATA/, and the generated src/teleports.txt as travel.rs reads it.
//!
//! `cargo test --test new_routes_table -- --ignored write_the_table` writes src/teleports.txt again
//! from GAMEDATA/.

#[path = "../tools/teleport_table.rs"]
#[allow(dead_code)]
mod table;

use std::path::PathBuf;

use nix_native::travel;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn gamedata() -> Option<PathBuf> {
    let d = root().join("GAMEDATA");
    d.join("teleportdata.txt").exists().then_some(d)
}

fn towns() -> String {
    std::fs::read_to_string(root().join("src").join("towns.json")).unwrap()
}

/// The ids and links of a generated table.
fn parse(text: &str) -> (Vec<u32>, Vec<(u32, u32, u64, u32, u32, bool)>) {
    let (mut ids, mut links) = (vec![], vec![]);
    for l in text.lines() {
        let c: Vec<&str> = l.split('\t').collect();
        match c.first() {
            Some(&"T") => ids.push(c[1].parse().unwrap()),
            Some(&"L") => links.push((c[1].parse().unwrap(), c[2].parse().unwrap(), c[3].parse().unwrap(), c[4].parse().unwrap(), c[5].parse().unwrap(), c[6] == "1")),
            _ => {}
        }
    }
    (ids, links)
}

fn expected_ids() -> Vec<u32> {
    (1..=11).chain(16..=26).chain(28..=39).collect()
}

fn check_counts(text: &str) {
    let (ids, links) = parse(text);
    assert_eq!(ids, expected_ids(), "34 teleporters: 1 to 11, 16 to 26, 28 to 39");
    for absent in [12, 13, 14, 15, 27, 40, 41, 48, 125] {
        assert!(!ids.contains(&absent), "{absent}");
    }
    assert_eq!(links.len(), 56);
    let statues = [1, 2, 11, 25, 34];
    let at = |fee: u64| links.iter().filter(|l| l.2 == fee).collect::<Vec<_>>();
    assert_eq!(at(5000).len(), 8);
    assert!(at(5000).iter().all(|l| statues.contains(&l.0) && statues.contains(&l.1)), "5000 only between statues");
    assert_eq!(at(10).len(), 18);
    assert!(at(10).iter().all(|l| l.3 == 1 && l.4 == 20), "10 gold: levels 1 to 20");
    assert_eq!(at(500).len(), 30);
    assert_eq!(at(500).iter().filter(|l| l.5).count(), 28, "28 of the 500 gold links not with a transport");
    assert_eq!(at(5000).len() + at(10).len() + at(500).len(), 56);
}

#[test]
fn the_generator_makes_the_table_from_the_game_files() {
    let Some(dir) = gamedata() else {
        eprintln!("skipped: GAMEDATA/ (the game's text files) is not here, so the generator is not run; the generated table is checked by the next test");
        return;
    };
    let text = table::generate_from(&dir, &towns()).expect("the generator");
    check_counts(&text);
    let out = root().join("src").join("teleports.txt");
    // Line endings aside (a checkout may turn them).
    let lines = |s: &str| s.lines().map(|l| l.trim_end_matches('\r').to_string()).collect::<Vec<_>>();
    assert_eq!(lines(&std::fs::read_to_string(&out).unwrap()), lines(&text), "src/teleports.txt is the generator's output");
}

/// Writes src/teleports.txt from GAMEDATA/ (run by hand: `cargo test --test new_routes_table --
/// --ignored write_the_table`; the same as building and running tools/teleport_table.rs).
#[test]
#[ignore = "writes src/teleports.txt: run by hand when the game files change"]
fn write_the_table() {
    let dir = gamedata().expect("GAMEDATA/ with the game's text files");
    let text = table::generate_from(&dir, &towns()).expect("the generator");
    check_counts(&text);
    std::fs::write(root().join("src").join("teleports.txt"), text).unwrap();
}

#[test]
fn the_generated_table_has_the_counts_and_samples() {
    let text = include_str!("../src/teleports.txt");
    check_counts(text);
    // 1: Jangan's statue, reference 2094 at 25000 (1254, 1374) as towns.json has it, landing 25000 (969, 0, 1369).
    let t1 = travel::teleporter(1).expect("1");
    assert_eq!(t1.ref_id(), 2094);
    let p = t1.pos();
    assert_eq!((p.region, p.x, p.z), (25000, 1254.0, 1374.0));
    assert!((p.y - -32.52).abs() < 0.01, "the ground height from towns.json: {p:?}");
    let l = t1.landing();
    assert_eq!((l.region, l.x, l.y, l.z), (25000, 969.0, 0.0, 1369.0));
    // 1 to 2 costs 5000.
    let (_, links) = parse(text);
    assert!(links.contains(&(1, 2, 5000, 0, 0, false)));
    // 3: reference 2011 at 24993 (362.3, 72.5, 1761.3), landing 24993 (560, 140, 1460); 3 to 9 costs 500.
    let t3 = travel::teleporter(3).unwrap();
    assert_eq!(t3.ref_id(), 2011);
    let p = t3.pos();
    assert_eq!(p.region, 24993);
    assert!((p.x - 362.3).abs() < 0.01 && (p.y - 72.48).abs() < 0.01 && (p.z - 1761.33).abs() < 0.01, "{p:?}");
    let l = t3.landing();
    assert_eq!((l.region, l.x, l.y, l.z), (24993, 560.0, 140.0, 1460.0));
    assert!(links.iter().any(|l| (l.0, l.1, l.2) == (3, 9, 500)));
    // 20: reference 5901 at 24185 (615.5, 2134.7, 27.1), landing 23929 (862, 2105, 1623); it leads to 22, 23 and 37.
    let t20 = travel::teleporter(20).unwrap();
    assert_eq!(t20.ref_id(), 5901);
    let p = t20.pos();
    assert_eq!(p.region, 24185);
    assert!((p.x - 615.54).abs() < 0.01 && (p.y - 2134.74).abs() < 0.01 && (p.z - 27.1).abs() < 0.01, "{p:?}");
    let l = t20.landing();
    assert_eq!((l.region, l.x, l.y, l.z), (23929, 862.0, 2105.0, 1623.0));
    let mut from20: Vec<u32> = links.iter().filter(|l| l.0 == 20).map(|l| l.1).collect();
    from20.sort();
    assert_eq!(from20, vec![22, 23, 37]);
    // Absent: the thieves' den, the dungeon gates, the fortress gates and the other world.
    for id in [12, 13, 14, 15, 27, 40, 41, 42, 43, 48, 49, 125, 135] {
        assert!(travel::teleporter(id).is_none(), "{id}");
    }
    for id in expected_ids() {
        let t = travel::teleporter(id).unwrap();
        let d = t.pos().dist(&t.landing());
        // A landing is 30 to 670 from its teleporter where both are in one place (a few land elsewhere).
        assert!(d.is_some(), "{id}");
    }
}
