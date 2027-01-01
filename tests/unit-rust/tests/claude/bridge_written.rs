use super::{fixture, programs, setup};
use moepie_core::gateway_settings::GatewaySettings;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

#[path = "bridge_revision.rs"]
mod revision;

async fn gateway(root: &Path, print: bool) -> fixture::Gateway {
    let settings = GatewaySettings {
        claude_print_mode: print,
        ..Default::default()
    };
    fixture::Gateway::start(root, settings, programs(root)).await
}

fn request(gateway: &fixture::Gateway, stream: bool, pattern: &str) -> reqwest::RequestBuilder {
    let mut messages = vec![json!({"role":"user","content":"synthetic-lookup"})];
    if pattern == "HISTORY" {
        messages.extend([
            json!({"role":"assistant","content":[{"type":"tool_use","id":"old_1","name":"lookup","input":{"item":"past"}}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"old_1","content":"prior answer"}]}),
            json!({"role":"assistant","content":"Done."}),
        ]);
    }
    messages
        .push(json!({"role":"user","content":format!("synthetic-lookup CHECK-WRITTEN-{pattern}")}));
    messages_request(gateway, stream, pattern, json!(messages))
}

fn messages_request(
    gateway: &fixture::Gateway,
    stream: bool,
    pattern: &str,
    messages: Value,
) -> reqwest::RequestBuilder {
    let mut body = json!({"model":format!("claude/{}",fixture::MODEL),"max_tokens":128,
        "stream":stream,"messages":messages,"tools":[{"name":"lookup","input_schema":{"type":"object"}}]});
    if matches!(pattern, "NOINPUT" | "SIGNED") {
        body["tool_choice"] = json!({"type":"none"});
    }
    gateway
        .client
        .post(&gateway.endpoint)
        .header("anthropic-version", "2023-06-01")
        .header("x-session-id", format!("written-{pattern}"))
        .json(&body)
}

async fn read(response: reqwest::Response, stream: bool) -> Value {
    let status = response.status();
    let media = response.headers().get("content-type").cloned();
    let body = response.text().await.unwrap();
    assert_eq!(status, 200, "{body}");
    let media = media.unwrap();
    if stream {
        assert_eq!(media, "text/event-stream");
        assert_eq!(body.matches("event: message_start\n").count(), 1, "{body}");
        fixture::decode_reply(&body)
    } else {
        assert_eq!(media, "application/json");
        serde_json::from_str(&body).unwrap_or_else(|error| panic!("{media:?}: {error}: {body}"))
    }
}

async fn probe(print: bool, stream: bool, pattern: &str) -> (Value, String, Option<String>) {
    let (temp, _) = setup();
    let root = temp.path();
    let gateway = gateway(root, print).await;
    let reply = read(
        request(&gateway, stream, pattern).send().await.unwrap(),
        stream,
    )
    .await;
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
    assert!(!root.join(format!("extra-input-{pattern}")).exists());
    let prompt = fs::read_to_string(root.join(format!("probe-prompt-{pattern}"))).unwrap();
    let next = fs::read_to_string(root.join(format!("second-input-{pattern}"))).ok();
    (reply, prompt, next)
}

async fn call(print: bool, stream: bool, pattern: &str) {
    let (reply, _, next) = probe(print, stream, pattern).await;
    let next = next.expect("the child did not reach the end of its first reply");
    assert!(
        !next.is_empty(),
        "stdin closed without a corrective turn, reply={reply}"
    );
    assert!(next.contains("Text like that runs nothing"));
    if print {
        let row: Value = serde_json::from_str(&next).unwrap();
        assert_eq!(row["message"]["role"], "user");
    }
    assert_call(
        &reply,
        if pattern == "UTF8" {
            "好的。🦀\n"
        } else {
            "Before.\n"
        },
        (18, 8),
    );
}

