use super::*;
use std::{io::BufReader, net::Shutdown, os::unix::net::UnixStream};

#[test]
fn cancellation_observes_pipe_eof_and_socket_half_close_even_with_queued_input() {
    let (read, write) = nix::unistd::pipe().unwrap();
    assert!(!closed(&read).unwrap());
    drop(write);
    assert!(closed(&read).unwrap());

    let (mut host, mut guest) = UnixStream::pair().unwrap();
    host.write_all(b"{}\n").unwrap();
    assert!(!closed(&guest).unwrap(), "data alone must not cancel a run");
    host.shutdown(Shutdown::Write).unwrap();
    assert!(closed(&guest).unwrap());
    let mut line = Vec::new();
    guest.read_to_end(&mut line).unwrap();
    assert_eq!(line, b"{}\n");
    assert!(closed(&guest).unwrap());
    guest.write_all(b"receipt").unwrap();
    let mut receipt = [0; 7];
    host.read_exact(&mut receipt).unwrap();
    assert_eq!(&receipt, b"receipt");
}

#[test]
fn print_closes_child_input_then_watches_the_host_until_cancellation() {
    for tools in [false, true] {
        let (mut host, guest) = UnixStream::pair().unwrap();
        let (target, mut child) = UnixStream::pair().unwrap();
        let bound = Some(Duration::from_secs(3));
        guest.set_read_timeout(bound).unwrap();
        child.set_read_timeout(bound).unwrap();
        host.write_all(b"{}\n").unwrap();
        if tools {
            host.write_all(&[wire::PRINT_FINISHED]).unwrap();
        }
        let cancelled = AtomicBool::new(false);
        thread::scope(|scope| {
            let owner = &cancelled;
            let relay = scope.spawn(move || {
                let mut source = BufReader::new(guest);
                relay_input(&mut source, target, Input::Print { tools }, owner);
            });
            let mut line = Vec::new();
            child.read_to_end(&mut line).unwrap();
            assert_eq!(line, b"{}\n");
            assert!(!cancelled.load(Ordering::Acquire));
            host.shutdown(Shutdown::Write).unwrap();
            relay.join().unwrap();
            assert!(cancelled.load(Ordering::Acquire));
        });
    }
}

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
fn print_tools_wait_for_a_control_byte_outside_the_json_line() {
    let mut source = BufReader::with_capacity(3, b"{\"text\":\"\\u0000\"}\n\0".as_slice());
    let mut child = Vec::new();
    print_input(&mut source, &mut child, true).unwrap();
    assert_eq!(child, b"{\"text\":\"\\u0000\"}\n");
    for suffix in [b"".as_slice(), b"\n", b"{}\n"] {
        let source = b"{}\n".iter().chain(suffix).copied().collect::<Vec<_>>();
        let mut child = Vec::new();
        assert!(print_input(&mut source.as_slice(), &mut child, true).is_err());
        assert_eq!(child, b"{}\n");
    }
}

#[test]
fn print_tools_forwards_one_complete_correction_before_finish() {
    let first = b"{}\n";
    let second = br#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"correct"}]}}"#;
    let line = [second.as_slice(), b"\n"].concat();
    let good = [first.as_slice(), &line, &[wire::PRINT_FINISHED]].concat();
    for split in 1..=good.len() {
        let mut input = BufReader::with_capacity(split, good.as_slice());
        let mut child = Vec::new();
        print_input(&mut input, &mut child, true).unwrap();
        assert_eq!(child, [&first[..], &line].concat());
    }
    let large = [
        first.as_slice(),
        b"{",
        &vec![b' '; wire::MAX_PRINT_CORRECTION],
        b"}\n\0",
    ]
    .concat();
    for input in [
        [first.as_slice(), second].concat(),
        [first.as_slice(), b"{garbage}\n\0"].concat(),
        [first.as_slice(), b"{\"type\":\"result\"}\n\0"].concat(),
        large,
    ] {
        let mut child = Vec::new();
        assert!(print_input(&mut input.as_slice(), &mut child, true).is_err());
        assert_eq!(child, first);
    }
    for suffix in [b"".as_slice(), b"x", &line] {
        let input = [first.as_slice(), &line, suffix].concat();
        let mut child = Vec::new();
        assert!(print_input(&mut input.as_slice(), &mut child, true).is_err());
        assert_eq!(child, [&first[..], &line].concat());
    }
}

#[test]
fn guest_identity_uses_the_current_pid_namespace_and_boot() {
    let first = generation().unwrap();
    assert!(first.valid());
    assert_eq!(first, generation().unwrap());
}
