use moepie_core::migrate::{Environment, Error, Locate};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let e = entry.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            fixture(&e.path(), &dest)
        } else {
            fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn sandbox(name: &str) -> (tempfile::TempDir, Environment) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let env = Environment {
        home: root.join("home"),
        app_data: root.join("app"),
        beside: root.join("bin"),
        config: root.join("xdg"),
        docker: (name == "docker").then(|| root.join("config")),
    };
    let dest = match name {
        "portable" => env.beside.clone(),
        "docker" => root.into(),
        "old-name" => env.config.clone(),
        _ => env.config.join("moepie"),
    };
    fixture(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures/legacy")
            .join(name),
        &dest,
    );
    (tmp, env)
}

#[test]
fn select_only_one_tree_and_honor_pointer() {
    for (name, expected) in [
        ("standard", "xdg/moepie"),
        ("portable", "bin/data"),
        ("old-name", "xdg/magpie"),
        ("docker", "config/moepie"),
        ("damaged", "xdg/moepie"),
    ] {
        let (tmp, env) = sandbox(name);
        assert_eq!(env.locate().unwrap(), Some(tmp.path().join(expected)));
    }
    let (_tmp, env) = sandbox("portable");
    let pointer = env.beside.join("moepie-data.json");
    fs::write(&pointer, br#"{"version":1,"mode":"installed"}"#).unwrap();
    assert_eq!(env.locate(), Err(Error::Pointer));
    let standard = env.config.join("moepie");
    fs::create_dir_all(&standard).unwrap();
    fs::write(standard.join("settings.json"), "{}").unwrap();
    assert_eq!(env.locate().unwrap(), Some(standard));
    fs::write(&pointer, "bad").unwrap();
    assert_eq!(env.locate(), Err(Error::Pointer));
    fs::remove_file(&pointer).unwrap();
    assert_eq!(env.locate().unwrap(), Some(env.beside.join("data")));
    fs::write(env.beside.join("moepie-data-migration.json"), "{}").unwrap();
    assert_eq!(env.locate(), Err(Error::Moving));
}

#[test]
fn missing_environment_never_reads_host_defaults() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    for index in 0..4 {
        for invalid in [PathBuf::new(), PathBuf::from("relative")] {
            let mut paths = [path.clone(), path.clone(), path.clone(), path.clone()];
            paths[index] = invalid;
            let [home, app_data, config, beside] = paths;
            let env = Environment {
                home,
                app_data,
                config,
                beside,
                docker: None,
            };
            assert_eq!(env.locate(), Err(Error::Environment));
        }
    }
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}
