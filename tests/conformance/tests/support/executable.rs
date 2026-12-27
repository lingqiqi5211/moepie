//! Linux can refuse to execute a newly copied CLI while a concurrent fork
//! still holds the writable descriptor, before close-on-exec takes effect.
use std::{io, process::Child};

pub(super) fn start(mut spawn: impl FnMut() -> io::Result<Child>) -> io::Result<Child> {
    // Only exec failures before the CLI has started are safe to retry. Keep
    // this inside spawn_with so the session setup hook is registered once.
    for delay in [1, 2, 4, 8, 16, 32, 64] {
        match spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    spawn()
}

#[test]
fn a_busy_copy_runs_once_after_the_writer_closes() {
    use super::{Target, TestSandbox};
    use std::fs;

    let home = TestSandbox::create();
    let binary = home.path("private-sh");
    fs::copy("/bin/sh", &binary).unwrap();
    let mut writer = Some(fs::OpenOptions::new().write(true).open(&binary).unwrap());
    let mut cmd = Target {
        binary,
        legacy: false,
    }
    .command(&home);
    cmd.args(["-c", "echo ran >> launches"]);
    let mut first_error = None;
    let mut child = start(|| {
        let result = cmd.spawn();
        if writer.take().is_some() {
            first_error = result.as_ref().err().map(io::Error::kind);
        }
        result
    })
    .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(first_error, Some(io::ErrorKind::ExecutableFileBusy));
    assert_eq!(fs::read(home.path("launches")).unwrap(), b"ran\n");
}

#[test]
fn a_persistent_writer_still_fails_the_launch() {
    let mut attempts = 0;
    let error = start(|| {
        attempts += 1;
        Err(io::ErrorKind::ExecutableFileBusy.into())
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ExecutableFileBusy);
    assert_eq!(attempts, 8);
}

#[test]
fn other_launch_errors_return_immediately() {
    let mut attempts = 0;
    let error = start(|| {
        attempts += 1;
        Err(io::ErrorKind::PermissionDenied.into())
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(attempts, 1);
}
