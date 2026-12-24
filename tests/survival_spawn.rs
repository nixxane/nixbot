//! Release protocol 33 (opensro character-spawn.ts / simulation/monster.go): scaled solo
//! Survival Arena monster spawns set mask bit 2 and append [u8 level][u32 max_hp].

use nix_native::{
    client::RELEASE_PROTOCOL,
    refs::{self, RefView},
    wire::Pos,
    world::spawn_row,
};

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.add_entry(&serde_json::json!({
        "refObjSnapshot": [
            { "refObjId": 1933, "kind": "monster", "tidWord": 0xc6, "name": "ArenaMob", "codename": "MOB_ARENA", "level": 90 }
        ]
    }));
    r
}

fn spawn_bytes(mask: u8, attack_flags: Option<u32>, arena: Option<(u8, u32)>, grade: u8, single: Option<u8>) -> Vec<u8> {
    let pos = Pos { region: 32777, x: 100.0, y: 0.0, z: 0.0 };
    let mut p = Vec::new();
    p.extend_from_slice(&1933u32.to_le_bytes());
    p.extend_from_slice(&400_001u32.to_le_bytes());
    p.extend_from_slice(&pos.region.to_le_bytes());
    p.extend_from_slice(&pos.x.to_le_bytes());
    p.extend_from_slice(&pos.y.to_le_bytes());
    p.extend_from_slice(&pos.z.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    p.extend_from_slice(&[0u8; 5]);
    p.extend_from_slice(&[1, 0, 0]);
    p.extend_from_slice(&16.0f32.to_le_bytes());
    p.extend_from_slice(&50.0f32.to_le_bytes());
    p.extend_from_slice(&0f32.to_le_bytes());
    p.push(0); // skills count
    p.push(mask);
    if mask & 1 != 0 {
        p.extend_from_slice(&0u16.to_le_bytes()); // empty custom name
    }
    if let Some(flags) = attack_flags {
        p.extend_from_slice(&flags.to_le_bytes());
    }
    if let Some((level, max_hp)) = arena {
        p.push(level);
        p.extend_from_slice(&max_hp.to_le_bytes());
    }
    p.push(grade);
    if let Some(b) = single {
        p.push(b);
    }
    p
}

#[test]
fn protocol_33_is_checked_and_arena_monster_spawns_decode() {
    const { assert!(RELEASE_PROTOCOL >= 33) };
    let r = refs();

    // Scaled solo arena spawn: mask 5 (name bit + arena bit), level 104, max_hp 29751, grade 3.
    let arena_row = spawn_bytes(5, None, Some((104, 29_751)), 3, None);
    let (gid, ent) = spawn_row(&arena_row, false, &r).unwrap().unwrap();
    assert_eq!(gid, 400_001);
    assert_eq!(ent.rarity, 3);
    assert_eq!(ent.attack_flags, 0x10);

    // Mask 7 (name + attackFlags + arena) in a single spawn (0x3015) with attack_flags = 0.
    let single_row = spawn_bytes(7, Some(0), Some((104, 29_751)), 2, Some(0));
    let (_, single_ent) = spawn_row(&single_row, true, &r).unwrap().unwrap();
    assert_eq!(single_ent.rarity, 2);
    assert_eq!(single_ent.attack_flags, 0);

    // Truncated arena stats or zero level/maxHp must fail.
    let truncated = spawn_bytes(5, None, Some((104, 29_751)), 3, None);
    assert!(spawn_row(&truncated[..truncated.len() - 3], false, &r).is_err());
    assert!(spawn_row(&spawn_bytes(5, None, Some((0, 29_751)), 3, None), false, &r).is_err());
    assert!(spawn_row(&spawn_bytes(5, None, Some((104, 0)), 3, None), false, &r).is_err());

    // Native monster spawn without arena bit keeps its original layout.
    let native_row = spawn_bytes(1, None, None, 0, None);
    let (_, native_ent) = spawn_row(&native_row, false, &r).unwrap().unwrap();
    assert_eq!(native_ent.rarity, 0);
}
