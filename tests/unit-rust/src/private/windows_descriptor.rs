//! The returned byte count, ACL size and ACE sizes are three separate bounds.
use super::*;

// Self-relative SD, owner S-1-5-18 at byte 20, empty DACL at byte 32.
const EMPTY: [u32; 10] = [0x8004_0001, 20, 0, 0, 32, 0x101, 5 << 24, 18, 0x80002, 0];

#[test]
fn an_empty_dacl_denies_access_while_null_or_absent_grants_it() {
    let access = parse(&EMPTY, 40).unwrap();
    assert!(!access.unrestricted && access.entries.is_empty());
    assert!(access.owner == Sid::system());
    let mut null = EMPTY;
    null[4] = 0;
    assert!(parse(&null, 32).unwrap().unrestricted);
    let mut absent = EMPTY;
    absent[0] &= !(u32::from(SE_DACL_PRESENT) << 16);
    assert!(parse(&absent, 40).unwrap().unrestricted);
}

#[test]
fn a_truncated_descriptor_cannot_borrow_the_spare_buffer() {
    for used in [0, 16, 19, 20, 24, 32, 36, 39, 41, 44] {
        assert!(parse(&EMPTY, used).is_err(), "{used}");
    }
    for (index, value) in [
        (1, 0),
        (1, 21),
        (4, 31),
        (5, 0x102),
        (5, 0x1001),
        (8, 0x40002),
        (8, 0xc0002),
    ] {
        let mut invalid = EMPTY;
        invalid[index] = value;
        assert!(parse(&invalid, 40).is_err(), "{index} {value}");
    }
}

#[test]
fn entry_count_and_sizes_must_fit_the_acl_even_with_an_adjacent_sid() {
    let mut descriptor = EMPTY.to_vec();
    descriptor[9] = 1;
    descriptor.extend(Ace::grant(&Sid::system(), 0x123, 0).0);
    assert!(parse(&descriptor, 60).is_err());
    descriptor[8] = (28 << 16) | 2;
    let access = parse(&descriptor, 60).unwrap();
    assert_eq!(
        access.entries[0].allowed(),
        Some((Sid::system().words(), 0x123))
    );
    for size in [0, 3, 18, 24, 65532] {
        descriptor[10] = size << 16;
        assert!(parse(&descriptor, 60).is_err(), "{size}");
    }
}
