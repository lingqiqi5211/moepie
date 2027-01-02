//! Check the actual published objects. A same-volume rename keeps the source ACL.
use super::{Control, Locate, Upgrade, permissions, rights, shared_parent, sibling};
use std::{cell::RefCell, fs, path::Path, rc::Rc};

#[test]
fn local_administrator_alias_requires_the_same_user_sid() {
    let result = permissions::powershell(
        Path::new("."),
        concat!(
            include_str!("../../../support/windows_user.ps1"),
            r#"
$admin = [Security.Principal.SecurityIdentifier]::new('LA')
$other = [Security.Principal.SecurityIdentifier]::new('S-1-5-21-1-2-3-500')
$rules = 'D:P(A;OICI;FA;;;LA)(A;;FR;;;S-1-5-21-1-2-3-500)(D;;FW;;;S-1-5-21-1-2-3-5000)'
Format-TestAcl $rules $admin
Format-TestAcl $rules $other
"#
        ),
    );
    assert_eq!(
        result.lines().collect::<Vec<_>>(),
        [
            "D:P(A;OICI;FA;;;ME)(A;;FR;;;S-1-5-21-1-2-3-500)(D;;FW;;;S-1-5-21-1-2-3-5000)",
            "D:P(A;OICI;FA;;;LA)(A;;FR;;;ME)(D;;FW;;;S-1-5-21-1-2-3-5000)",
        ]
    );
}

fn published_rights(root: &Path, v2: &Path, snapshot: &Path, phase: &str) -> Vec<String> {
    let mut missing = vec![];
    for (role, dir, file) in [
        ("root", root, "providers.json"),
        ("v2", v2, "providers.json"),
        ("snapshot", snapshot, "data/providers.json"),
    ] {
        for (kind, path) in [("dir", dir.to_owned()), ("file", dir.join(file))] {
            let mode = permissions::powershell(
                &path,
                concat!(
                    include_str!("../../../support/windows_user.ps1"),
                    "\nFormat-TestAcl (ReadRules $p)"
                ),
            );
            let id = format!("{phase}/{role}/{kind}");
            println!("published {id} {mode}");
            assert!(!mode.contains("(D;"), "{id}");
            for sid in ["ME", "SY", "BA"] {
                assert!(mode.contains(&format!(";FA;;;{sid})")), "{id}: {sid}");
            }
            if !mode.contains(&format!(";FR;;;{})", permissions::NAMED)) {
                missing.push(id.clone());
            }
            if (role != "root" || phase != "upgrade")
                && (mode.contains(";;;AU)") || mode.contains(";;;BU)"))
            {
                missing.push(format!("broad grant at {id}"));
            }
        }
    }
    missing
}

#[test]
fn published_trees_preserve_named_read_and_legacy_writes() {
    let (_dir, env) = shared_parent();
    let root = env.locate().unwrap().unwrap();
    let parent = root.parent().unwrap();
    let before = rights(parent);
    assert!(before.contains(permissions::NAMED));
    assert!(before.contains(";;;AU)") && before.contains(";;;BU)"));
    let old = fs::read(root.join("providers.json")).unwrap();
    let host = Control::default();
    let job = host.job(&env);
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    let mut absent = published_rights(&root, &root.join("v2"), &snapshot, "upgrade");
    job.rollback().unwrap();
    let moved = sibling(&root, "moepie-0.2.x-");
    absent.extend(published_rights(
        &root,
        &moved.join("v2"),
        &snapshot,
        "rollback",
    ));
    assert!(!root.join("v2").exists());
    let legacy = root.join("providers.json");
    assert_eq!(fs::read(&legacy).unwrap(), old);
    fs::write(&legacy, b"{}\n").unwrap();
    assert_eq!(fs::read(&legacy).unwrap(), b"{}\n");
    fs::write(&legacy, &old).unwrap();
    let next = root.join("legacy.tmp");
    fs::write(&next, b"new").unwrap();
    assert_eq!(fs::read(&next).unwrap(), b"new");
    fs::remove_file(&next).unwrap();
    assert_eq!(rights(parent), before);
    println!("legacy read, overwrite, create and remove ok");
    assert_eq!(absent, Vec::<String>::new());
}

