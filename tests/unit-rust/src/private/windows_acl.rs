//! Check the resulting NTFS permissions independently of the Windows adapter.
use super::*;
use crate::fs_store::{self, StateFile};
use std::sync::Arc;

#[path = "../../../support/windows_acl.rs"]
mod permissions;
use permissions::*;

#[test]
fn windows_acl_ledger_inherits_privacy_for_wal_and_shm() {
    let dir = fixture();
    let data = dir.path().join("v2");
    fs::create_dir(&data).unwrap();
    let ledger = crate::usage::SqliteLedger::open(&data).unwrap();
    let list = powershell(
        &data,
        r#"
foreach ($name in 'usage.sqlite3','usage.sqlite3-wal','usage.sqlite3-shm') {
    $name + ':' + (ReadRules (Join-Path $p $name))
}
"#,
    );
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
    assert!(
        before.contains(";;;AU)") && before.contains(";;;BU)"),
        "{before}"
    );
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
    assert!(
        all.contains(".bad-") && all.contains(".bak") && all.contains(".lock"),
        "{all}"
    );
    for line in all.lines() {
        assert!(line.contains(":D:P"), "{line}");
        closed(line);
    }
}

#[test]
fn private_replacement_removes_each_general_allow_but_preserves_denies() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("grants");
    fs::write(&file, b"sample").unwrap();
    let list = powershell(
        &file,
        r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$groups = 'S-1-1-0','S-1-2-0','S-1-2-1','S-1-5-2','S-1-5-3','S-1-5-4','S-1-5-7',
    'S-1-5-11','S-1-5-13','S-1-5-14','S-1-5-15','S-1-5-113','S-1-5-32-545',
    'S-1-5-32-546','S-1-5-32-547','S-1-15-2-1','S-1-15-2-2',
    'S-1-5-21-1-2-3-513','S-1-5-21-1-2-3-514','S-1-5-21-1-2-3-515'
$rules = "D:P(D;;FW;;;BG)(A;;FA;;;$me)(A;;FR;;;S-1-5-21-1-2-3-1234)"
foreach ($sid in $groups) { $rules += "(A;;FR;;;$sid)" }
$acl = [Security.AccessControl.FileSecurity]::new()
$acl.SetSecurityDescriptorSddlForm($rules,'Access')
[IO.File]::SetAccessControl($p,$acl)
ReadRules $p
"#,
    );
    assert_eq!(list.matches("(A;").count(), 22, "{list}");
    assert!(open_to_others(&file, Access::Private));
    write_atomic(&file, b"sample", Access::Private).unwrap();
    let after = rules(&file);
    assert!(after.starts_with("D:P"), "{after}");
    let (_, entries) = after.split_once('(').unwrap();
    assert!(entries.starts_with("D;;FW;;;BG)"), "{after}");
    assert_eq!(after.matches("(A;").count(), 4, "{after}");
    for who in ["SY", "BA", NAMED] {
        assert!(after.contains(&format!(";;;{who})")), "{after}");
    }
    assert!(!open_to_others(&file, Access::Private));
}

fn unrestricted(path: &Path) {
    powershell(
        path,
        r#"
$acl = [Security.AccessControl.FileSecurity]::new()
$acl.SetSecurityDescriptorSddlForm('D:PNO_ACCESS_CONTROL','Access')
[IO.File]::SetAccessControl($p,$acl)
"#,
    );
}

#[test]
fn a_null_dacl_is_open_and_must_not_survive_a_private_write() {
    let base = fixture();
    let path = base.path().join("private");
    fs::write(&path, b"same").unwrap();
    unrestricted(&path);
    assert!(open_to_others(&path, Access::Private));
    write_atomic(&path, b"same", Access::Private).unwrap();
    let after = rules(&path);
    assert!(
        after.starts_with("D:P") && after.contains(";;;SY)"),
        "{after}"
    );
    assert!(!after.contains(";;;AU)") && !after.contains(";;;BU)"));
    assert!(!open_to_others(&path, Access::Private));
    assert_eq!(fs::read(path).unwrap(), b"same");
}

