//! Run the bridge against a local MCP client and the real SQLite ledger.
use super::{fixture, programs, setup};
use moepie_core::usage::{Filter, Ledger, Page, SqliteLedger};
use serde_json::{Value, json};

// Input, output, cache read, total cache write, 5-minute and 1-hour writes.
type Counts = [i64; 6];
const FULL: Counts = [210, 45, 34, 23, 15, 8];
const FIRST: Counts = [100, 20, 17, 12, 8, 4];
const WRITTEN: Counts = [150, 30, 23, 15, 10, 5];
const SECOND_AND_END: Counts = [73, 23, 16, 11, 6, 5];
const END: Counts = [13, 8, 5, 3, 1, 2];
const PLAIN: Counts = [113, 28, 22, 15, 9, 6];
const ZERO: Counts = [0; 6];

fn counts(usage: &Value) -> Counts {
    let read = |field: &Value| field.as_i64().unwrap_or_default();
    [
        read(&usage["input_tokens"]),
        read(&usage["output_tokens"]),
        read(&usage["cache_read_input_tokens"]),
        read(&usage["cache_creation_input_tokens"]),
        read(&usage["cache_creation"]["ephemeral_5m_input_tokens"]),
        read(&usage["cache_creation"]["ephemeral_1h_input_tokens"]),
    ]
}

// Check both raw frames before the client decoder can reconstruct 5m
// from the total and 1h, masking a missing or incorrect wire count.
fn check_frames(body: &str) -> Value {
    let mut reply = fixture::decode_reply(body);
    let frame = |kind: &str| {
        let rows = body
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|item| item["type"] == kind)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1, "{kind}: {body}");
        rows.into_iter().next().unwrap()
    };
    let start = frame("message_start");
    let delta = frame("message_delta");
    let mut expected = delta["usage"].clone();
    expected["output_tokens"] = 0.into();
    assert_eq!(start["message"]["usage"], expected, "{body}");
    assert_eq!(counts(&reply["usage"]), counts(&delta["usage"]), "{body}");
    reply["usage"] = delta["usage"].clone();
    reply
}

