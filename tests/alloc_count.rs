//! The counting allocator nix-fleet runs on: status.json's heap in use is its count, on every system.

use nix_native::sys::{self, Counting};

#[global_allocator]
static ALLOC: Counting<std::alloc::System> = Counting(std::alloc::System);

#[test]
fn bytes_held_are_counted_and_freed_ones_are_not() {
    let before = sys::in_use().expect("this test binary runs on the counting allocator");
    let mut v: Vec<u8> = Vec::with_capacity(8 << 20);
    v.push(1);
    let held = sys::in_use().unwrap();
    assert!(held >= before + (8 << 20), "{before} → {held}");
    // A grown block counts its new size, not both.
    v.reserve_exact(24 << 20);
    let grown = sys::in_use().unwrap();
    assert!(grown >= before + (24 << 20) && grown < before + (40 << 20), "{before} → {grown}");
    drop(v);
    let after = sys::in_use().unwrap();
    assert!(after < before + (1 << 20), "{before} → {after}");
    // In MB (one decimal): a block held makes the heap in use show.
    let held = vec![1u8; 2 << 20];
    let (used, kept) = sys::heap().unwrap();
    assert!(used >= 2.0, "{used}");
    drop(held);
    // Beyond the heap in use the process's anonymous memory is known on Linux only.
    assert_eq!(kept.is_some(), cfg!(target_os = "linux"));
}
