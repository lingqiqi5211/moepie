use super::*;

#[test]
fn neither_unc_spelling_is_local() {
    // Path classification only. No handles or connections are opened.
    for path in [
        r"\\host.invalid\share\data",
        r"\\?\UNC\host.invalid\share\data",
    ] {
        assert!(!local(Path::new(path)).unwrap());
    }
}

#[test]
fn volume_capability_errors_are_distinct_from_permission_or_io_failures() {
    for code in [1, 50] {
        assert!(unsupported(&io::Error::from_raw_os_error(code)));
    }
    for code in [5, 23, 32, 33, 87] {
        assert!(!unsupported(&io::Error::from_raw_os_error(code)));
    }
}

// The owner normally has implicit READ_CONTROL. Deny it to OWNER RIGHTS and
// the test process together, keeping WRITE_DAC for the saved handle.
fn set_test_rules(path: &Path, deny: bool) {
    let program = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let result = std::process::Command::new(program)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(
            r#"
$ErrorActionPreference = 'Stop'
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$deny = if ($env:DENY_READ -eq 'true') { "(D;;RC;;;S-1-3-4)(D;;RC;;;$me)" } else { '' }
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P${deny}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$me)(A;OICI;FR;;;S-1-5-21-1-2-3-1234)",'Access')
[IO.Directory]::SetAccessControl($env:ACL_TEST_PATH,$acl)
"#,
        )
        .env("ACL_TEST_PATH", path)
        .env("DENY_READ", deny.to_string())
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

struct Restore {
    handle: File,
    entries: Vec<Ace>,
}

impl Drop for Restore {
    fn drop(&mut self) {
        if let Err(error) = acl::apply(&self.handle, &self.entries, Scope::Protected) {
            assert!(std::thread::panicking(), "restore test DACL: {error}");
        }
    }
}

fn has_named_grant(entries: &[Ace]) -> bool {
    // S-1-5-21-1-2-3-1234 is a synthetic account, never created on the host.
    let named = [0x501, 5 << 24, 21, 1, 2, 3, 1234];
    entries
        .iter()
        .any(|ace| ace.allowed().is_some_and(|(sid, _)| sid == named))
}

#[test]
fn unreadable_template_uses_only_private_grants() {
    let parent = tempfile::tempdir().unwrap();
    set_test_rules(parent.path(), false);
    let parent_rules = acl::read(&existing(parent.path(), 0).unwrap()).unwrap();
    assert!(has_named_grant(&parent_rules.entries));
    let root = parent.path().join("root");
    fs::create_dir(&root).unwrap();
    set_test_rules(&root, false);
    let handle = existing(&root, WRITE_DAC).unwrap();
    let before = acl::read(&handle).unwrap();
    assert!(before.protected && has_named_grant(&before.entries));
    let control = parent.path().join("control");
    create_private_dir(&control, Some(&root)).unwrap();
    let normal = acl::read(&existing(&control, 0).unwrap()).unwrap();
    assert!(normal.protected && has_named_grant(&normal.entries));

    let restore = Restore {
        handle,
        entries: before.entries,
    };
    set_test_rules(&root, true);
    let error = existing(&root, 0).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    let denied = acl::read(&restore.handle).unwrap();
    assert!(has_named_grant(&denied.entries));
    let work = parent.path().join("work");
    let result = create_private_dir(&work, Some(&root));
    assert!(result.is_ok(), "denied template: {result:?}");
    let actual = acl::read(&existing(&work, 0).unwrap()).unwrap();
    assert!(actual.protected && !actual.unrestricted);
    assert_eq!(actual.entries.len(), 3);
    assert!(!has_named_grant(&actual.entries));
    for sid in [
        Sid::current().unwrap(),
        Sid::system(),
        Sid::administrators(),
    ] {
        assert!(actual.entries.iter().any(|entry| {
            entry.allowed() == Some((sid.words(), 0x1f01ff)) && entry.flags() == 3
        }));
    }
    drop(restore);
    let restored = acl::read(&existing(&root, 0).unwrap()).unwrap();
    assert!(restored.protected && has_named_grant(&restored.entries));
    assert!(!restored.entries.iter().any(Ace::denied));
}
