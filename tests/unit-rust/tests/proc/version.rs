use super::{Family, SOON};
use moepie_core::{accounts::antigravity::Cli, logins::Error};
use moepie_unit_tests::TestSandbox;
use std::{env, fs, os::unix::fs::PermissionsExt};

#[tokio::test]
async fn version_timeout_ends_the_probe_and_its_child() {
    probe(true).await;
}

#[tokio::test]
async fn cancelling_version_check_ends_the_probe_and_its_child() {
    probe(false).await;
}

async fn probe(wait_for_timeout: bool) {
    let sandbox = TestSandbox::new();
    let mut family = Family::new();
    let tool = sandbox.path("synthetic agy");
    std::os::unix::fs::symlink(
        env::current_exe().unwrap(),
        sandbox.path("synthetic agy.helper"),
    )
    .unwrap();
    let script = format!(
        r#"#!/bin/sh
set -eu
[ "$#" -eq 1 ] && [ "$1" = --version ] || exit 1
export MOEPIE_TEST_ROLE='parent {}'
exec "$0.helper" helper_program --exact --nocapture
"#,
        family.address()
    );
    fs::write(&tool, script).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let home = Cli::local(tool).unwrap().home(sandbox.home()).unwrap();
    let mut check = Box::pin(home.check_version());
    assert!(futures_util::poll!(check.as_mut()).is_pending());
    family.meet();
    if wait_for_timeout {
        let result = tokio::time::timeout(SOON, check).await;
        assert_eq!(
            result.expect("version probe did not stop"),
            Err(Error::Timeout)
        );
    } else {
        drop(check);
    }
    family.assert_gone();
    home.close().unwrap();
}
