use super::*;

async fn continue_written(
    print: bool,
    stream: bool,
    pattern: &str,
    prefix: &str,
    usage: (u64, u64),
) {
    let (temp, _) = setup();
    let root = temp.path();
    let gateway = gateway(root, print).await;
    let first = read(
        request(&gateway, stream, pattern).send().await.unwrap(),
        stream,
    )
    .await;
    assert_call(&first, prefix, usage);
    let messages = json!([
        {"role":"user","content":"synthetic-lookup"},
        {"role":"user","content":format!("synthetic-lookup CHECK-WRITTEN-{pattern}")},
        {"role":"assistant","content":first["content"]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":first["content"][1]["id"],"content":"the verified callback returned"}]}
    ]);
    for index in [0, 1] {
        let mut changed = messages.clone();
        if index == 0 {
            changed[2]["content"][0]["text"] = "rewritten preamble".into();
        } else {
            changed[2]["content"][1]["input"]["item"] = "changed argument".into();
        }
        let reply = messages_request(&gateway, !stream, pattern, changed)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 400);
    }
    let next = messages_request(&gateway, !stream, pattern, messages)
        .send()
        .await
        .unwrap();
    let reply = read(next, !stream).await;
    assert_eq!(text(&reply), "the verified callback returned");
    assert_eq!(reply["stop_reason"], "end_turn");
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
}

#[tokio::test]
async fn resumes_exact_multiblock_correction_and_rejects_tampering() {
    for (print, stream) in [(true, false), (false, true)] {
        continue_written(
            print,
            stream,
            "MULTI",
            "Before.\nAnother line.\nCalling lookup now.\n",
            (18, 8),
        )
        .await;
    }
}

#[tokio::test]
async fn resumes_exact_real_tool_with_multiblock_preamble() {
    for (print, stream) in [(false, false), (true, true)] {
        continue_written(
            print,
            stream,
            "REAL-MULTI",
            "Before.\nAnother line.\n",
            (7, 3),
        )
        .await;
    }
}

#[tokio::test]
async fn resumes_exact_tool_after_empty_correction_prefix() {
    for (print, stream) in [(true, false), (false, true)] {
        continue_written(print, stream, "EMPTY", "Calling lookup now.\n", (18, 8)).await;
    }
}

#[tokio::test]
async fn removes_only_owned_transcript_on_shutdown_before_new_user_row() {
    stalled_turn(false, false, "UNWRITTEN").await;
}

#[tokio::test]
async fn removes_only_owned_transcript_on_timeout_before_new_user_row() {
    stalled_turn(false, true, "UNWRITTEN").await;
}

#[tokio::test]
async fn preserves_replacement_at_owned_transcript_path_on_shutdown() {
    stalled_turn(false, false, "REPLACED").await;
}

#[tokio::test]
async fn print_correction_falls_back_when_cli_has_closed_its_input() {
    let (temp, _) = setup();
    let root = temp.path();
    fs::write(root.join("closed-print-input"), "").unwrap();
    let gateway = gateway(root, true).await;
    let reply = read(
        request(&gateway, false, "CLOSED-INPUT")
            .send()
            .await
            .unwrap(),
        false,
    )
    .await;
    assert_eq!(reply["stop_reason"], "end_turn", "{reply}");
    assert_eq!(
        text(&reply),
        "Before.\n<invoke name=\"lookup\"><parameter name=\"item\">written</parameter></invoke>\n*Result: invented*"
    );
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
}

#[tokio::test]
async fn malformed_second_usage_retains_first_turn_counters() {
    for print in [true, false] {
        let (reply, _, next) = probe(print, false, "ODD-USAGE").await;
        assert!(next.is_some());
        assert_call(&reply, "Before.\n", (11, 5));
    }
}

