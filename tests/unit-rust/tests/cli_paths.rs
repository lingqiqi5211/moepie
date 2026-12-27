use moepie_cli::Paths;
use moepie_unit_tests::{TestSandbox, link};
use std::path::PathBuf;

#[test]
fn no_missing_input_may_select_a_host_directory() {
    let sandbox = TestSandbox::new();
    let dirs = [
        "home",
        "roaming",
        "config",
        "cache",
        "state",
        "local",
        "bin/moepie",
    ]
    .map(|name| sandbox.path(name));
    let paths = |[home, app_data, config, cache, state, local, program]: [PathBuf; 7]| Paths {
        home,
        app_data,
        config,
        cache,
        state,
        local,
        program,
        image: None,
        mount: None,
    };
    for i in 0..dirs.len() {
        for bad in ["", "relative", "../outside"] {
            let mut incomplete = dirs.clone();
            incomplete[i] = bad.into();
            assert!(
                paths(incomplete).environment().is_err(),
                "input {i} = {bad}"
            );
        }
    }
    let env = paths(dirs).environment().unwrap();
    assert_eq!(env.beside, sandbox.path("bin"));
    assert_eq!(env.config, sandbox.path("config"));
    assert_eq!(env.home, sandbox.path("home"));
    assert_eq!(env.app_data, sandbox.path("roaming"));
    assert_eq!(env.data_root().unwrap(), sandbox.path("config/moepie"));
    assert!(!env.config.exists());
}

#[tokio::test]
async fn xdg_paths_follow_the_same_root_and_normalization_rules() {
    use std::env;
    if env::var_os("CLI_XDG_TEST_HOME").is_some() {
        let p = moepie_cli::paths().unwrap();
        let expected = std::path::absolute(env::var_os("XDG_CONFIG_HOME").unwrap()).unwrap();
        let data = moepie_cli::xdg_home(&p.home, env::var_os("XDG_DATA_HOME"), ".local/share");
        for path in [&p.config, &p.cache, &p.state, &data] {
            assert_eq!(path.as_os_str(), expected.as_os_str());
        }
        return;
    }
    let dir = TestSandbox::new();
    let mut child = moepie_core::proc::Command::new(env::current_exe().unwrap())
        .env_clear()
        .args([
            "--exact",
            "xdg_paths_follow_the_same_root_and_normalization_rules",
        ]);
    for name in [
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
        "CLI_XDG_TEST_HOME",
    ] {
        child = child.env(name, dir.home());
    }
    #[cfg(windows)]
    let path = PathBuf::from(r"\test\xdg");
    #[cfg(not(windows))]
    let path = dir.path("xdg/./folder");
    for name in [
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
    ] {
        child = child.env(name, &path);
    }
    let output = child
        .output(std::time::Duration::from_secs(10))
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn links_on_the_way_to_a_folder_are_followed_and_the_data_folder_is_not() {
    use moepie_cli::{config_home, followed};
    use std::env;
    // Started again below, with a home behind a link.
    if let Some(real) = env::var_os("CLI_LINK_TEST_HOME").map(PathBuf::from) {
        let p = moepie_cli::paths().unwrap();
        let config = real.join("dotfiles").join("config");
        assert_eq!((&p.home, &p.config), (&real, &config));
        assert_eq!(p.data_root().unwrap(), config.join("moepie"));
        if cfg!(windows) {
            assert_eq!((&p.app_data, &p.local), (&real, &real));
        }
        return;
    }
    let sandbox = TestSandbox::new();
    // Windows may name the temporary folder in its short form.
    let dir = moepie_cli::plain(sandbox.home().canonicalize().unwrap());
    let real = dir.join("disk").join("user");
    std::fs::create_dir_all(real.join("dotfiles").join("config")).unwrap();
    let home = dir.join("user");
    link(&real, &home);
    link(&real.join("dotfiles").join("config"), &real.join(".config"));

    assert_eq!(followed(home.clone()), real);
    assert_eq!(followed(home.join("not/yet")), real.join("not/yet"));
    // Without a link, or with nothing to resolve, a path keeps its spelling.
    for same in [real.clone(), dir.join("none/at/all"), home.join("../user")] {
        assert_eq!(followed(same.clone()).as_os_str(), same.as_os_str());
    }
    let config = config_home(&home, None);
    assert_eq!(config, real.join("dotfiles").join("config"));
    assert_eq!(
        config_home(&home, Some(home.join(".config").into())),
        config
    );

    let mut child = moepie_core::proc::Command::new(env::current_exe().unwrap())
        .env_clear()
        .args([
            "--exact",
            "links_on_the_way_to_a_folder_are_followed_and_the_data_folder_is_not",
        ])
        .env("CLI_LINK_TEST_HOME", &real);
    for name in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        child = child.env(name, &home);
    }
    let output = child
        .output(std::time::Duration::from_secs(10))
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    let paths = |home: PathBuf, config: PathBuf| Paths {
        app_data: config.clone(),
        cache: home.join("cache"),
        state: home.join("state"),
        local: home.join("cache"),
        program: dir.join("bin/moepie"),
        home,
        config,
        image: None,
        mount: None,
    };
    let root = config.join("moepie");
    let user = paths(followed(home), config);
    assert_eq!(user.data_root().unwrap(), root);
    // The data folder itself is refused, so nothing lands behind the link.
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    link(&elsewhere, &root);
    assert!(user.data_root().is_err());
}

#[test]
fn commands_can_return_specific_exit_codes() {
    use moepie_cli::{failure, finish};
    use std::process::ExitCode;
    assert_eq!(finish(Ok(())), ExitCode::SUCCESS);
    assert_eq!(
        finish(Err(std::io::Error::other("io error"))),
        ExitCode::FAILURE
    );
    let error = failure(17, "usage unavailable");
    assert_eq!(error.to_string(), "usage unavailable");
    assert_eq!(finish(Err(error)), ExitCode::from(17));
}
