//! Compare the three per-process directories under the same shared NTFS parent.
use super::{Scratch, io};
use crate::claude_bridge::launch::{Launcher, Workspace};
use moepie_core::accounts::{antigravity, claude};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn rules(path: &Path, share: bool) -> String {
    let program = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let out = Command::new(program)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(concat!(
            include_str!("../../../support/windows_user.ps1"),
            r#"
$ErrorActionPreference = 'Stop'
$p = $env:WORK_TEST_ROOT
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
if ($env:SHARE_TEST_ROOT -eq 'true') {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$me)(A;OICI;FA;;;AU)(A;OICI;FR;;;BU)(A;OICI;FR;;;S-1-5-21-1-2-3-1234)", 'Access')
    [IO.Directory]::SetAccessControl($p, $acl)
}
$acl = [IO.Directory]::GetAccessControl($p, 'Access')
Format-TestAcl ($acl.GetSecurityDescriptorSddlForm('Access'))
"#
        ))
        .env("WORK_TEST_ROOT", path)
        .env("SHARE_TEST_ROOT", share.to_string())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn shared(path: &Path) -> String {
    let parent = rules(path, true);
    for grant in [";;;AU)", ";;;BU)", ";;;S-1-5-21-1-2-3-1234)"] {
        assert!(parent.contains(grant), "{parent}");
    }
    parent
}

fn only_child(parent: &Path, prefix: &str) -> PathBuf {
    let mut children = fs::read_dir(parent).unwrap();
    let child = children.next().unwrap().unwrap();
    assert!(child.file_name().to_str().unwrap().starts_with(prefix));
    assert!(children.next().is_none());
    child.path()
}

fn verify(path: &Path, before: &str) {
    let parent = path.parent().unwrap();
    let actual = rules(path, false);
    assert_eq!(rules(parent, false), before);
    println!("parent {before} work {actual}");
    let mut entries = actual.split('(');
    let flags = entries.next().unwrap();
    let mut grants = entries.collect::<Vec<_>>();
    grants.sort_unstable();
    assert_eq!(
        grants,
        ["A;OICI;FA;;;BA)", "A;OICI;FA;;;ME)", "A;OICI;FA;;;SY)"]
    );
    assert!(flags.starts_with("D:P"), "{actual}");
    let marker = path.join("first-write");
    fs::write(&marker, b"synthetic").unwrap();
    assert_eq!(fs::read(marker).unwrap(), b"synthetic");
}

fn cli(root: &Path) -> claude::Cli {
    claude::Cli {
        root: root.to_owned(),
        executable: root.join("absent.exe"),
        opener: root.join("absent-helper.exe"),
        security: None,
        loopback: true,
    }
}

#[test]
fn agy_home_is_private_before_login() {
    let root = Scratch::new();
    let before = shared(&root.0);
    let cli = antigravity::Cli::local(root.0.join("absent.exe")).unwrap();
    let home = cli.home(&root.0).unwrap();
    let path = only_child(&root.0, ".agy-");
    assert!(path.join(".config").is_dir());
    verify(&path, &before);
    home.close().unwrap();
    assert!(!path.try_exists().unwrap());
}

#[test]
fn claude_signin_is_private_before_launch() {
    let root = Scratch::new();
    let parent = root.0.join("claude-accounts");
    fs::create_dir(&parent).unwrap();
    let before = shared(&parent);
    let login = cli(&root.0).sign_in().unwrap();
    let path = only_child(&parent, "signin-");
    assert!(path.join(".expect-browser").is_dir());
    verify(&path, &before);
    drop(login);
    assert!(!path.try_exists().unwrap());
}

#[test]
fn reply_is_private_before_staging_and_refuses_reuse() {
    let root = Scratch::new();
    let parent = root.0.join("v2");
    fs::create_dir(&parent).unwrap();
    let before = shared(&parent);
    let work = Launcher::new(cli(&root.0)).workspace().unwrap();
    let path = only_child(&parent, "claude-reply-");
    assert_eq!(work.path(), path);
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    verify(&path, &before);
    let error = Workspace::create(path.clone()).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(path.join("first-write")).unwrap(), b"synthetic");
    drop(work);
    assert!(!path.try_exists().unwrap());
}
