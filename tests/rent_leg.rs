//! Release protocol 21 (opensro #4352, rentrefs.go): every equipment row of a rental kind carries
//! an 8-byte rent deadline after its magic options; other references carry none.

use nix_native::{
    refs::{self, ItemFields, ItemRef, RefView},
    wire::Rd,
    world::item_body,
};

fn body(ref_id: u32, rent_leg: bool) -> Vec<u8> {
    let mut b = ref_id.to_le_bytes().to_vec();
    b.push(3); // plus
    b.extend(7u64.to_le_bytes()); // variance
    b.extend(55u32.to_le_bytes()); // durability
    b.push(1); // one magic option
    b.extend(9u64.to_le_bytes());
    if rent_leg {
        b.extend(0u64.to_le_bytes()); // a permanent row writes 0
    }
    b.extend(0xABCDu16.to_le_bytes()); // what follows the body
    b
}

#[test]
fn a_rental_kind_body_reads_its_rent_leg() {
    let mut r = RefView::new(refs::empty());
    let gear = |rent| ItemRef { type_flags: 0x2C, name: "Hat".into(), codename: "ITEM_X".into(), params: [0; 4], fields: ItemFields { rent, ..Default::default() } };
    r.local.items.insert(500, gear(true));
    r.local.items.insert(501, gear(false));
    for (id, leg) in [(500, true), (501, false)] {
        let b = body(id, leg);
        let mut rd = Rd::new(&b);
        let slot = item_body(&mut rd, &r).unwrap().unwrap();
        assert_eq!((slot.plus, slot.durability, slot.magic.len()), (3, Some(55), 1));
        assert_eq!(rd.u16().unwrap(), 0xABCD, "ref {id}: the next field reads right after the body");
    }
}