#[test]
fn a_null_dacl_on_a_shared_file_does_not_turn_into_a_denial() {
    let base = fixture();
    let path = base.path().join("shared");
    fs::write(&path, b"old").unwrap();
    unrestricted(&path);
    write_atomic(&path, b"new", Access::Shared).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert!(rules(&path).contains(";;;AU)"));
}

#[test]
fn a_null_dacl_on_a_directory_is_replaced_even_if_protected() {
    let base = fixture();
    let path = base.path().join("data");
    fs::create_dir(&path).unwrap();
    powershell(
        &path,
        r#"
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm('D:PNO_ACCESS_CONTROL','Access')
[IO.Directory]::SetAccessControl($p,$acl)
"#,
    );
    fs_store::protect_directory(&path).unwrap();
    let after = rules(&path);
    assert!(
        after.starts_with("D:P") && after.contains(";;;SY)"),
        "{after}"
    );
    let child = path.join("new");
    fs::write(&child, b"sample").unwrap();
    assert!(!open_to_others(&child, Access::Private));
}

#[test]
fn failed_private_replacement_closes_the_exclusive_temp_before_unlinking() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("private");
    fs::write(&file, b"original").unwrap();
    // Find the last millisecond SystemTime can represent. Advancing it must
    // fail after writing the temp, independently of FILETIME's signedness.
    let at = |ms| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms));
    let (mut low, mut high) = (0, u64::MAX);
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if at(mid).is_some() {
            low = mid;
        } else {
            high = mid;
        }
    }
    let max = at(low).unwrap();
    assert_eq!(
        replace_private(&file, b"replacement", Some(max))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(fs::read(&file).unwrap(), b"original");
    let left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(left, [file]);
}

#[test]
fn a_private_subdirectory_keeps_its_protected_parents_inheritance() {
    let base = fixture();
    let home = base.path().join("home");
    let path = home.join("cache");
    fs::create_dir_all(&path).unwrap();
    fs_store::protect_directory(&home).unwrap();
    let before = rules(&path);
    closed(&before);
    assert!(!before.starts_with("D:P"));
    fs_store::protect_directory(&path).unwrap();
    assert_eq!(rules(&path), before);

    // A user can grant read access directly without breaking inheritance.
    // Startup must neither revoke that exception nor freeze future grants.
    let manual = allow_users_to_read(&path);
    assert!(
        manual.contains(";;;BU)") && !manual.starts_with("D:P"),
        "{manual}"
    );
    fs_store::protect_directory(&path).unwrap();
    assert_eq!(rules(&path), manual);
}

fn allow_users_to_read(path: &Path) -> String {
    powershell(
        path,
        r#"
$acl = [IO.Directory]::GetAccessControl($p,'Access')
$users = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-545')
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($users,'Read','Allow'))
[IO.Directory]::SetAccessControl($p,$acl)
ReadRules $p
"#,
    )
}

