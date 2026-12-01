//! Client→server gameplay commands, as the real client encodes them (spec: gameplay worker at 71bdff05).

use crate::wire::Pos;

pub type Frame = (u16, Vec<u8>);

/// Opcode 9 PredictedMove: [u8 envelope=1][u32 id][u8 mode=1][u16 region][i16 x][i16 y][i16 z].
/// `id` must strictly increase per transport session, starting at 1.
pub fn move_to(id: u32, to: Pos) -> Frame {
    let to = canonical(to);
    let mut p = vec![1];
    p.extend_from_slice(&id.to_le_bytes());
    p.push(1);
    p.extend_from_slice(&to.region.to_le_bytes());
    for v in [to.x, to.y, to.z] {
        p.extend_from_slice(&(v.trunc() as i16).to_le_bytes());
    }
    (0x0009, p)
}

/// Outdoor positions re-expressed in the region that contains them (x, z in 0..1920).
pub fn canonical(p: Pos) -> Pos {
    if p.region & 0x8000 != 0 {
        return p;
    }
    let mut sx = (p.region & 0xff) as i32;
    let mut sz = ((p.region >> 8) & 0x7f) as i32;
    let (mut x, mut z) = (p.x, p.z);
    while x < 0.0 {
        x += 1920.0;
        sx -= 1;
    }
    while x >= 1920.0 {
        x -= 1920.0;
        sx += 1;
    }
    while z < 0.0 {
        z += 1920.0;
        sz -= 1;
    }
    while z >= 1920.0 {
        z -= 1920.0;
        sz += 1;
    }
    Pos { region: ((sz.clamp(0, 127) as u16) << 8) | sx.clamp(0, 255) as u16, x, y: p.y, z }
}

/// A point `step` units from `from` toward `to` (outdoor world space), in canonical form.
pub fn toward(from: &Pos, to: &Pos, step: f32) -> Pos {
    let gx = |p: &Pos| (p.region & 0xff) as f32 * 1920.0 + p.x;
    let gz = |p: &Pos| ((p.region >> 8) & 0x7f) as f32 * 1920.0 + p.z;
    let (dx, dz) = (gx(to) - gx(from), gz(to) - gz(from));
    let d = (dx * dx + dz * dz).sqrt();
    if d <= step || d == 0.0 {
        return canonical(*to);
    }
    let k = step / d;
    canonical(Pos { region: from.region, x: from.x + dx * k, y: from.y, z: from.z + dz * k })
}

/// 0x7552 one stat point on INT (0x727A on STR): an empty request (statwire.go).
pub fn stat_int() -> Frame {
    (0x7552, vec![])
}
pub fn stat_str() -> Frame {
    (0x727A, vec![])
}

/// 0x7165 raise a mastery one level: [u32 mastery][u8 1] (the server refuses any other amount).
pub fn raise_mastery(id: u32) -> Frame {
    let mut p = id.to_le_bytes().to_vec();
    p.push(1);
    (0x7165, p)
}

/// 0x72CB learn a skill (or its next level): [u32 skill].
pub fn learn_skill(id: u32) -> Frame {
    (0x72CB, id.to_le_bytes().to_vec())
}

/// 0x720D make the selected teleport statue the return point: [u32 gid] (rebirth.go).
pub fn appoint_return(gid: u32) -> Frame {
    (0x720D, gid.to_le_bytes().to_vec())
}

/// 0x745A select: [u32 gid].
pub fn select(gid: u32) -> Frame {
    (0x745A, gid.to_le_bytes().to_vec())
}

/// 0x72CD normal attack: 01 01 01 [u32 gid].
pub fn attack(gid: u32) -> Frame {
    let mut p = vec![1, 1, 1];
    p.extend_from_slice(&gid.to_le_bytes());
    (0x72CD, p)
}

/// 0x72CD skill: 01 04 [u32 skill] 00 (no target) | 01 [u32 gid].
pub fn skill(id: u32, target: Option<u32>) -> Frame {
    let mut p = vec![1, 4];
    p.extend_from_slice(&id.to_le_bytes());
    match target {
        Some(g) => {
            p.push(1);
            p.extend_from_slice(&g.to_le_bytes());
        }
        None => p.push(0),
    }
    (0x72CD, p)
}

/// 0x72CD pickup: 01 02 01 [u32 gid].
pub fn pickup(gid: u32) -> Frame {
    let mut p = vec![1, 2, 1];
    p.extend_from_slice(&gid.to_le_bytes());
    (0x72CD, p)
}

/// 0x72CD cancel the open action: 02.
pub fn cancel() -> Frame {
    (0x72CD, vec![2])
}

/// 0x72DD cancel a return scroll's cast: empty (v1.150 6FFE50; the server's returnscroll.go
/// HandleReturnCancel resets channel 11, the scroll stays spent).
pub fn return_cancel() -> Frame {
    (0x72DD, vec![])
}

