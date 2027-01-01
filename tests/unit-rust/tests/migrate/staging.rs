//! Inspect the actual transaction while it still owns the work directory.
use super::{Control, Environment, Locate, Migration, Progress, Stage, Upgrade, sandbox, sibling};
use std::{cell::Cell, fs, path::Path};

#[cfg(windows)]
#[path = "../../../support/windows_acl.rs"]
mod permissions;

#[cfg(windows)]
#[path = "staging_windows.rs"]
mod publication;

#[cfg(windows)]
fn shared_parent() -> (tempfile::TempDir, Environment) {
    use moepie_core::fs_store::{Access, write_atomic};
    let (_old, mut env) = sandbox("standard");
    let dir = permissions::fixture();
    // The ordinary private writer must still preserve a named exception.
    let control = dir.path().join("control");
    write_atomic(&control, b"control", Access::Private).unwrap();
    permissions::closed(&permissions::rules(&control));
    super::fixture(&env.config, dir.path());
    env.config = dir.path().to_owned();
    (dir, env)
}

#[cfg(unix)]
fn shared_parent() -> (tempfile::TempDir, Environment) {
    use std::os::unix::fs::PermissionsExt;
    let (dir, env) = sandbox("standard");
    fs::set_permissions(&env.config, fs::Permissions::from_mode(0o755)).unwrap();
    (dir, env)
}

#[cfg(windows)]
fn rights(path: &Path) -> String {
    permissions::rules(path)
}

#[cfg(unix)]
fn rights(path: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    format!(
        "{:o}",
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    )
}

struct Observe<'a> {
    root: &'a Path,
    during: Stage,
    active: Cell<bool>,
    created: Cell<Option<bool>>,
    copying: Cell<Option<bool>>,
}

fn private(dir: &Path) -> bool {
    let mode = rights(dir);
    #[cfg(windows)]
    {
        // The data root inherited one read-only exception from the shared parent.
        mode.starts_with("D:P")
            && mode.contains(";;;SY)")
            && mode.contains(";;;BA)")
            && mode.matches("(A;").count() == 4
            && !mode.contains(";;;AU)")
            && !mode.contains(";;;BU)")
            && mode.contains(&format!(";FR;;;{})", permissions::NAMED))
    }
    #[cfg(unix)]
    {
        mode == "700"
    }
}

impl Progress for Observe<'_> {
    fn stage(&self, stage: Stage) {
        self.active.set(stage == self.during);
    }

    fn usage(&self, _: u64, _: u64) {}

    fn checkpoint(&self, name: &'static str) -> moepie_core::migrate::Result<()> {
        if self.active.get() {
            match name {
                "directory.created" if self.created.get().is_none() => {
                    let work = sibling(self.root, "moepie-work-");
                    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
                    self.created.set(Some(private(&work)));
                }
                "copy.partial" if self.copying.get().is_none() => {
                    let work = sibling(self.root, "moepie-work-");
                    let sub = if self.during == Stage::Snapshot {
                        "snapshot/data"
                    } else {
                        "restored"
                    };
                    assert!(work.join(sub).is_dir());
                    self.copying.set(Some(private(&work)));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn observe(during: Stage) {
    let (_dir, env) = shared_parent();
    let root = env.locate().unwrap().unwrap();
    let parent = root.parent().unwrap();
    let before = rights(parent);
    #[cfg(windows)]
    {
        assert!(before.contains(";;;AU)") && before.contains(";;;BU)"));
        assert!(rights(&root).contains(permissions::NAMED));
    }
    #[cfg(unix)]
    assert_eq!(before, "755");
    let host = Control::default();
    let progress = Observe {
        root: &root,
        during,
        active: Cell::new(false),
        created: Cell::new(None),
        copying: Cell::new(None),
    };
    let job = Migration {
        progress: &progress,
        ..host.job(&env)
    };
    job.import_legacy(false).unwrap();
    if during == Stage::Rollback {
        job.rollback().unwrap();
    }
    assert_eq!(rights(parent), before);
    assert_eq!(
        (progress.created.get(), progress.copying.get()),
        (Some(true), Some(true))
    );
}

#[test]
fn upgrade_staging_is_private_before_copy() {
    observe(Stage::Snapshot);
}

#[test]
fn rollback_staging_is_private_before_copy() {
    observe(Stage::Rollback);
}
