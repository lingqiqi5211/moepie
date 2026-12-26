use moepie_cli::log::Tail;
use moepie_unit_tests::TestSandbox;
use std::{fs, io::Write};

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