fn assert_call(reply: &Value, prefix: &str, (input, output): (u64, u64)) {
    assert_eq!(reply["stop_reason"], "tool_use", "{reply}");
    assert_eq!(reply["usage"]["input_tokens"], input, "{reply}");
    assert_eq!(reply["usage"]["output_tokens"], output, "{reply}");
    let blocks = reply["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2, "{reply}");
    assert_eq!(blocks[0]["text"], prefix);
    assert_eq!(blocks[1]["type"], "tool_use");
    let id = blocks[1]["id"].as_str().unwrap();
    assert!(id.starts_with("toolu_") && id != "toolu_fake");
    assert_eq!(blocks[1]["name"], "lookup");
    assert_eq!(
        blocks[1]["input"]["item"], "synthetic",
        "a parsed look-alike is not a real call"
    );
    assert!(!reply.to_string().contains("invented"));
}

#[tokio::test]
async fn print_bracket_line() {
    call(true, true, "LINE").await;
}
#[tokio::test]
async fn print_whole_line() {
    call(true, false, "LINE").await;
}
#[tokio::test]
async fn print_bare_invoke() {
    call(true, true, "INVOKE").await;
}
#[tokio::test]
async fn print_wrapped_invoke() {
    call(true, true, "WRAPPED").await;
}
#[tokio::test]
async fn terminal_bracket_line() {
    call(false, true, "LINE").await;
}
#[tokio::test]
async fn terminal_bare_invoke() {
    call(false, true, "INVOKE").await;
}
#[tokio::test]
async fn terminal_wrapped_invoke() {
    call(false, true, "WRAPPED").await;
}
#[tokio::test]
async fn midline_control() {
    for print in [true, false] {
        let (reply, prompt, _) = probe(print, true, "MIDDLE").await;
        assert_eq!(reply["stop_reason"], "end_turn");
        assert_eq!(
            reply["content"][0]["text"],
            "An example is [tool call lookup] in plain text."
        );
        assert!(!prompt.contains("tool_use"));
        assert!(!prompt.contains("record calls made earlier"));
    }
}

#[tokio::test]
async fn similar_openings_and_midline_xml_keep_their_utf8_text() {
    for print in [true, false] {
        let (reply, _, next) = probe(print, true, "LITERALS").await;
        assert!(next.is_none());
        assert_eq!(reply["stop_reason"], "end_turn");
        assert_eq!(
            text(&reply),
            "一只猫\n[tooling] fixed\n[tool]\n  [tool calls] are made with tools\nuse <invoke name=\"x\"> to call\n<invoked> later\n  [工具] 调用 …\n[tool callé]\n\n<function_call"
        );
    }
}

#[tokio::test]
async fn translated_reply_keeps_the_second_written_invocation_as_text() {
    for print in [true, false] {
        let (temp, _) = setup();
        let root = temp.path();
        let gateway = gateway(root, print).await;
        let endpoint = gateway
            .endpoint
            .replace("/v1/messages", "/v1/chat/completions");
        let response = gateway.client.post(endpoint).json(&json!({
            "model":format!("claude/{}",fixture::MODEL), "max_tokens":128, "stream":false,
            "messages":[{"role":"user","content":"synthetic-lookup CHECK-WRITTEN-AGAIN"}],
            "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]
        })).send().await.unwrap();
        let status = response.status();
        let reply: Value = response.json().await.unwrap();
        assert_eq!(status, 200, "{reply}");
        assert_eq!(reply["choices"][0]["finish_reason"], "stop", "{reply}");
        let message = &reply["choices"][0]["message"];
        assert!(message.get("tool_calls").is_none(), "{reply}");
        assert!(
            message["content"]
                .as_str()
                .unwrap()
                .contains("<invoke name=\"lookup\">"),
            "{reply}"
        );
        gateway.shutdown().await;
        assert!(!root.join("extra-input-AGAIN").exists());
        assert_eq!(fixture::workspaces(root), 0);
    }
}

async fn history(print: bool) {
    let (_, text, _) = probe(print, true, "HISTORY").await;
    assert!(
        text.contains("old_1") && text.contains("tool_use") && text.contains("tool_result"),
        "{text}"
    );
    assert!(
        text.contains("record calls made earlier") && text.contains("calls nothing"),
        "no explicit reminder about historical tools"
    );
}
#[tokio::test]
async fn print_history() {
    history(true).await;
}
#[tokio::test]
async fn terminal_history() {
    history(false).await;
}

#[tokio::test]
async fn terminal_whole_line() {
    call(false, false, "LINE").await;
}

#[tokio::test]
async fn a_corrected_json_tool_call_accepts_a_streaming_client_result() {
    for print in [true, false] {
        let (temp, _) = setup();
        let root = temp.path();
        let gateway = gateway(root, print).await;
        let first = read(
            request(&gateway, false, "LINE").send().await.unwrap(),
            false,
        )
        .await;
        assert_call(&first, "Before.\n", (18, 8));
        let messages = json!([
            {"role":"user","content":"synthetic-lookup"},
            {"role":"user","content":"synthetic-lookup CHECK-WRITTEN-LINE"},
            {"role":"assistant","content":first["content"]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":first["content"][1]["id"],"content":"the real callback returned"}]}
        ]);
        let next = messages_request(&gateway, true, "LINE", messages)
            .send()
            .await
            .unwrap();
        let reply = read(next, true).await;
        assert_eq!(text(&reply), "the real callback returned");
        assert_eq!(reply["stop_reason"], "end_turn");
        assert_eq!(reply["usage"]["input_tokens"], 11);
        assert_eq!(reply["usage"]["output_tokens"], 5);
        gateway.shutdown().await;
        assert_eq!(fixture::workspaces(root), 0);
    }
}

#[tokio::test]
async fn corrective_terminal_checks_new_user_row() {
    call(false, true, "STALE").await;
}

#[tokio::test]
async fn a_real_tool_takes_priority_without_correction() {
    for print in [true, false] {
        let (reply, _, next) = probe(print, false, "REAL").await;
        assert_call(&reply, "Before.\n", (7, 3));
        assert!(next.is_none());
    }
}

#[tokio::test]
async fn repeated_written_invocation_is_returned_verbatim_once() {
    for print in [true, false] {
        let (reply, _, next) = probe(print, true, "AGAIN").await;
        assert!(next.unwrap().contains("Text like that runs nothing"));
        assert_eq!(reply["stop_reason"], "end_turn", "{reply}");
        assert_eq!(reply["usage"]["input_tokens"], 24);
        assert_eq!(reply["usage"]["output_tokens"], 11);
        assert_eq!(
            text(&reply),
            "Before.\nStill writing.\n<invoke name=\"lookup\"><parameter name=\"item\">written</parameter></invoke>"
        );
    }
}

#[tokio::test]
async fn written_invocation_without_a_corrective_input_is_verbatim() {
    for print in [true, false] {
        let (reply, _, next) = probe(print, false, "NOINPUT").await;
        assert!(next.is_none());
        assert_eq!(reply["stop_reason"], "end_turn", "{reply}");
        assert_eq!(reply["usage"]["input_tokens"], 11);
        assert_eq!(reply["usage"]["output_tokens"], 5);
        assert_eq!(
            text(&reply),
            "Before.\n<invoke name=\"lookup\"><parameter name=\"item\">written</parameter></invoke>\n*Result: invented*"
        );
    }
}

fn text(reply: &Value) -> String {
    reply["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            assert_eq!(block["type"], "text", "{reply}");
            block["text"].as_str().unwrap()
        })
        .collect()
}

#[tokio::test]
async fn concurrent_utf8_and_invoke_corrections_are_isolated() {
    for print in [true, false] {
        let (temp, _) = setup();
        let root = temp.path();
        let gateway = gateway(root, print).await;
        let run = |pattern: &'static str| {
            let request = request(&gateway, true, pattern);
            async move { read(request.send().await.unwrap(), true).await }
        };
        let (utf8, invoke) = tokio::join!(run("UTF8"), run("INVOKE"));
        assert_call(&utf8, "好的。🦀\n", (18, 8));
        assert_call(&invoke, "Before.\n", (18, 8));
        assert_ne!(utf8["content"][1]["id"], invoke["content"][1]["id"]);
        gateway.shutdown().await;
        assert_eq!(fixture::workspaces(root), 0);
    }
}

