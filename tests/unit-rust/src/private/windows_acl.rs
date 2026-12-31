//! Check the resulting NTFS permissions independently of the Windows adapter.
use super::*;
use crate::fs_store::{self, StateFile};
use std::{process::Command, sync::Arc};

// Use a non-existent account for an explicit grant. No local user or group is created.
const NAMED: &str = "S-1-5-21-1-2-3-1234";

fn powershell(path: &Path, script: &str) -> String {
    let program = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let result = Command::new(program)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("$ErrorActionPreference='Stop'; $p=$env:ACL_TEST_PATH; function ReadRules($path) {{ [IO.File]::GetAccessControl($path,'Access').GetSecurityDescriptorSddlForm('Access') }}; {script}"))
        .env("ACL_TEST_PATH", path)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    powershell(
        dir.path(),
        r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$me)(A;OICI;0x1301bf;;;AU)(A;OICI;FR;;;BU)(A;OICI;FR;;;S-1-5-21-1-2-3-1234)",'Access')
[IO.Directory]::SetAccessControl($p,$acl)
"#,
    );
    dir
}

fn rules(path: &Path) -> String {
    powershell(path, "ReadRules $p")
}

fn closed(acl: &str) {
    assert!(!acl.contains(";;;AU)") && !acl.contains(";;;BU)"), "{acl}");
    assert!(acl.contains(NAMED), "lost named grant: {acl}");
}

#[test]
fn windows_acl_ledger_inherits_privacy_for_wal_and_shm() {
    let dir = fixture();
    let data = dir.path().join("v2");
    fs::create_dir(&data).unwrap();
    let ledger = crate::usage::SqliteLedger::open(&data).unwrap();
    let list = powershell(&data, r#"
foreach ($name in 'usage.sqlite3','usage.sqlite3-wal','usage.sqlite3-shm') {
    $name + ':' + (ReadRules (Join-Path $p $name))
}
"#);
    ledger.close().unwrap();
    assert_eq!(list.lines().count(), 3, "{list}");
    for line in list.lines() {
        closed(line);
    }
    assert!(rules(dir.path()).contains(";;;AU)"));
}

#[test]
fn private_temp_is_exclusive_before_the_first_byte() {
    let dir = tempfile::tempdir().unwrap();
    let (file, temp) = Temp::create(&dir.path().join("private")).unwrap();
    assert_eq!(File::open(&temp.0).unwrap_err().raw_os_error(), Some(32));
    drop(file);
    assert!(File::open(&temp.0).is_ok());
}

#[test]
fn same_bytes_still_close_an_exposed_file_and_keep_named_grants() {
    let dir = fixture();
    let file = dir.path().join("private");
    fs::write(&file, b"same").unwrap();
    let before = rules(&file);
    assert!(before.contains(";;;AU)") && before.contains(";;;BU)"), "{before}");
    assert!(!open_to_others(&file, Access::Shared));
    assert!(open_to_others(&file, Access::Private));
    write_atomic(&file, b"same", Access::Private).unwrap();
    let after = rules(&file);
    assert!(after.starts_with("D:P"), "{after}");
    closed(&after);
    assert!(!open_to_others(&file, Access::Private));
    write_atomic(&file, b"different", Access::Private).unwrap();
    assert_eq!(rules(&file), after);
    assert_eq!(fs::read(file).unwrap(), b"different");
}

#[test]
fn state_copy_archive_lock_and_log_stay_closed_in_a_shared_folder() {
    let dir = fixture();
    let path = dir.path().join("state");
    let state = StateFile::new(&path, Arc::new(crate::clock::SystemClock));
    state.update(|n: &mut u32| *n += 1).unwrap();
    fs::write(&path, "invalid").unwrap();
    state.update(|n| *n += 1).unwrap();
    fs_store::append_private(&dir.path().join("log"), b"log").unwrap();
    let all = powershell(
        dir.path(),
        "Get-ChildItem -LiteralPath $p -Force | ForEach-Object { $_.Name + ':' + (ReadRules $_.FullName) }",
    );
    assert_eq!(all.lines().count(), 5, "{all}");
    assert!(all.contains(".bad-") && all.contains(".bak") && all.contains(".lock"), "{all}");
    for line in all.lines() {
        assert!(line.contains(":D:P"), "{line}");
        closed(line);
    }
}

#[test]
fn a_shared_replacement_keeps_the_acl_the_user_chose() {
    let dir = fixture();
    let path = dir.path().join("shared");
    write_atomic(&path, b"first", Access::Shared).unwrap();
    assert!(rules(&path).contains(";;;AU)"));
    powershell(&path, r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = [Security.AccessControl.FileSecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P(A;;FA;;;$me)(A;;FR;;;S-1-5-21-1-2-3-1234)",'Access')
[IO.File]::SetAccessControl($p,$acl)
"#);
    let before = rules(&path);
    assert!(before.starts_with("D:P") && !before.contains(";;;AU)"));
    write_atomic(&path, b"second", Access::Shared).unwrap();
    assert_eq!(rules(&path), before);
}
