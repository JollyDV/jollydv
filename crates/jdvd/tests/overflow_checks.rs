//! Integer overflow panics in every build profile, release included: the workspace's release profile keeps
//! `overflow-checks` on.

use std::hint::black_box;

#[test]
fn integer_overflow_panics() {
    let sum = std::panic::catch_unwind(|| black_box(u32::MAX) + black_box(1));
    assert!(sum.is_err(), "u32::MAX + 1 wrapped to {sum:?}");
}