#[tokio::test]
async fn cache_usage_is_combined_and_recorded_on_the_corrected_request() {
    use moepie_core::usage::{Filter, Ledger, Page, SqliteLedger};
    for (print, stream) in [(true, false), (false, true)] {
        let (temp, _) = setup();
        let root = temp.path();
        let gateway = gateway(root, print).await;
        let reply = read(
            request(&gateway, stream, "CACHE").send().await.unwrap(),
            stream,
        )
        .await;
        assert_call(&reply, "Before.\n", (18, 8));
        let usage = &reply["usage"];
        assert_eq!(usage["cache_read_input_tokens"], 6);
        assert_eq!(usage["cache_creation_input_tokens"], 8);
        assert_eq!(
            usage["cache_creation"],
            json!({"ephemeral_5m_input_tokens":5,"ephemeral_1h_input_tokens":3})
        );
        gateway.shutdown().await;
        let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
        let entries = ledger
            .requests(&Filter::default(), &Page::default())
            .unwrap();
        assert_eq!(entries.items.len(), 1);
        let actual = &entries.items[0].record;
        assert_eq!(
            (
                actual.input,
                actual.output,
                actual.cache_read,
                actual.cache_write,
                actual.cache_write_1h
            ),
            (18, 8, 6, 8, 3)
        );
        ledger.close().unwrap();
    }
}

#[tokio::test]
async fn native_messages_preserve_signed_and_redacted_thinking() {
    for print in [true, false] {
        let (temp, _) = setup();
        let root = temp.path();
        let gateway = gateway(root, print).await;
        let response = request(&gateway, false, "SIGNED").send().await.unwrap();
        assert_eq!(response.status(), 200);
        let reply: Value = response.json().await.unwrap();
        assert_eq!(
            reply["content"],
            json!([
                {"type":"thinking","thinking":"synthetic thought","signature":"sig_synthetic"},
                {"type":"redacted_thinking","data":"synthetic-sealed"},
                {"type":"text","text":"synthetic answer"}
            ])
        );
        let response = request(&gateway, true, "SIGNED").send().await.unwrap();
        assert_eq!(response.status(), 200);
        let body = response.text().await.unwrap();
        let events: Vec<Value> = body
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|row| serde_json::from_str(row).unwrap())
            .collect();
        let signature: String = events
            .iter()
            .filter_map(|row| row["delta"]["signature"].as_str())
            .collect();
        assert_eq!(signature, "sig_synthetic", "{body}");
        assert!(
            events
                .iter()
                .any(|row| row["content_block"]["data"] == "synthetic-sealed"),
            "{body}"
        );
        gateway.shutdown().await;
    }
}

#[tokio::test]
async fn translated_streams_keep_repeated_call_text_literal() {
    let (temp, _) = setup();
    let root = temp.path();
    let gateway = gateway(root, true).await;
    let content = "synthetic-lookup CHECK-WRITTEN-AGAIN";
    let model = format!("claude/{}", fixture::MODEL);
    let schema = json!({"type":"object"});
    for (path, request, stop, promoted) in [
        (
            "/v1/chat/completions".into(),
            json!({"model":model,"stream":true,"messages":[{"role":"user","content":content}],"tools":[{"type":"function","function":{"name":"lookup","parameters":schema}}]}),
            "\"finish_reason\":\"stop\"",
            "\"tool_calls\":",
        ),
        (
            "/v1/responses".into(),
            json!({"model":model,"stream":true,"input":content,"tools":[{"type":"function","name":"lookup","parameters":schema}]}),
            "response.completed",
            "\"type\":\"function_call\"",
        ),
        (
            format!(
                "/v1beta/models/claude%2F{}:streamGenerateContent?alt=sse",
                fixture::MODEL
            ),
            json!({"contents":[{"role":"user","parts":[{"text":content}]}],"tools":[{"functionDeclarations":[{"name":"lookup","parameters":schema}]}]}),
            "\"finishReason\":\"STOP\"",
            "\"functionCall\":",
        ),
    ] {
        let endpoint = gateway.endpoint.replace("/v1/messages", &path);
        let response = gateway
            .client
            .post(endpoint)
            .json(&request)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, 200, "{path}: {body}");
        assert!(
            body.contains(stop) && body.contains("<invoke name="),
            "{path}: {body}"
        );
        assert!(!body.contains(promoted), "{path}: {body}");
    }
    gateway.shutdown().await;
}
