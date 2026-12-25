//! Release protocols 30 and 31 (opensro item/wire/binding.go): the top four bits of an item body's
//! reference mark a bound item, the fifth one with sockets; the reference is the low 27 bits.

use nix_native::{
    refs::{self, ItemFields, ItemRef, RefView},
    wire::Rd,
    world::{item_body, MARK_ACCOUNT, MARK_BOUND, MARK_FOREIGN, MARK_RESALE, MARK_SOCKETS, REF_MASK},
};

const SWORD: u32 = 500;
const POTION: u32 = 501;

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    let it = |tf| ItemRef { type_flags: tf, name: "Item".into(), codename: "ITEM_X".into(), params: [0; 4], fields: ItemFields::default() };
    r.local.items.insert(SWORD, it(0x2C)); // equipment
    r.local.items.insert(POTION, it(0x08EC)); // a stackable potion
    r
}

fn sword(raw: u32) -> Vec<u8> {
    let mut b = raw.to_le_bytes().to_vec();
    b.push(3); // plus
    b.extend(7u64.to_le_bytes()); // variance
    b.extend(55u32.to_le_bytes()); // durability
    b.push(0); // no magic options
    b.extend(0xABCDu16.to_le_bytes()); // what follows the body
    b
}

#[test]
fn a_marked_reference_reads_as_the_same_item() {
    let r = refs();
    let plain = {
        let b = sword(SWORD);
        item_body(&mut Rd::new(&b), &r).unwrap().unwrap()
    };
    assert_eq!((plain.ref_id, plain.marks, plain.bound()), (SWORD, 0, false));
    // Every mark alone and together.
    for bits in 1u32..16 {
        let marks = bits << 28;
        let b = sword(SWORD | marks);
        let mut rd = Rd::new(&b);
        let s = item_body(&mut rd, &r).unwrap().unwrap();
        assert_eq!(s.ref_id, SWORD, "marks {marks:#x}");
        assert_eq!(s.marks, marks);
        assert_eq!(s.bound(), marks & MARK_BOUND != 0);
        assert_eq!((s.plus, s.durability, s.variance), (plain.plus, plain.durability, plain.variance));
        assert_eq!(rd.u16().unwrap(), 0xABCD, "marks {marks:#x}: the next field reads right after the body");
    }
    assert_eq!([MARK_BOUND, MARK_ACCOUNT, MARK_FOREIGN, MARK_RESALE, MARK_SOCKETS].iter().fold(0, |a, m| a | m), !REF_MASK);
}

#[test]
fn sockets_end_the_body_of_marked_equipment() {
    let r = refs();
    let mut b = sword(SWORD | MARK_SOCKETS | MARK_BOUND);
    let tail = b.split_off(b.len() - 2);
    b.extend([2, 0, 0, 0, 0, 0, 0, 2, 4, 3, 2, 1, 5]); // two sockets: an empty one, one with a stone
    b.extend(tail);
    let mut rd = Rd::new(&b);
    let s = item_body(&mut rd, &r).unwrap().unwrap();
    assert_eq!((s.ref_id, s.plus, s.durability, s.bound()), (SWORD, 3, Some(55), true));
    assert_eq!(rd.u16().unwrap(), 0xABCD);
}

#[test]
fn marks_on_a_stack_and_on_an_empty_slot() {
    let r = refs();
    let mut b = (POTION | MARK_BOUND | MARK_ACCOUNT).to_le_bytes().to_vec();
    b.extend(1000u16.to_le_bytes());
    let s = item_body(&mut Rd::new(&b), &r).unwrap().unwrap();
    assert_eq!((s.ref_id, s.qty, s.bound()), (POTION, 1000, true));
    // Marks alone are not an item: the slot is empty.
    let b = MARK_BOUND.to_le_bytes();
    assert!(item_body(&mut Rd::new(&b), &r).unwrap().is_none());
    // An unknown reference still fails, by its real number.
    let b = (999u32 | MARK_BOUND).to_le_bytes();
    let e = item_body(&mut Rd::new(&b), &r).unwrap_err().to_string();
    assert!(e.contains("999"), "{e}");
}
