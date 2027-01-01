use super::remove_when_unshared;
use std::{cell::Cell, fs, io, path::PathBuf};

#[cfg(windows)]
#[path = "windows_workspaces.rs"]
mod private_work;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "claude-workspace-test-{}",
            moepie_core::logins::nonce().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn retries_a_sharing_violation_on_the_workspace() {
    let root = Scratch::new();
    let work = root.0.join("workspace");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("synthetic-marker"), b"test").unwrap();
    let mut attempts = 0;
    let checks = Cell::new(0);
    remove_when_unshared(
        || {
            attempts += 1;
            if attempts == 1 {
                return Err(io::Error::from_raw_os_error(32));
            }
            fs::remove_dir_all(&work)
        },
        Some(|| {
            checks.set(checks.get() + 1);
            work.is_dir()
        }),
    )
    .unwrap();
    assert_eq!(attempts, 2);
    assert_eq!(checks.get(), 1);
    assert!(!work.exists());
}

#[test]
fn a_sharing_violation_does_not_delete_a_replaced_workspace() {
    let root = Scratch::new();
    let work = root.0.join("workspace");
    let moved = root.0.join("moved");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("original"), b"owned").unwrap();
    let mut attempts = 0;
    let result = remove_when_unshared(
        || {
            attempts += 1;
            if attempts > 1 {
                return fs::remove_dir_all(&work);
            }
            fs::rename(&work, &moved).unwrap();
            fs::create_dir(&work).unwrap();
            fs::write(work.join("replacement"), b"keep").unwrap();
            Err(io::Error::from_raw_os_error(32))
        },
        Some(|| work.join("original").is_file()),
    );
    assert_eq!(result.unwrap_err().raw_os_error(), Some(32));
    assert_eq!(attempts, 1);
    assert_eq!(fs::read(work.join("replacement")).unwrap(), b"keep");
    assert_eq!(fs::read(moved.join("original")).unwrap(), b"owned");
}

#[cfg(windows)]
#[test]
fn windows_workspace_can_be_removed_after_a_real_share_conflict() {
    let root = Scratch::new();
    let path = root.0.join("workspace");
    fs::create_dir(&path).unwrap();
    let mut work = super::Workspace::pin(path.clone()).unwrap();
    let locker = moepie_core::fs_store::pin_directory_for_read(&path).unwrap();
    let identity = work.pin.take().unwrap().metadata().unwrap();
    let mut locker = Some(locker);
    let mut attempts = 0;
    remove_when_unshared(
        || {
            attempts += 1;
            let result = fs::remove_dir_all(&path);
            if let Some(held) = locker.take() {
                assert_eq!(result.as_ref().unwrap_err().raw_os_error(), Some(32));
                drop(held);
            }
            result
        },
        Some(|| work.still_owned(&identity)),
    )
    .unwrap();
    assert_eq!(attempts, 2);
    assert!(!path.exists());
}

#[test]
fn a_permanent_cleanup_error_is_not_retried() {
    let mut attempts = 0;
    let result = remove_when_unshared(
        || {
            attempts += 1;
            Err(io::Error::from_raw_os_error(5))
        },
        Some(|| panic!("permanent error must not trigger an ownership check")),
    );
    assert_eq!(result.unwrap_err().raw_os_error(), Some(5));
    assert_eq!(attempts, 1);
}
