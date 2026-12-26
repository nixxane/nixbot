//! The game's answer to selecting something (0xB45A): which services an NPC grants. Since the game
//! update of 2026-12-04 a merchant bound to a fortress town (Jangan, Donwhang, Hotan) adds its tax
//! rate after the usual 11 bytes (OpenSRO action/select.go, "A merchant bound to a fortress ends with
//! its tax ratio"); read as an unknown length, its services were 0 and every town round in those
//! towns skipped the blacksmith and the potion merchant.

use nix_native::{
    refs::{self, RefView},
    world::World,
};

/// [1][gid][0][u32 capabilities][u8 event], then the extra words some NPCs carry.
fn npc_answer(gid: u32, caps: u32, extra: &[u8]) -> Vec<u8> {
    let mut p = vec![1];
    p.extend_from_slice(&gid.to_le_bytes());
    p.push(0);
    p.extend_from_slice(&caps.to_le_bytes());
    p.push(0);
    p.extend_from_slice(extra);
    p
}

#[test]
fn npc_services_with_and_without_the_fortress_tax() {
    let r = RefView::new(refs::empty());
    let mut w = World::default();

    // An NPC in an ordinary town: 11 bytes.
    w.apply(0xB45A, &npc_answer(0x30d65, 0x09, &[]), &r);
    assert_eq!((w.target, w.target_caps, w.target_tax), (Some(0x30d65), 0x09, 0));

    // The Hotan blacksmith and potion merchant now: the same, then a u16 tax of 5 %.
    w.apply(0xB45A, &npc_answer(0x30d66, 0x0d, &5u16.to_le_bytes()), &r);
    assert_eq!((w.target, w.target_caps), (Some(0x30d66), 0x0d), "a fortress merchant keeps its services");

    // A gate pulley (a u16 state before the event byte) and the Battle Arena manager (a u16 state
    // after it): the same place for the services.
    w.apply(0xB45A, &npc_answer(0x30d67, 0x10_0000, &[7, 0]), &r);
    assert_eq!(w.target_caps, 0x10_0000);

    // A monster: [1][gid][u8 mask=1][u32 hp][u32 flags]. No services, and its HP is not read as them.
    let mut m = vec![1];
    m.extend_from_slice(&0x40000u32.to_le_bytes());
    m.push(1);
    m.extend_from_slice(&5000u32.to_le_bytes());
    m.extend_from_slice(&0u32.to_le_bytes());
    w.apply(0xB45A, &m, &r);
    assert_eq!((w.target, w.target_caps), (Some(0x40000), 0));
}

/// A teleport (0x3369, also a revive in town) drops the selection: kept, the airship dock ridden
/// before still counted as selected when the character walked back to it, no select went out and
/// the server refused every portal request (code 2) until something else was selected.
#[test]
fn a_teleport_drops_the_selection() {
    let r = RefView::new(refs::empty());
    let mut w = World::default();
    w.apply(0xB45A, &npc_answer(0x30d9b, 0x80, &[]), &r);
    assert_eq!(w.target, Some(0x30d9b));
    w.apply(0x3369, &[0, 0], &r);
    assert_eq!((w.target, w.target_caps), (None, 0));
}

/// A teleport also ends the walk under way: kept, advance() dragged the position the server gave
/// after an airship ride back along the walk to the departure dock, and the trip planned the ride
/// just taken again ("the airship dock is not in view", every 25 s).
#[test]
fn a_teleport_drops_the_walk_under_way() {
    let r = RefView::new(refs::empty());
    let mut w = World::default();
    let a = nix_native::wire::Pos { region: 0x5e79, x: 500.0, y: 0.0, z: 100.0 };
    let b = nix_native::wire::Pos { x: 600.0, ..a };
    w.me_segment = Some((a, b, std::time::Instant::now(), std::time::Duration::from_secs(10)));
    w.apply(0x3369, &[0, 0], &r);
    assert!(w.me_segment.is_none());
}
