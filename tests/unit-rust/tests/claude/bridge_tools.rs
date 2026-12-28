use super::accounts::{put, row, setup};
use moepie_core::accounts::claude::Cli;
use std::{env, fs, os::unix::fs::PermissionsExt, path::Path};

#[path = "bridge_tool_fixture.rs"]
mod fixture;

#[tokio::test]
async fn print_tools_are_scoped_to_their_parked_run_and_ledger() {
    fixture::roundtrip(true, programs).await;
}

#[tokio::test]
async fn interactive_tools_are_scoped_to_their_parked_run_and_ledger() {
    fixture::roundtrip(false, programs).await;
}

#[tokio::test]
async fn interactive_mcp_before_transcript_delivers_the_tool_once() {
    fixture::mcp_before_transcript(programs).await;
}

fn programs(root: &Path) -> Cli {
    let exe = env::current_exe().unwrap();
    let exe = format!("'{}'", exe.to_str().unwrap().replace('\'', "'\\''"));
    let program = root.join("fake-claude");
    let opener = root.join("fake-moepie");
    let scripts = [
        (
            &program,
            format!(
                r#"#!/bin/sh
set -eu
export FAKE_D2_CLI=1
while [ "$#" -gt 0 ]; do
  case "$1" in
    -p) export FAKE_D2_PRINT=1;;
    --session-id) shift; export FAKE_D2_SESSION="$1";;
    --mcp-config) shift; export FAKE_D2_MCP="$1";;
    --allowedTools) shift; export FAKE_D2_ALLOWED="$1";;
    --tools) shift; [ -z "$1" ];;
  esac
  shift
done
if [ "${{FAKE_D2_PRINT:-}}" = 1 ]; then
  {exe} --exact bridge_tools::fake_claude --nocapture | awk '/^\{{/ {{ print; fflush() }}'
else
  exec {exe} --exact bridge_tools::fake_claude --nocapture
fi
"#
            ),
        ),
        (
            &opener,
            format!(
                r#"#!/bin/sh
set -eu
case "$1" in
  --terminal-child) export FAKE_D2_PROGRAM="$2"; shift 2;;
  --claude-tool-child) unset FAKE_D2_PROGRAM; export FAKE_D2_HELPER=1; shift;;
  *) exit 9;;
esac
while [ "$#" -gt 0 ]; do
  case "$1" in
    -p) exit 9;;
    --session-id) shift; export FAKE_D2_SESSION="$1";;
    --mcp-config) shift; export FAKE_D2_MCP="$1";;
    --allowedTools) shift; export FAKE_D2_ALLOWED="$1";;
  esac
  shift
done
exec {exe} --exact bridge_tools::fake_moepie --nocapture
"#
            ),
        ),
    ];
    for (path, text) in scripts {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    Cli {
        root: root.into(),
        executable: program,
        opener,
        security: None,
        loopback: false,
    }
}

#[test]
fn fake_moepie() {
    if let Some(program) = env::var_os("FAKE_D2_PROGRAM") {
        let session = env::var_os("FAKE_D2_SESSION").unwrap();
        let args = [
            "--terminal-child".into(),
            program,
            "--session-id".into(),
            session,
            "--mcp-config".into(),
            env::var_os("FAKE_D2_MCP").unwrap(),
            "--allowedTools".into(),
            env::var_os("FAKE_D2_ALLOWED").unwrap(),
            "--tools".into(),
            "".into(),
        ];
        std::process::exit(
            moepie_core::proc::terminal_child(&args)
                .unwrap()
                .unwrap()
                .into(),
        );
    }
    if env::var_os("FAKE_D2_HELPER").is_some() {
        let result = moepie_server::claude_tool_child(&["--claude-tool-child".into()]).unwrap();
        std::process::exit(i32::from(result.is_err()));
    }
}

#[test]
fn fake_claude() {
    if env::var_os("FAKE_D2_CLI").is_none() {
        return;
    }
    let session =
        (env::var_os("FAKE_D2_PRINT").is_none()).then(|| env::var("FAKE_D2_SESSION").unwrap());
    fixture::tool_cli(
        session.as_deref(),
        &env::var("FAKE_D2_MCP").unwrap(),
        &env::var("FAKE_D2_ALLOWED").unwrap(),
    );
}