async fn exchange(gateway: &fixture::Gateway, stream: bool, messages: &[Value]) -> Value {
    let response = gateway
        .client
        .post(&gateway.endpoint)
        .header("anthropic-version", "2023-06-01")
        .header("x-session-id", "late")
        .json(
            &json!({"model":format!("claude/{}",fixture::MODEL),"max_tokens":100,
            "stream":stream,"messages":messages,
            "tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),
        )
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, 200, "{body}");
    if stream {
        assert_eq!(body.matches("event: message_stop\n").count(), 1, "{body}");
        check_frames(&body)
    } else {
        serde_json::from_str(&body).unwrap()
    }
}

async fn exercise(case: &str, stream: bool, rounds: usize) -> (Vec<Counts>, Vec<Counts>) {
    let (temp, _) = setup();
    let root = temp.path();
    if case == "closed" {
        std::fs::write(root.join("close-input"), "").unwrap();
    }
    let gateway = fixture::Gateway::start(root, Default::default(), programs(root)).await;
    let mut messages =
        vec![json!({"role":"user","content":format!("synthetic-lookup TEST-LATE-{case}")})];
    let mut replies = Vec::new();
    for n in 1..=rounds {
        let reply = exchange(&gateway, stream, &messages).await;
        if case == "totals"
            || (matches!(case, "output-only" | "classify") && (n == 3 || case == "classify"))
        {
            assert!(reply["usage"].get("cache_creation").is_none(), "{reply}");
        }
        replies.push(counts(&reply["usage"]));
        if n == rounds {
            assert_eq!(reply["stop_reason"], "end_turn", "{reply}");
            let expected = match case {
                "closed" => "Preface.\n[tool call lookup]",
                "end" | "after-written" | "split" => "Preface.\nCorrected.",
                _ => "End.",
            };
            assert_eq!(reply["content"], json!([{"type":"text","text":expected}]));
        } else {
            assert_eq!(reply["stop_reason"], "tool_use", "{reply}");
            let blocks = reply["content"].as_array().unwrap();
            let tool = blocks.last().unwrap();
            assert_eq!(tool["type"], "tool_use");
            assert_eq!(tool["name"], "lookup");
            assert_eq!(tool["input"], json!({"n":n}));
            let corrected = n == 2 && !matches!(case, "twice" | "classify" | "output-only");
            assert_eq!(blocks.len(), if corrected { 2 } else { 1 });
            if blocks.len() == 2 {
                assert_eq!(blocks[0]["text"], "Preface.\n");
            }
            messages.push(json!({"role":"assistant","content":blocks}));
            messages.push(json!({"role":"user","content":[{"type":"tool_result",
                "tool_use_id":tool["id"],"content":format!("done {n}")}]}));
        }
    }
    gateway.shutdown().await;
    assert_eq!(fixture::workspaces(root), 0);
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap();
    let recorded = rows
        .items
        .iter()
        .rev()
        .map(|item| {
            let r = &item.record;
            [
                r.input,
                r.output,
                r.cache_read,
                r.cache_write,
                r.cache_write - r.cache_write_1h,
                r.cache_write_1h,
            ]
        })
        .collect();
    ledger.close().unwrap();
    (replies, recorded)
}

async fn verify(case: &str, expected: &[Counts]) {
    let json = exercise(case, false, expected.len()).await;
    let sse = exercise(case, true, expected.len()).await;
    let pair = (expected.to_vec(), expected.to_vec());
    assert_eq!(
        (json, sse),
        (pair.clone(), pair),
        "{case}: (JSON, SSE), each (wire, SQLite)"
    );
}

#[tokio::test]
async fn corrected_text_counts_the_late_tool_once() {
    verify("end", &[ZERO, FULL]).await;
}

#[tokio::test]
async fn corrected_tool_counts_the_late_tool_once() {
    verify("tool", &[ZERO, FULL, END]).await;
}

#[tokio::test]
async fn corrected_early_tool_carries_its_own_usage_forward() {
    verify("early", &[ZERO, WRITTEN, SECOND_AND_END]).await;
}

#[tokio::test]
async fn tool_report_after_written_text_still_counts() {
    verify("after-written", &[ZERO, FULL]).await;
}

#[tokio::test]
async fn updated_report_across_correction_replaces_the_earlier_snapshot() {
    verify("split", &[ZERO, FULL]).await;
}

#[tokio::test]
async fn updated_report_after_parking_charges_only_the_difference() {
    verify(
        "increase",
        &[ZERO, [150, 34, 24, 16, 10, 6], [73, 19, 15, 10, 6, 4]],
    )
    .await;
}

#[tokio::test]
async fn disconnected_correction_input_returns_literal_text_and_usage() {
    verify("closed", &[ZERO, WRITTEN]).await;
}

#[tokio::test]
async fn late_totals_without_a_cache_breakdown_do_not_invent_one() {
    for stream in [false, true] {
        let (replies, ledger) = exercise("totals", stream, 2).await;
        assert_eq!(replies, [ZERO, [113, 28, 22, 15, 0, 0]]);
        // The ledger stores total and 1h. Its unclassified remainder is 15.
        assert_eq!(ledger, [ZERO, [113, 28, 22, 15, 15, 0]]);
    }
}

#[tokio::test]
async fn plain_late_tool_is_counted_once() {
    verify("plain", &[ZERO, PLAIN]).await;
}

#[tokio::test]
async fn consecutive_early_tools_charge_their_own_late_rows() {
    verify("twice", &[ZERO, FIRST, SECOND_AND_END]).await;
}

#[tokio::test]
async fn ordinary_report_after_final_text_before_turn_end_counts() {
    verify("after-text", &[ZERO, PLAIN]).await;
}

#[tokio::test]
async fn ordinary_continuation_without_usage_keeps_the_previous_snapshot() {
    verify("no-usage", &[ZERO, PLAIN]).await;
}

#[tokio::test]
async fn late_text_before_a_tool_without_usage_counts_once() {
    verify("split-row", &[ZERO, PLAIN]).await;
}

#[tokio::test]
async fn text_before_early_parking_counts_when_the_tool_row_arrives() {
    verify("park-row", &[ZERO, PLAIN]).await;
}

#[tokio::test]
async fn unconfirmed_text_cannot_supply_other_tool_usage() {
    verify("other-row", &[ZERO, END]).await;
}

#[tokio::test]
async fn synthetic_metadata_after_a_callback_is_ignored() {
    verify("synthetic", &[ZERO, PLAIN]).await;
}

#[tokio::test]
async fn late_output_growth_does_not_invent_cache_durations() {
    for stream in [false, true] {
        let (replies, ledger) = exercise("output-only", stream, 3).await;
        let partial = [100, 1, 17, 12, 8, 4];
        assert_eq!(replies, [ZERO, partial, [73, 42, 16, 11, 0, 0]]);
        assert_eq!(ledger, [ZERO, partial, [73, 42, 16, 11, 11, 0]]);
    }
}

#[tokio::test]
async fn classifying_earlier_writes_does_not_add_a_breakdown_to_the_next_turn() {
    for stream in [false, true] {
        let (replies, ledger) = exercise("classify", stream, 3).await;
        assert_eq!(
            replies,
            [ZERO, [100, 20, 17, 12, 0, 0], [73, 23, 16, 11, 0, 0]]
        );
        assert_eq!(
            ledger,
            [ZERO, [100, 20, 17, 12, 12, 0], [73, 23, 16, 11, 11, 0]]
        );
    }
}