/// 0x75BD use item: [u8 slot][u16 typeFlags].
pub fn use_item(slot: u8, type_flags: u32) -> Frame {
    let mut p = vec![slot];
    p.extend_from_slice(&(type_flags as u16).to_le_bytes());
    (0x75BD, p)
}

/// 0x7367 chat request (chat.ts request): [channel][key 255]([u16 n][target utf-8] for a whisper)
/// [u16 units][utf-16 text].
pub fn chat(channel: u8, target: &str, text: &str) -> Frame {
    let mut p = vec![channel, crate::world::CHAT_RECEIPT_KEY];
    if channel == 2 {
        p.extend_from_slice(&(target.len() as u16).to_le_bytes());
        p.extend_from_slice(target.as_bytes());
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    p.extend_from_slice(&(units.len() as u16).to_le_bytes());
    for u in units {
        p.extend_from_slice(&u.to_le_bytes());
    }
    (0x7367, p)
}

/// 0x32DC revive: 1 = return point (town), 2 = here (level ≤ 10 only).
pub fn revive(choice: u8) -> Frame {
    (0x32DC, vec![choice])
}

/// 0x7017 motion: 2 walk, 3 run, 4 sit/stand toggle.
pub fn motion(code: u8) -> Frame {
    (0x7017, vec![code])
}

/// 0x706D inventory move: [00][u8 source][u8 destination][u16 quantity] (0 = whole stack/item).
pub fn move_item(source: u8, destination: u8) -> Frame {
    (0x706D, vec![0, source, destination, 0, 0])
}

/// 0x706D pet pickup: [0x11][u32 pet gid][u32 ground gid].
pub fn pet_pickup(pet: u32, ground: u32) -> Frame {
    let mut p = vec![0x11];
    p.extend_from_slice(&pet.to_le_bytes());
    p.extend_from_slice(&ground.to_le_bytes());
    (0x706D, p)
}

/// 0x705B pet behaviour: [u32 gid][u8 1 = band 3 | 2 = band 4][u32 mode].
pub fn pet_behavior(pet: u32, band: u32, mode: u32) -> Frame {
    let mut p = pet.to_le_bytes().to_vec();
    p.push(if band == 3 { 1 } else { 2 });
    p.extend_from_slice(&mode.to_le_bytes());
    (0x705B, p)
}

fn u32le(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// 0x7338 NPC action: open a shop ([npc][mask 0x1 | 0x800 special trade]) or the storage ([npc][4]).
pub fn npc_action(npc: u32, mask: u32) -> Frame {
    let mut p = u32le(npc).to_vec();
    p.extend_from_slice(&u32le(mask));
    (0x7338, p)
}

/// 0x74B3 release the selected NPC (closes its window).
pub fn npc_close(npc: u32) -> Frame {
    (0x74B3, u32le(npc).to_vec())
}

/// 0x72C3 storage listing request: [u32 npc][u8 0].
pub fn storage_list(npc: u32) -> Frame {
    let mut p = u32le(npc).to_vec();
    p.push(0);
    (0x72C3, p)
}

/// 0x706D buy: [8][tab][slot][u16 qty][u32 npc].
pub fn shop_buy(tab: u8, slot: u8, qty: u16, npc: u32) -> Frame {
    let mut p = vec![8, tab, slot];
    p.extend_from_slice(&qty.to_le_bytes());
    p.extend_from_slice(&u32le(npc));
    (0x706D, p)
}

/// 0x706D sell a bag slot: [9][slot][u16 qty][u32 npc].
pub fn shop_sell(slot: u8, qty: u16, npc: u32) -> Frame {
    let mut p = vec![9, slot];
    p.extend_from_slice(&qty.to_le_bytes());
    p.extend_from_slice(&u32le(npc));
    (0x706D, p)
}

/// 0x746F repair everything: [u32 npc][u8 2].
pub fn repair_all(npc: u32) -> Frame {
    let mut p = u32le(npc).to_vec();
    p.push(2);
    (0x746F, p)
}

/// 0x706D storage deposit: [2][bag slot][room slot][u32 npc].
pub fn storage_deposit(bag: u8, room: u8, npc: u32) -> Frame {
    let mut p = vec![2, bag, room];
    p.extend_from_slice(&u32le(npc));
    (0x706D, p)
}

/// 0x706D pet bag -> character bag: [0x1A][u32 pet][u8 src][u8 dst].
pub fn pet_to_bag(pet: u32, src: u8, dst: u8) -> Frame {
    let mut p = vec![0x1A];
    p.extend_from_slice(&u32le(pet));
    p.extend_from_slice(&[src, dst]);
    (0x706D, p)
}

/// 0x75BD reverse return scroll: [slot][u16 typeFlags][u8 choice] (2 = last recall point, 3 = death point).
pub fn use_reverse(slot: u8, type_flags: u32, choice: u8) -> Frame {
    let mut p = vec![slot];
    p.extend_from_slice(&(type_flags as u16).to_le_bytes());
    p.push(choice);
    (0x75BD, p)
}
