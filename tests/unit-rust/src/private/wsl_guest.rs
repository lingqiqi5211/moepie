use super::*;
use std::io::BufReader;

#[test]
fn print_input_stops_at_one_line_across_pipe_reads() {
    let mut source = BufReader::with_capacity(3, b"synthetic JSON\nother data".as_slice());
    let mut child = Vec::new();
    one_line(&mut source, &mut child).unwrap();
    assert_eq!(child, b"synthetic JSON\n");
    let mut remaining = Vec::new();
    source.read_to_end(&mut remaining).unwrap();
    assert_eq!(remaining, b"other data");
}

#[test]
fn print_input_without_a_newline_reports_pipe_loss() {
    let mut child = Vec::new();
    let error = one_line(&mut b"partial".as_slice(), &mut child).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn guest_identity_uses_the_current_pid_namespace_and_boot() {
    let first = generation().unwrap();
    assert!(first.valid());
    assert_eq!(first, generation().unwrap());
}