fn set_template(root: &Path, extra: &str) {
    permissions::powershell(
        root,
        &format!(
            r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P{extra}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$me)",'Access')
[IO.Directory]::SetAccessControl($p,$acl)
"#
        ),
    );
}

// Read as a directory so the inheritance and propagation flags are visible.
fn directory_acl(path: &Path) -> String {
    permissions::powershell(
        path,
        "[IO.Directory]::GetAccessControl($p,'Access').GetSecurityDescriptorSddlForm('Access')",
    )
}

fn sample_work(host: &Control, root: &Path) -> Rc<RefCell<String>> {
    let sample = Rc::new(RefCell::new(String::new()));
    let save = Rc::clone(&sample);
    let root = root.to_owned();
    host.hook.replace(Some((
        "copy.partial",
        Box::new(move || {
            save.replace(directory_acl(&sibling(&root, "moepie-work-")));
        }),
    )));
    sample
}

#[test]
fn protected_root_does_not_reacquire_parent_grants() {
    let (_dir, env) = shared_parent();
    let root = env.locate().unwrap().unwrap();
    let parent = root.parent().unwrap();
    let before = rights(parent);
    assert!(before.contains(permissions::NAMED));
    set_template(&root, "");
    let template = directory_acl(&root);
    assert!(template.starts_with("D:P") && !template.contains(permissions::NAMED));
    let host = Control::default();
    let job = host.job(&env);
    let first = sample_work(&host, &root);
    job.import_legacy(false).unwrap();
    let snapshot = directory_acl(&sibling(&root, "moepie-0.1.x-"));
    let second = sample_work(&host, &root);
    job.rollback().unwrap();
    let mut wrong = vec![];
    for (label, acl) in [
        ("upgrade work", first.take()),
        ("snapshot", snapshot),
        ("rollback work", second.take()),
        ("restored", directory_acl(&root)),
    ] {
        assert!(!acl.is_empty());
        if acl.contains(permissions::NAMED)
            || !acl.starts_with("D:P")
            || acl.matches("(A;").count() != 3
            || acl.matches(";OICI;FA;;;").count() != 3
        {
            wrong.push(label);
        }
    }
    assert_eq!(rights(parent), before);
    assert_eq!(wrong, Vec::<&str>::new());
}

fn named(acl: &str) -> Vec<String> {
    let mut rules: Vec<_> = acl
        .split('(')
        .filter(|rule| rule.contains(";;;S-1-5-21-1-2-3-"))
        .map(str::to_owned)
        .collect();
    rules.sort();
    rules
}