#[tokio::test]
async fn failed_cli_result_is_not_retried_or_reported_as_success() {
    for print in [true, false] {
        for pattern in ["FAILED", "FAILED-NEXT"] {
            let (temp, _) = setup();
            let root = temp.path();
            let gateway = gateway(root, print).await;
            let response = request(&gateway, true, pattern).send().await.unwrap();
            assert_eq!(response.status(), 400, "{}", response.text().await.unwrap());
            gateway.shutdown().await;
            assert_eq!(
                root.join(format!("second-input-{pattern}")).exists(),
                pattern == "FAILED-NEXT"
            );
            assert_eq!(fixture::workspaces(root), 0);
        }
    }
}

async fn stalled_correction(print: bool, timeout: bool) {
    stalled_turn(print, timeout, "HALT").await;
}

async fn stalled_turn(print: bool, timeout: bool, pattern: &str) {
    let (temp, _) = setup();
    let root = temp.path();
    let gateway = gateway(root, print).await;
    let mut send = request(&gateway, false, pattern);
    if timeout {
        send = send.timeout(Duration::from_secs(8));
    }
    let pending = tokio::spawn(send.send());
    tokio::time::timeout(fixture::WAIT, async {
        let marker = if matches!(pattern, "UNWRITTEN" | "REPLACED") {
            "owned-transcript".into()
        } else {
            format!("second-input-{pattern}")
        };
        while !root.join(&marker).exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(!pending.is_finished());
    let transcripts = if matches!(pattern, "UNWRITTEN" | "REPLACED") {
        let owned =
            std::path::PathBuf::from(fs::read_to_string(root.join("owned-transcript")).unwrap());
        assert!(owned.is_file());
        assert!(
            owned
                .canonicalize()
                .unwrap()
                .starts_with(root.canonicalize().unwrap())
        );
        assert_eq!(owned.extension().unwrap(), "jsonl");
        if pattern == "REPLACED" {
            fs::rename(&owned, owned.with_file_name("synthetic-moved.jsonl")).unwrap();
            fs::write(&owned, "replacement session").unwrap();
        }
        let neighbor = owned.with_file_name("synthetic-unrelated.jsonl");
        fs::write(&neighbor, "other session").unwrap();
        Some((owned, neighbor))
    } else {
        None
    };
    if !timeout {
        gateway
            .running
            .gateway
            .services()
            .claude
            .as_ref()
            .unwrap()
            .shutdown()
            .await;
    }
    let result = tokio::time::timeout(fixture::WAIT, pending)
        .await
        .unwrap()
        .unwrap();
    if timeout {
        assert!(result.unwrap_err().is_timeout());
    } else {
        let response = result.unwrap();
        assert!(
            response.status().is_server_error(),
            "{}",
            response.text().await.unwrap()
        );
    }
    tokio::time::timeout(fixture::WAIT, async {
        while fixture::workspaces(root) != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
    if let Some((owned, neighbor)) = transcripts {
        if pattern == "REPLACED" {
            assert_eq!(fs::read_to_string(owned).unwrap(), "replacement session");
        } else {
            assert!(!owned.exists(), "owned transcript still exists: {owned:?}");
        }
        assert_eq!(fs::read_to_string(neighbor).unwrap(), "other session");
    }
}

#[tokio::test]
async fn stalled_corrective_turn_releases_the_process_on_timeout() {
    for print in [true, false] {
        stalled_correction(print, true).await;
    }
}

#[tokio::test]
async fn stalled_corrective_turn_releases_the_process_on_shutdown() {
    for print in [true, false] {
        stalled_correction(print, false).await;
    }
}
