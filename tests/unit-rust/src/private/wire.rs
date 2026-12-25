use super::*;

fn edit(range: Range<usize>, value: &str) -> (Range<usize>, Vec<u8>) {
    (range, value.as_bytes().to_vec())
}
fn applied(body: &str, edits: Edits) -> String {
    String::from_utf8(apply(body.as_bytes(), edits)).unwrap()
}

#[test]
fn insertions_precede_a_replacement_at_the_same_byte_in_their_own_order() {
    for (edits, want) in [
        (vec![edit(1..4, "NEW"), edit(1..1, "a,")], "{a,NEW}"),
        (
            vec![edit(1..1, "a,"), edit(1..4, "NEW"), edit(1..1, "b,")],
            "{a,b,NEW}",
        ),
        (vec![edit(4..4, "z"), edit(1..4, "NEW")], "{NEWz}"),
        (vec![edit(0..5, "[]")], "[]"),
        (vec![edit(5..5, " "), edit(0..0, " ")], " {old} "),
    ] {
        assert_eq!(applied("{old}", edits), want);
    }
}

#[test]
fn overlapping_or_invalid_edits_return_the_original_bytes() {
    let body = r#"{"a":[1,2]}"#;
    for edits in [
        vec![edit(5..10, "[]"), edit(6..7, "3")],
        vec![edit(5..10, "[]"), edit(5..10, "{}")],
        vec![edit(5..10, "[]"), edit(9..11, "x")],
        // An insertion inside a value that another edit replaces.
        vec![edit(5..10, "[]"), edit(6..6, "0,")],
        vec![edit(0..1, "["), edit(5..99, "x")],
        vec![edit(99..99, "x")],
    ] {
        assert_eq!(applied(body, edits), body);
    }
}