#[test]
fn deny_and_propagation_flags_survive_publication() {
    let (_dir, env) = shared_parent();
    let root = env.locate().unwrap().unwrap();
    // Deny writes, directories only, files only, one level, and this folder only.
    set_template(
        &root,
        concat!(
            "(D;OICI;FW;;;S-1-5-21-1-2-3-1235)",
            "(A;CIIO;FR;;;S-1-5-21-1-2-3-1236)",
            "(A;OIIO;FR;;;S-1-5-21-1-2-3-1237)",
            "(A;OICINP;FR;;;S-1-5-21-1-2-3-1238)",
            "(A;;FR;;;S-1-5-21-1-2-3-1239)",
            "(A;OICI;FR;;;BU)(A;OICI;FR;;;AU)"
        ),
    );
    let template = directory_acl(&root);
    let expected = named(&template);
    assert_eq!(expected.len(), 5);
    assert!(template.contains(";;;AU)") && template.contains(";;;BU)"));
    let host = Control::default();
    let job = host.job(&env);
    let work = sample_work(&host, &root);
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    let data = directory_acl(&snapshot.join("data"));
    let nested = rights(&snapshot.join("data/providers.json"));
    let v2 = rights(&root.join("v2/providers.json"));
    let rollback = sample_work(&host, &root);
    job.rollback().unwrap();
    let direct = rights(&root.join("providers.json"));
    for (label, mode) in [
        ("work", work.take()),
        ("snapshot", directory_acl(&snapshot)),
        ("rollback", rollback.take()),
        ("restored", directory_acl(&root)),
    ] {
        assert_eq!(named(&mode), expected, "{label}");
        assert!(mode.starts_with("D:P"), "{label}");
        assert!(mode.split_once('(').unwrap().1.starts_with("D;"), "{label}");
        assert!(!mode.contains(";;;AU)") && !mode.contains(";;;BU)"));
    }
    assert!(data.contains("-1236)") && data.contains("-1238)") && !data.contains("-1239)"));
    for (path, acl, immediate) in [
        ("snapshot", nested, false),
        ("v2", v2, false),
        ("root", direct, true),
    ] {
        assert!(acl.contains("(D;") && acl.contains("-1235)"), "{path}");
        assert!(!acl.contains("-1236)") && acl.contains("-1237)"), "{path}");
        assert_eq!(acl.contains("-1238)"), immediate, "{path}");
        assert!(!acl.contains("-1239)"), "{path}");
    }
}

#[test]
fn retired_replacement_keeps_the_files_own_named_grant() {
    let (_dir, env) = shared_parent();
    let root = env.locate().unwrap().unwrap();
    let logins = root.join("logins.json");
    fs::write(&logins, r#"[{"agent":"factory","id":"seat-first","user":"one@example.invalid","on":true,"auth":{"accessToken":"fake-one","refreshToken":"fake-two"}}]"#).unwrap();
    permissions::powershell(
        &logins,
        r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = [Security.AccessControl.FileSecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;$me)(A;;FR;;;S-1-5-21-1-2-3-1240)",'Access')
[IO.File]::SetAccessControl($p,$acl)
"#,
    );
    let before = rights(&logins);
    assert!(before.contains("-1240)") && !before.contains(permissions::NAMED));
    let host = Control::default();
    host.job(&env).import_legacy(false).unwrap();
    assert!(host.events.borrow().contains(&"retired.logins.after"));
    assert!(
        fs::read_to_string(&logins)
            .unwrap()
            .contains("plugin:factory")
    );
    let after = rights(&logins);
    assert_eq!(named(&after), named(&before));
    assert_eq!(after.matches("(A;").count(), 4);
    assert!(after.starts_with("D:P") && !after.contains(";;;AU)") && !after.contains(";;;BU)"));
}

#[test]
fn rollback_uses_the_live_root_instead_of_the_snapshot() {
    let (_dir, env) = shared_parent();
    let root = env.locate().unwrap().unwrap();
    let host = Control::default();
    let job = host.job(&env);
    job.import_legacy(false).unwrap();
    let original = sibling(&root, "moepie-0.1.x-").join("data");
    let frozen = directory_acl(&original);
    assert!(frozen.contains(permissions::NAMED) && !frozen.contains("-1241)"));
    // Revoke the original grant and add a new one after the snapshot was taken.
    set_template(&root, "(A;OICI;FR;;;S-1-5-21-1-2-3-1241)");
    let live = named(&directory_acl(&root));
    assert_eq!(live, ["A;OICI;FR;;;S-1-5-21-1-2-3-1241)"]);
    job.rollback().unwrap();
    assert_eq!(directory_acl(&original), frozen);
    assert_eq!(
        named(&directory_acl(&sibling(&root, "moepie-0.2.x-"))),
        live
    );
    let restored = directory_acl(&root);
    assert_eq!(named(&restored), live);
    let file = rights(&root.join("providers.json"));
    assert!(file.contains("-1241)") && !file.contains(permissions::NAMED));
}
