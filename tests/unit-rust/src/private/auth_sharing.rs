//! Actual Windows sharing modes exercised by the credential store in cargo test.
use super::*;
use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt, thread, time::Instant};

const PRIMARY: &[u8] = br#"{"old":{"type":"api"}}"#;
const PREVIOUS: &[u8] = b"{ }";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Read,
    Replace,
}

fn sharing(block: Block, persistent: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join(AUTH);
    fs::write(&path, PRIMARY).unwrap();
    fs::write(root.join(BACKUP), PREVIOUS).unwrap();
    let guard = lock(root);
    // A reader can deny deletion of the permanent lock for the entire test.
    let witness = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(3)
        .open(root.join(LOCK))
        .unwrap();
    let created = witness.metadata().unwrap().created().unwrap();
    assert!(matches!(
        witness.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    let reader = OpenOptions::new()
        .read(true)
        .share_mode(if block == Block::Read { 0 } else { 3 })
        .open(&path)
        .unwrap();
    let addition = edit("added", None, Some(r#"{"type":"api"}"#));
    let claimed = Cell::new(false);
    let result = thread::scope(|scope| {
        let held = if persistent {
            Some(reader)
        } else {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(120));
                drop(reader);
            });
            None
        };
        let start = Instant::now();
        let result = commit(&guard, Kind::Set, &addition, || {
            claimed.set(true);
            Ok(())
        });
        drop(guard);
        if persistent {
            assert!(start.elapsed() >= Duration::from_millis(450));
        }
        drop(held);
        result
    });
    assert_eq!(claimed.get(), !persistent || block == Block::Replace);
    witness.try_lock().expect("lock remained held after commit");
    witness.unlock().unwrap();
    let mut previous = PRIMARY.to_vec();
    if persistent {
        status(result, Status::Failed);
        assert_eq!(fs::read(&path).unwrap(), PRIMARY);
        let backup = if block == Block::Read {
            PREVIOUS
        } else {
            PRIMARY
        };
        assert_eq!(fs::read(root.join(BACKUP)).unwrap(), backup);
    } else {
        let receipt = result.ok().expect("transient conflict should clear");
        let old = receipt.previous.unwrap();
        let new = receipt.version.unwrap();
        let held = lock(root);
        assert!(held.matches_version(&new));
        assert!(!held.matches_version(&old));
        assert_eq!(fs::read(root.join(BACKUP)).unwrap(), PRIMARY);
        previous = fs::read(&path).unwrap();
        assert_eq!(
            previous,
            b"{\n  \"old\": {\"type\":\"api\"},\n  \"added\": {\"type\":\"api\"}\n}\n"
        );
    }
    save(root, Kind::Set, &edit("next", None, Some("{}")));
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), previous);
    let map: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(map["old"]["type"], "api");
    assert_eq!(map.get("added").is_some(), !persistent);
    assert!(map["next"].is_object());
    assert_eq!(
        fs::metadata(root.join(LOCK)).unwrap().created().unwrap(),
        created
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 3);
}

#[test]
fn short_read_conflict_allows_save() {
    sharing(Block::Read, false);
}

#[test]
fn short_replace_conflict_allows_save() {
    sharing(Block::Replace, false);
}

#[test]
fn persistent_read_conflict_aborts_before_backup() {
    sharing(Block::Read, true);
}

#[test]
fn persistent_replace_conflict_preserves_last_committed_bytes() {
    sharing(Block::Replace, true);
}

#[test]
fn bun_read_retries_transient_exclusive_primary_lock() {
    use std::{env, path::PathBuf, process::Command};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join(AUTH);
    fs::write(&path, br#"{"old":{"type":"api","key":"synthetic-steady"}}"#).unwrap();
    let bun = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
    let module = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugin-host/src/auth.ts")
        .canonicalize()
        .unwrap();
    let url = format!(
        "file:///{}",
        module
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
    );
    let script = concat!(
        "import { existsSync, writeFileSync } from 'node:fs';",
        "const {readAuth, observeAuth} = await import(process.env.AUTH_MODULE);",
        "const wait = async (name) => { const end = performance.now() + 8000; while (!existsSync(name)) { if (performance.now() >= end) process.exit(3); await Bun.sleep(2); } };",
        "writeFileSync('ready-read', ''); await wait('locked-read');",
        "const t0 = performance.now(); const a = readAuth(); const d0 = performance.now() - t0;",
        "if (a.old?.key !== 'synthetic-steady' || d0 < 80) { console.error('readAuth', d0); process.exit(2); }",
        "writeFileSync('ready-observe', ''); await wait('locked-observe');",
        "const t1 = performance.now(); const b = observeAuth(); const d1 = performance.now() - t1;",
        "if (b.all.old?.key !== 'synthetic-steady' || !b.version || d1 < 80) { console.error('observeAuth', d1); process.exit(4); }",
    );
    let child = Command::new(&bun)
        .current_dir(root)
        .env("AUTH_MODULE", &url)
        .env("MOEPIE_PLUGIN_PUBLIC_ONLY", "0")
        .env("BUN_DISABLE_TELEMETRY", "1")
        .args(["--no-install", "-e", script])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let wait_file = |name: &str| {
        let end = Instant::now() + Duration::from_secs(10);
        while !root.join(name).exists() {
            assert!(Instant::now() < end, "bun never created {name}");
            thread::sleep(Duration::from_millis(2));
        }
    };
    for (ready, locked) in [
        ("ready-read", "locked-read"),
        ("ready-observe", "locked-observe"),
    ] {
        wait_file(ready);
        let exclusive = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        fs::write(root.join(locked), b"").unwrap();
        thread::sleep(Duration::from_millis(120));
        drop(exclusive);
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "bun read failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
