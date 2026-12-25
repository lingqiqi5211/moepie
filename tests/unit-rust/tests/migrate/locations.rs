use super::*;
use std::path::Path;

#[cfg(windows)]
#[test]
fn current_drive_config_locates_installed_and_portable_data() {
    // Cargo runs the test in its package directory. Keep the fixture in
    // the workspace's ignored build directory even with a cross-drive TEMP.
    let current = std::env::current_dir().unwrap();
    let target = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("target");
    fs::create_dir_all(&target).unwrap();
    let tmp = tempfile::tempdir_in(target).unwrap();
    let expected = tmp.path().join("xdg");
    fill(&expected.join("moepie"));
    let mut env = Environment {
        home: tmp.path().join("home"),
        app_data: tmp.path().join("app"),
        beside: tmp.path().join("bin"),
        config: expected.clone(),
        docker: None,
    };
    let rooted: std::path::PathBuf = expected.components().skip(1).collect();
    let literal = moepie_cli::config_home(&env.home, Some("/c/Users/alice/.config".into()));
    let drive_root = current.ancestors().last().unwrap();
    assert_eq!(literal, drive_root.join(r"c\Users\alice\.config"));
    assert_eq!(expected.ancestors().last(), Some(drive_root));
    for separator in ["/", "\\"] {
        let xdg = rooted.to_str().unwrap().replace(['/', '\\'], separator);
        env.config = moepie_cli::config_home(&env.home, Some(xdg.into()));
        assert_eq!(env.locate(), Ok(Some(expected.join("moepie"))));
        let portable = env.beside.join("data");
        fill(&portable);
        assert_eq!(env.locate(), Ok(Some(portable.clone())));
        fs::remove_dir_all(portable).unwrap();
    }
}

fn fill(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("providers.json"), "{}").unwrap();
}

#[test]
fn marker_directory_is_not_a_portable_request() {
    let (_tmp, env) = sandbox("standard");
    fs::create_dir_all(env.beside.join(".portable")).unwrap();
    assert_eq!(env.locate(), Ok(Some(env.config.join("moepie"))));
}

#[test]
fn shared_selection_requires_legacy_files_on_both_sides() {
    let (_tmp, mut env) = sandbox("standard");
    env.beside = env.home.join("Downloads");
    let data = env.beside.join("data");
    fill(&data);
    let installed = env.config.join("moepie");
    fs::remove_file(installed.join("providers.json")).unwrap();
    assert_eq!(env.locate(), Ok(Some(data.clone())));
    fs::remove_file(installed.join("usage.jsonl")).unwrap();
    fs::write(installed.join("providers.json.bak"), "{}").unwrap();
    fs::create_dir(installed.join("settings.json")).unwrap();
    assert_eq!(env.locate(), Ok(Some(data.clone())));
    fs::remove_dir(installed.join("settings.json")).unwrap();
    fs::write(installed.join("logins.json"), "{}").unwrap();
    assert_eq!(env.locate(), Ok(Some(installed.clone())));
    fs::remove_file(installed.join("logins.json")).unwrap();
    fs::remove_file(data.join("providers.json")).unwrap();
    fs::write(data.join("usage.jsonl"), "").unwrap();
    assert_eq!(env.locate(), Ok(Some(installed)));
}

#[test]
fn shared_recovery_finds_the_moved_tree() {
    let (_tmp, mut env) = sandbox("standard");
    env.beside = env.home.join("Downloads");
    fs::create_dir_all(&env.beside).unwrap();
    let journal = env.beside.join("data.moepie-upgrade.json");
    fs::write(&journal, "{}").unwrap();
    let data = env.beside.join("data");
    assert_eq!(env.locate(), Ok(Some(data.clone())));
    fs::remove_file(journal).unwrap();
    fill(&data);
    let installed = env.config.join("moepie");
    fs::remove_dir_all(&installed).unwrap();
    fs::write(env.config.join("moepie.moepie-upgrade.json"), "{}").unwrap();
    assert_eq!(env.locate(), Ok(Some(installed)));
}

#[test]
fn trailing_separator_does_not_hide_a_shared_home() {
    let (_tmp, mut env) = sandbox("standard");
    env.beside = env.home.clone();
    fill(&env.beside.join("data"));
    env.home.push("");
    assert_eq!(env.locate(), Ok(Some(env.config.join("moepie"))));
    std::mem::swap(&mut env.home, &mut env.beside);
    assert_eq!(env.locate(), Ok(Some(env.config.join("moepie"))));
}

#[test]
fn relative_image_is_based_on_the_working_folder() {
    let (tmp, env) = sandbox("portable");
    let exe = tmp.path().join("usr/bin/moepie");
    let image = Path::new("./Moepie.AppImage");
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        moepie_cli::beside(&exe, Some(image), Some(tmp.path())),
        Some(cwd)
    );
    assert_eq!(
        moepie_cli::beside(&exe, Some(image), Some(&env.home)),
        exe.parent().map(Path::to_owned)
    );
}
