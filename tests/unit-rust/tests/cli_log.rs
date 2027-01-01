use moepie_cli::log::Tail;
use moepie_unit_tests::TestSandbox;
use std::{fs, io::Write};

fn append(path: &std::path::Path, bytes: &[u8]) {
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

#[test]
fn log_text_keeps_complete_characters_and_counts_raw_input_bytes() {
    let home = TestSandbox::new();
    let path = home.path("app.log");
    fs::write(&path, b"skip\nstart\x1b[31m\x07\r\x7f\xe4").unwrap();
    let mut out = Vec::new();
    let mut tail = Tail::start(&path, 1, true, &mut out).unwrap();
    assert_eq!(out, b"start[31m");
    for (bytes, expected) in [
        (b"\xb8".as_slice(), "start[31m"),
        (b"\xad\xc2", "start[31m中"),
        (b"\x9b\t\xc3", "start[31m中\t"),
        (b"\xa9\n", "start[31m中\té\n"),
    ] {
        append(&path, bytes);
        tail.poll(&path, &mut out).unwrap();
        tail.poll(&path, &mut out).unwrap();
        assert_eq!(out, expected.as_bytes());
    }
    // Reduced to the size of the displayed text, still shorter than the raw input.
    fs::write(&path, vec![b'x'; out.len()]).unwrap();
    let n = out.len();
    tail.poll(&path, &mut out).unwrap();
    assert_eq!(&out[n..], vec![b'x'; n]);
}

#[test]
fn log_discards_unfinished_characters_on_rotation_and_truncation() {
    for rotate in [false, true] {
        let home = TestSandbox::new();
        let path = home.path("app.log");
        fs::write(&path, b"header\xe4\xb8").unwrap();
        let mut out = Vec::new();
        let mut tail = Tail::start(&path, 1, true, &mut out).unwrap();
        if rotate {
            fs::rename(&path, home.path("old")).unwrap();
        }
        fs::write(&path, b"new").unwrap();
        tail.poll(&path, &mut out).unwrap();
        assert_eq!(out, b"headernew", "rotation={rotate}");
    }
}

#[test]
fn log_handles_short_writes_and_propagates_flush_errors() {
    #[derive(Default)]
    struct Short(Vec<u8>, bool);
    impl Write for Short {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = buf.len().min(1);
            self.0.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if self.1 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        }
    }
    let home = TestSandbox::new();
    let path = home.path("app.log");
    let mut out = Short::default();
    assert!(Tail::start(&path, 1, false, &mut out).is_err());
    fs::write(&path, "x\n中\u{80}\u{9f}\r\t文\n").unwrap();
    let mut tail = Tail::start(&path, 1, false, &mut out).unwrap();
    assert_eq!(out.0, "中\t文\n".as_bytes());
    append(&path, b"!\x1b");
    out.1 = true;
    assert_eq!(
        tail.poll(&path, &mut out).unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
    assert_eq!(out.0, "中\t文\n!".as_bytes());
}

#[test]
fn concurrent_appends_are_never_replayed() {
    let home = TestSandbox::new();
    let path = home.path("app.log");
    fs::write(&path, b"header\n").unwrap();
    let mut out = Vec::new();
    let mut tail = Tail::start(&path, 1, true, &mut out).unwrap();
    let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let thread = std::thread::spawn(move || {
        for i in 0..4096 {
            writeln!(writer, "{i}").unwrap();
        }
    });
    for _ in 0..4096 {
        tail.poll(&path, &mut out).unwrap();
        if thread.is_finished() {
            break;
        }
    }
    thread.join().unwrap();
    tail.poll(&path, &mut out).unwrap();
    let expected = fs::read(path).unwrap();
    assert_eq!(out.len(), expected.len());
    assert!(out == expected);
}

#[test]
fn shorter_equal_and_longer_replacements_and_missing_path() {
    for new in ["a", "abcde", "abcdef"] {
        let home = TestSandbox::new();
        let path = home.path("app.log");
        let old = home.path("old");
        fs::write(&path, b"012").unwrap();
        let mut out = Vec::new();
        let mut tail = Tail::start(&path, 1, true, &mut out).unwrap();
        fs::rename(&path, &old).unwrap();
        tail.poll(&path, &mut out).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&old)
            .unwrap()
            .write_all(b"34")
            .unwrap();
        fs::write(&path, new).unwrap();
        tail.poll(&path, &mut out).unwrap();
        if new.len() != 5 || cfg!(unix) {
            assert_eq!(out, format!("01234{new}").as_bytes());
        }
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"!")
            .unwrap();
        for _ in 0..2 {
            tail.poll(&path, &mut out).unwrap();
        }
        assert_eq!(out, format!("01234{new}!").as_bytes());
    }
}

#[cfg(windows)]
#[test]
fn sharing_violation_during_rotation_retries() {
    use std::os::windows::fs::OpenOptionsExt;
    let home = TestSandbox::new();
    let path = home.path("app.log");
    fs::write(&path, b"abc").unwrap();
    let mut out = Vec::new();
    let mut tail = Tail::start(&path, 1, true, &mut out).unwrap();
    fs::rename(&path, home.path("old")).unwrap();
    let mut locked = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    locked.write_all(b"01234").unwrap();
    tail.poll(&path, &mut out).unwrap();
    assert_eq!(out, b"abc");
    drop(locked);
    tail.poll(&path, &mut out).unwrap();
    assert_eq!(out, b"abc01234");
}
