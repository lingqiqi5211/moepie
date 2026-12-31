//! Exercise startup selection and the real Windows DACLs under a synthetic drive.
use super::super::{Control, Data, fs, install, io};
use moepie_cli::{Paths, services::System};
use std::{path::Path, process::Command};

#[path = "../../../support/windows_acl.rs"]
mod permissions;
use permissions::*;

fn application(base: &Path) -> Paths {
    Paths {
        home: base.join("home"),
        config: base.join("other/config"),
        app_data: base.join("roaming"),
        cache: base.join("elsewhere"),
        state: base.join("state"),
        local: base.join("local"),
        program: base.join("bin/app/moepie.exe"),
        mount: None,
        image: None,
    }
}

fn active_grants(path: &Path) -> u32 {
    powershell(
        path,
        r#"
$acl = [IO.Directory]::GetAccessControl($p,'Access')
$mask = 0
foreach ($ace in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
    if ($ace.IdentityReference.Value -eq 'S-1-5-11' -and !($ace.PropagationFlags -band 2)) {
        $mask = $mask -bor [int]$ace.FileSystemRights
    }
}
$mask
"#,
    )
    .parse()
    .unwrap()
}

#[test]
fn installed_data_and_cache_keep_grants_without_changing_siblings() {
    let base = fixture();
    let paths = application(base.path());
    let env = paths.environment().unwrap();
    let root = paths.config.join("moepie");
    let cache = paths.cache.join("moepie");
    let other = paths.config.join("other");
    let linked = base.path().join("project");
    for d in [&other, &linked, &cache, &root.join("v2/deep")] {
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("old"), b"synthetic").unwrap();
    }
    let junction = Command::new("cmd.exe")
        .current_dir(&root)
        .args(["/d", "/c", "mklink", "/j", "skill"])
        .arg(&linked)
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    let before = powershell(
        base.path(),
        r#"
foreach ($name in 'other/config/other','other/config/other/old','project','project/old') {
  ReadRules (Join-Path $p $name)
}
"#,
    );
    assert_eq!(before.lines().count(), 4);
    assert!(before.lines().all(|l| l.contains(";;;AU)")));
    let host = Control::default();
    let app = install(&env, &host);
    let (selected, data) = env.data().unwrap();
    assert_eq!((&selected, data), (&root, Data::Current));
    let _lease = app.migration().admit(&env, &root, data).unwrap();
    System { paths: &paths }
        .login_failure(&root, &io::ErrorKind::TimedOut.into())
        .unwrap();
    fs::write(root.join("later"), b"sample").unwrap();
    let after = powershell(
        base.path(),
        r#"
foreach ($name in 'other/config/other','other/config/other/old','project','project/old') {
  ReadRules (Join-Path $p $name)
}
"#,
    );
    assert_eq!(before, after);
    let list = powershell(
        base.path(),
        r#"
foreach ($name in 'other/config/moepie','elsewhere/moepie','other/config/moepie/v2/deep/old','other/config/moepie/later','elsewhere/moepie/old','elsewhere/moepie/serve.log') {
    ReadRules (Join-Path $p $name)
}
"#,
    );
    assert_eq!(list.lines().count(), 6);
    for (i, line) in list.lines().enumerate() {
        closed(line);
        if i < 2 {
            assert!(line.starts_with("D:P"), "{line}");
        }
    }
}

#[test]
fn portable_start_holds_each_ancestor_but_preserves_child_permissions() {
    let base = fixture();
    let paths = application(base.path());
    let env = paths.environment().unwrap();
    fs::create_dir_all(&env.beside).unwrap();
    fs::write(env.beside.join(".portable"), b"").unwrap();
    let above = base.path().join("bin");
    let old = env.beside.join("old");
    fs::create_dir(&old).unwrap();
    let disk = rules(base.path());
    let sibling = rules(&old);
    let rights = active_grants(&env.beside);
    let moving = 0x000d_0040; // DELETE | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD
    assert_eq!(rights & moving, moving);
    let (root, data) = env.data().unwrap();
    assert_eq!(root, env.beside.join("data"));
    let host = Control::default();
    let app = install(&env, &host);
    let lease = app.migration().admit(&env, &root, data).unwrap();
    System { paths: &paths }
        .login_failure(&root, &io::ErrorKind::TimedOut.into())
        .unwrap();
    assert!(root.join("cache/serve.log").is_file());
    assert!(!paths.cache.exists() && !paths.config.join("moepie").exists());
    assert_eq!(active_grants(&above), rights & !moving);
    assert_eq!(active_grants(&env.beside), rights & !moving);
    closed(&rules(&root));
    closed(&rules(&root.join("cache")));
    let new = env.beside.join("new");
    fs::create_dir(&new).unwrap();
    assert_eq!(active_grants(&new), rights);
    assert_eq!(rules(&old), sibling);
    assert_eq!(rules(base.path()), disk);
    drop(lease);
    let first = rules(&env.beside);
    let _lease = app
        .migration()
        .admit(&env, &root, env.data().unwrap().1)
        .unwrap();
    assert_eq!(rules(&env.beside), first);
}

#[test]
fn startup_refuses_a_junction_in_place_of_the_cache() {
    let dir = fixture();
    let paths = application(dir.path());
    let root = paths.config.join("moepie");
    let away = dir.path().join("elsewhere-private");
    fs::create_dir_all(&paths.cache).unwrap();
    fs::create_dir(&away).unwrap();
    let made = Command::new("cmd.exe")
        .current_dir(&paths.cache)
        .args(["/d", "/c", "mklink", "/j", "moepie"])
        .arg(&away)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let before = rules(&away);
    assert!(
        System { paths: &paths }
            .login_failure(&root, &io::ErrorKind::TimedOut.into())
            .is_err()
    );
    assert_eq!(rules(&away), before);
    assert!(!away.join("serve.log").exists());
}
