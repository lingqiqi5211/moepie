use super::callback_line;

#[test]
fn reject_and_drain_one_whole_line_without_losing_the_next() {
    for mut bytes in [vec![b'x'; 16385], vec![b'x'; 100_000], vec![0xff]] {
        bytes.extend_from_slice(b"\r\nvalid\n");
        let mut input = bytes.as_slice();
        assert!(callback_line(&mut input).is_some_and(|s| s.is_empty()));
        assert_eq!(callback_line(&mut input).unwrap().trim(), "valid");
        assert!(callback_line(&mut input).is_none());
    }
}

#[test]
fn a_final_line_or_crlf_at_the_exact_limit_is_valid() {
    for ending in ["", "\n", "\r\n"] {
        let line = "x".repeat(16384);
        let bytes = format!("{line}{ending}");
        assert_eq!(callback_line(bytes.as_bytes()).unwrap().trim(), line);
    }
}
