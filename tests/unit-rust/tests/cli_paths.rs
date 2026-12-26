use moepie_cli::Paths;
use moepie_unit_tests::TestSandbox;
use std::path::PathBuf;

#[test]
fn no_missing_input_may_select_a_host_directory() {
    let sandbox = TestSandbox::create();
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
