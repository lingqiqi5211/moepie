use super::accounts::{put, row, setup};
use moepie_core::accounts::claude::Cli;
use std::{env, fs, os::unix::fs::PermissionsExt, path::Path};

#[path = "bridge_tool_fixture.rs"]
mod fixture;
#[path = "bridge_late.rs"]
mod late;
#[path = "bridge_written.rs"]
mod written;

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

#[tokio::test]
async fn a_fresh_tool_result_requires_a_self_contained_history() {
    use serde_json::json;
    let (temp, _) = setup();
    let root = temp.path();
    let gateway = fixture::Gateway::start(root, Default::default(), programs(root)).await;
    let user = json!({"role":"user","content":"synthetic-lookup"});
    let tool = json!({"role":"assistant","content":[{"type":"tool_use","id":"source-tool-1","name":"lookup","input":{}}]});
    let result = json!({"type":"tool_result","tool_use_id":"source-tool-1","content":"synthetic-result-history"});
    let tail = json!({"role":"user","content":[result,{"type":"text","text":"user supplement"}]});
    let send = |messages: serde_json::Value| {
        gateway
            .client
            .post(&gateway.endpoint)
            .header("anthropic-version", "2023-06-01")
            .header("x-session-id", "cold-tool-result")
            .json(
                &json!({"model":format!("claude/{}", fixture::MODEL),"max_tokens":30,"stream":true,
            "messages":messages,"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),
            )
            .send()
    };
    let response = send(json!([user, tool, tail])).await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    assert_eq!(
        fixture::decode_reply(&body)["content"][0]["text"],
        "reconstructed from user history"
    );
    for (scenario, bad) in [
        ("detached result", json!([user, tail])),
        (
            "duplicate result",
            json!([user,tool,{"role":"user","content":[result,result]}]),
        ),
        (
            "missing explicit result",
            json!([user,{"role":"assistant","content":[tool["content"][0],{"type":"tool_use","id":"source-tool-2","name":"lookup","input":{}}]},tail]),
        ),
    ] {
        assert_eq!(
            send(bad).await.unwrap().status().as_u16(),
            400,
            "{scenario}"
        );
        assert_eq!(fixture::workspaces(root), 0);
    }
    let response = send(
        json!([user,tool,tail,{"role":"assistant","content":"reconstructed from user history"},
        {"role":"user","content":"synthetic next question"}]),
    )
    .await
    .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    assert_eq!(
        fixture::decode_reply(&body)["content"][0]["text"],
        "answered the ordinary next question"
    );
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
}

#[tokio::test]
async fn a_matched_result_with_user_text_reaps_and_rebuilds_in_both_modes() {
    for print in [false, true] {
        rebuild_issued_result(print, false).await;
    }
}

#[tokio::test]
async fn a_naturally_expired_interactive_tool_can_rebuild_after_process_cleanup() {
    rebuild_issued_result(false, true).await;
}

async fn rebuild_issued_result(print: bool, expire: bool) {
    use moepie_core::gateway_settings::GatewaySettings;
    use serde_json::json;
    let (temp, _) = setup();
    let root = temp.path();
    let settings = GatewaySettings {
        claude_print_mode: print,
        claude_runs_most: 1,
        ..Default::default()
    };
    let gateway = fixture::Gateway::start(root, settings, programs(root)).await;
    let send = |messages: serde_json::Value| {
        gateway
            .client
            .post(&gateway.endpoint)
            .header("anthropic-version", "2023-06-01")
            .header("x-session-id", "live-tool-supplement")
            .json(
                &json!({"model":format!("claude/{}", fixture::MODEL),"max_tokens":30,"stream":true,
                "messages":messages,"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),
            )
            .send()
    };
    let user = json!({"role":"user","content":"synthetic-lookup"});
    let response = send(json!([user])).await.unwrap();
    assert!(response.status().is_success());
    let offered = fixture::decode_reply(&response.text().await.unwrap());
    assert_eq!(offered["stop_reason"], "tool_use");
    let old = fs::read_dir(root.join("v2"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("claude-reply-")
        })
        .unwrap()
        .path();
    let result = json!({"type":"tool_result","tool_use_id":offered["content"][0]["id"],"content":"synthetic-result-history"});
    let request = json!([user,{"role":"assistant","content":offered["content"]},
            {"role":"user","content":[result,{"type":"text","text":"user supplement"}]}]);
    let mut tampered = request.clone();
    tampered[0]["content"] = "modified old history".into();
    assert_eq!(send(tampered).await.unwrap().status().as_u16(), 400);
    assert!(old.is_dir());
    if expire {
        // Advance the parked Tokio deadline while leaving the real
        // terminal and MCP helper running under process supervision.
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(81)).await;
        tokio::time::resume();
        tokio::time::timeout(fixture::WAIT, async {
            while old.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }
    let response = send(request.clone()).await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    assert_eq!(
        fixture::decode_reply(&body)["content"][0]["text"],
        "reconstructed from user history"
    );
    assert!(!old.exists());
    assert_eq!(send(request).await.unwrap().status().as_u16(), 400);
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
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
export FAKE_D2_ROOT="${{0%/*}}"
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
  if [ -f "$FAKE_D2_ROOT/closed-print-input" ]; then
    IFS= read -r FAKE_D2_FIRST
    export FAKE_D2_FIRST
    exec 0</dev/null
  fi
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
        if Path::new(&program).with_file_name("close-input").exists() {
            fixture::tool_cli(
                session.to_str(),
                &env::var("FAKE_D2_MCP").unwrap(),
                &env::var("FAKE_D2_ALLOWED").unwrap(),
            );
            return;
        }
        let args = [
            "--terminal-child".into(),
            program,
            "--session-id".into(),
            session,
            "--mcp-config".into(),
            env::var_os("FAKE_D2_MCP").unwrap(),
            "--allowedTools".into(),
            env::var_os("FAKE_D2_ALLOWED").unwrap_or_default(),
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
        &env::var("FAKE_D2_ALLOWED").unwrap_or_default(),
    );
}