#[test]
fn verbatim_profile_names_and_junction_ancestors_are_out_of_bounds() {
    let base = fixture();
    let home = base.path().join("home");
    fs::create_dir_all(home.join("cache")).unwrap();
    let before = rules(&home);
    let verbatim = home.canonicalize().unwrap();
    assert_eq!(
        fs_store::protect_root(&verbatim, &home).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(rules(&home), before);
    let made = std::process::Command::new("cmd.exe")
        .current_dir(base.path())
        .args(["/d", "/c", "mklink", "/j", "linked", "home"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let err = fs_store::protect_root(&base.path().join("linked/cache"), &home).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(rules(&home), before);
    assert!(rules(&home.join("cache")).contains(";;;AU)"));
}

#[test]
fn a_traverse_only_parent_does_not_block_protecting_data() {
    let base = fixture();
    let parent = base.path().join("installed");
    let root = parent.join("data");
    fs::create_dir_all(&root).unwrap();
    let before = rules(&parent);
    let locked = powershell(
        &parent,
        r#"
$acl = [IO.Directory]::GetAccessControl($p,'Access')
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($me,'ListDirectory','Deny'))
[IO.Directory]::SetAccessControl($p,$acl)
ReadRules $p
"#,
    );
    let list = fs_store::pin_directory_for_read(&parent);
    let protected = fs_store::protect_root(&root, &base.path().join("home"));
    powershell(
        &parent,
        &format!(
            r#"
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm('{before}','Access')
[IO.Directory]::SetAccessControl($p,$acl)
"#
        ),
    );
    assert!(locked.contains("(D;"));
    assert_eq!(list.unwrap_err().kind(), ErrorKind::PermissionDenied);
    protected.unwrap();
    closed(&rules(&root));
}

#[test]
fn an_ancestor_without_write_dac_still_allows_a_private_root() {
    let base = fixture();
    let parent = base.path().join("installed");
    let root = parent.join("data");
    fs::create_dir_all(&root).unwrap();
    // OWNER RIGHTS suppresses the owner's implicit WRITE_DAC. Leave the
    // parent readable and deletable so the temporary tree can be cleaned up.
    let before = powershell(
        &parent,
        r#"
$acl = [IO.Directory]::GetAccessControl($p,'Access')
$owner = [Security.Principal.SecurityIdentifier]::new('S-1-3-4')
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($owner,'ChangePermissions','Deny'))
[IO.Directory]::SetAccessControl($p,$acl)
ReadRules $p
"#,
    );
    assert!(before.contains("(D;"), "{before}");
    assert!(rules(&root).contains(";;;AU)"));
    fs_store::protect_root(&root, &base.path().join("profile")).unwrap();
    assert_eq!(rules(&parent), before);
    closed(&rules(&root));
}

// Use the volume's actual short name when available. With 8.3 disabled,
// ordinary Win32 paths still accept a trailing dot on the last component.
// In either case verify that both spellings open the very same directory.
fn profile_alias(profile: &Path) -> std::path::PathBuf {
    let short = powershell(
        profile,
        "(New-Object -ComObject Scripting.FileSystemObject).GetFolder($p).ShortName",
    );
    let mut alias = profile.with_file_name(&short);
    if short.is_empty() || alias == profile {
        alias = profile.to_path_buf();
        alias.as_mut_os_string().push(".");
    }
    assert_ne!(alias, profile);
    assert_eq!(
        alias.canonicalize().unwrap(),
        profile.canonicalize().unwrap()
    );
    eprintln!("verified directory alias {:?}", alias.file_name().unwrap());
    alias
}

#[test]
fn profile_alias_rejects_the_same_directory() {
    let base = fixture();
    let profile = base.path().join("Long Profile Name");
    fs::create_dir(&profile).unwrap();
    let alias = profile_alias(&profile);
    let before = rules(&profile);
    for (path, home) in [(&profile, &alias), (&alias, &profile)] {
        let error = fs_store::protect_root(path, home).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(rules(&profile), before);
    }
}

#[test]
fn profile_alias_rejects_an_ancestor_even_before_home_exists() {
    let base = fixture();
    let parent = base.path().join("Profile Parent Folder");
    let home = parent.join("home");
    fs::create_dir(&parent).unwrap();
    let alias = profile_alias(&parent);
    let before = rules(&parent);
    for exists in [false, true] {
        if exists {
            fs::create_dir(&home).unwrap();
        }
        let error = fs_store::protect_root(&alias, &home).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(rules(&parent), before);
    }
}

#[test]
fn profile_alias_keeps_the_home_permissions_when_protecting_a_child() {
    let base = fixture();
    let profile = base.path().join("Long Profile Name");
    let root = profile.join("cache");
    fs::create_dir_all(&root).unwrap();
    let alias = profile_alias(&profile);
    let before = rules(&profile);
    assert!(before.contains(";;;AU)"), "{before}");
    fs_store::protect_root(&root, &alias).unwrap();
    assert_eq!(rules(&profile), before);
    closed(&rules(&root));
}

#[test]
fn profile_alias_rejects_a_junction_even_in_a_shared_prefix() {
    let base = fixture();
    let profile = base.path().join("profile");
    fs::create_dir_all(profile.join("cache")).unwrap();
    let before = rules(&profile);
    let made = std::process::Command::new("cmd.exe")
        .current_dir(base.path())
        .args(["/d", "/c", "mklink", "/j", "link", "profile"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let link = base.path().join("link");
    let error = fs_store::protect_root(&link.join("cache"), &link).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(rules(&profile), before);
    assert!(rules(&profile.join("cache")).contains(";;;AU)"));
}

#[test]
fn profile_alias_requires_a_readable_directory_boundary() {
    use std::os::windows::fs::OpenOptionsExt;

    let base = fixture();
    let profile = base.path().join("profile");
    let root = base.path().join("cache");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&profile).unwrap();
    let before = rules(&root);
    let locked = File::options()
        .access_mode(1)
        .share_mode(0)
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
        .open(&profile)
        .unwrap();
    let result = fs_store::protect_root(&root, &profile);
    drop(locked);
    assert_eq!(result.unwrap_err().raw_os_error(), Some(32));
    assert_eq!(rules(&root), before);
    let regular = base.path().join("regular");
    fs::write(&regular, b"file").unwrap();
    let error = fs_store::protect_root(&root, &regular).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(rules(&root), before);
}

#[test]
fn protect_root_respects_profile_spelling() {
    let base = fixture();
    let profile = base.path().join("Profile");
    let home = base.path().join("profile");
    let root = profile.join("cache");
    fs::create_dir_all(&root).unwrap();
    let before = rules(&profile);
    assert_eq!(
        fs_store::protect_root(&profile, &home).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    fs_store::protect_root(&root, &home).unwrap();
    assert_eq!(rules(&profile), before);
    closed(&rules(&root));
}

#[test]
fn manual_grants_on_an_already_secured_directory_survive_restart() {
    let base = fixture();
    let root = base.path().join("data");
    fs::create_dir(&root).unwrap();
    fs_store::protect_directory(&root).unwrap();
    let before = allow_users_to_read(&root);
    assert!(before.starts_with("D:P") && before.contains(";;;BU)"));
    fs_store::protect_directory(&root).unwrap();
    assert_eq!(rules(&root), before);
}

#[test]
fn shared_files_keep_explicit_grants_and_continue_inheriting() {
    let base = fixture();
    let file = base.path().join("shared");
    fs::write(&file, b"one").unwrap();
    let before = powershell(
        &file,
        r#"
$acl = [IO.File]::GetAccessControl($p,'Access')
$sid = [Security.Principal.SecurityIdentifier]::new('S-1-5-21-1-2-3-1222')
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid,'Read','Allow'))
[IO.File]::SetAccessControl($p,$acl)
ReadRules $p
"#,
    );
    assert!(before.contains("-1222)") && before.contains(";;;AU)"));
    write_atomic(&file, b"two", Access::Shared).unwrap();
    let after = rules(&file);
    assert!(!after.starts_with("D:P"), "{after}");
    assert!(
        after.contains("-1222)") && after.contains(";;;AU)"),
        "{after}"
    );
}

#[test]
fn a_concurrent_private_append_waits_for_the_creating_handle() {
    let base = tempfile::tempdir().unwrap();
    let path = base.path().join("log");
    let creator = fs_store::windows::create(&path, None, Access::Private).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| tx.send(fs_store::append_private(&path, b"line")).unwrap());
        let early = rx.recv_timeout(Duration::from_millis(100));
        drop(creator);
        assert!(
            matches!(early, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
            "{early:?}"
        );
        rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    });
    assert_eq!(fs::read(path).unwrap(), b"line");
}

#[test]
fn a_shared_replacement_keeps_the_acl_the_user_chose() {
    let dir = fixture();
    let path = dir.path().join("shared");
    write_atomic(&path, b"first", Access::Shared).unwrap();
    assert!(rules(&path).contains(";;;AU)"));
    powershell(
        &path,
        r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = [Security.AccessControl.FileSecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P(A;;FA;;;$me)(A;;FR;;;S-1-5-21-1-2-3-1234)",'Access')
[IO.File]::SetAccessControl($p,$acl)
"#,
    );
    let before = rules(&path);
    assert!(before.starts_with("D:P") && !before.contains(";;;AU)"));
    write_atomic(&path, b"second", Access::Shared).unwrap();
    assert_eq!(rules(&path), before);
}
