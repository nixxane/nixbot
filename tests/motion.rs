//! Our own position from move receipts (opcode 10), as movement.ts receive() follows it.

use std::time::{Duration, Instant};

use nix_native::{
    refs::{self, RefView},
    wire::Pos,
    world::World,
};

fn receipt(id: u32, server: f64, start: f64, arrive: f64, from: (f32, f32), to: (f32, f32)) -> Vec<u8> {
    format!(
        r#"{{"v":1,"id":{id},"gid":100003,"accepted":true,"serverTimeMs":{server},"world":{{"spawn":{{"regionId":23687,"x":{},"y":250,"z":{}}},"moveSegment":{{"from":{{"regionId":23687,"x":{},"y":250,"z":{}}},"startedAtMs":{start},"arrivesAtMs":{arrive}}}}}}}"#,
        to.0, to.1, from.0, from.1
    )
    .into_bytes()
}

#[test]
fn walks_along_the_receipt_segment() {
    let refs = RefView::new(refs::empty());
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.pos = Pos { region: 23687, x: 1138.0, y: 250.0, z: 153.0 };
    let t0 = Instant::now();
    // A 2 s walk from (1138,153) to (1138,353), received as it departs.
    w.apply(0x000A, &receipt(1, 1000.0, 1000.0, 3000.0, (1138.0, 153.0), (1138.0, 353.0)), &refs);
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
    w.advance(t0 + Duration::from_millis(1000));
    assert!((w.me.pos.z - 253.0).abs() < 15.0, "halfway: {:?}", w.me.pos);
    w.advance(t0 + Duration::from_millis(2500));
    assert_eq!((w.me.pos.x, w.me.pos.z), (1138.0, 353.0));
    // A receipt without a segment: the character stands at the server's pose.
    w.apply(0x000A, br#"{"v":1,"id":2,"gid":100003,"accepted":false,"error":"endpointBlocked","serverTimeMs":5000,"world":{"spawn":{"regionId":23687,"x":1000,"y":250,"z":300}}}"#, &refs);
    assert_eq!((w.me.pos.x, w.me.pos.z), (1000.0, 300.0));
}
