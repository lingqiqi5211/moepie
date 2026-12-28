use super::*;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

const NONCE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn candidate() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("snapshot");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let file = directory.join("moepie");
    fs::write(&file, b"synthetic companion bytes").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o500)).unwrap();
    (root, directory, file)
}

#[test]
fn claimed_snapshot_is_removed_on_prelaunch_failure_and_after_reaping() {
    for used in [false, true] {
        let (_root, directory, file) = candidate();
        let mut snapshot =
            Snapshot::verify(directory.clone(), &file, NONCE, getuid().as_raw()).unwrap();
        assert_eq!(
            fs::read(directory.join("claimed")).unwrap(),
            NONCE.as_bytes()
        );
        if used {
            snapshot.starting();
            assert_eq!(fs::read(&file).unwrap(), b"synthetic companion bytes");
            snapshot.reaped();
        }
        drop(snapshot);
        assert!(!directory.exists());
    }
}

#[test]
fn snapshot_survives_abnormal_exit_without_a_reap_receipt() {
    let (_root, directory, file) = candidate();
    let mut snapshot =
        Snapshot::verify(directory.clone(), &file, NONCE, getuid().as_raw()).unwrap();
    snapshot.starting();
    drop(snapshot);
    assert_eq!(fs::read(file).unwrap(), b"synthetic companion bytes");
    assert!(directory.join("claimed").is_file());
}

#[test]
fn a_snapshot_symlink_or_existing_claim_cannot_be_reused() {
    let (root, directory, file) = candidate();
    let link = root.path().join("foreign");
    symlink(&directory, &link).unwrap();
    assert!(Snapshot::verify(link, &file, NONCE, getuid().as_raw()).is_err());
    let owner = Snapshot::verify(directory.clone(), &file, NONCE, getuid().as_raw()).unwrap();
    assert!(Snapshot::verify(directory, &file, NONCE, getuid().as_raw()).is_err());
    drop(owner);
}
