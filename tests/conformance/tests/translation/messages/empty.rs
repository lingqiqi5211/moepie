//! A counted empty end_turn after a tool result ends the loop normally.
use super::*;

const ERROR: &str = "an empty reply (the model answered nothing; try again)";

fn messages(case: &str, whole: bool) -> String {
    let mut start = json!({"id":"msg_1","type":"message","role":"assistant","content":[]});
    let reason = match case {
        "limit" => "max_tokens",
        "safety" => "refusal",
        _ => "end_turn",
    };
    if case != "missing" {
        start["usage"] = json!({"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0});
        let field = match case {
            "input" | "counted thinking" => Some("input_tokens"),
            "hit" => Some("cache_read_input_tokens"),
            "write" => Some("cache_creation_input_tokens"),
            "output" => Some("output_tokens"),
            _ => None,
        };
        if let Some(f) = field {
            start["usage"][f] = 11.into();
        }
    }
    let thought = json!({"type":"thinking","thinking":"checking","signature":"sig"});
    if whole {
        if case.ends_with("thinking") {
            start["content"] = json!([thought]);
        }
        start["stop_reason"] = reason.into();
        return start.to_string();
    }
    let mut s = format!(
        "data: {}\n\n",
        json!({"type":"message_start","message":start})
    );
    if case.ends_with("thinking") {
        s += &format!(
            "data: {}\n\n",
            json!({"type":"content_block_start","index":0,"content_block":thought})
        );
        s += "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n";
    }
    s + &format!(
        "data: {}\n\n{STOP}",
        json!({"type":"message_delta","delta":{"stop_reason":reason}})
    )
}

fn responses(case: &str, whole: bool) -> String {
    let mut v = json!({"status":"completed","output":[]});
    if case.ends_with("thinking") {
        v["output"] = json!([{"type":"reasoning","id":"rs_1","summary":[{"text":"checking","type":"summary_text"}]}]);
    }
    if case != "missing" {
        v["usage"] = json!({"input_tokens":if matches!(case,"input"|"counted thinking"){11}else{0},"output_tokens":0});
    }
    if matches!(case, "limit" | "safety") {
        v["status"] = "incomplete".into();
        v["incomplete_details"] =
            json!({"reason":if case=="safety"{"content_filter"}else{"max_output_tokens"}});
    }
    if whole {
        return v.to_string();
    }
    let kind = format!("response.{}", v["status"].as_str().unwrap());
    format!("data: {}\n\n", json!({"type":kind,"response":v}))
}

struct ExpectedReply {
    stream: bool,
    fail: bool,
}

fn check(s: &str, code: u16, path: &str, expected: ExpectedReply) {
    let ExpectedReply { stream, fail } = expected;
    assert_eq!(code, if fail && !stream { 502 } else { 200 }, "{s}");
    assert_eq!(s.contains(ERROR), fail, "{s}");
    if stream {
        let (error, end) = match path {
            MSG => ("event: error", "event: message_stop"),
            CHAT => ("\"error\":{", "[DONE]"),
            _ => ("event: response.failed", "event: response.completed"),
        };
        assert_eq!(s.contains(error), fail, "{s}");
        assert_eq!(
            s.contains(end) || s.contains("event: response.incomplete"),
            !fail,
            "{s}"
        );
        assert!(!data(s).is_empty());
    } else {
        let v: Value = serde_json::from_str(s).unwrap();
        assert_eq!(v["error"].is_object(), fail, "{s}");
    }
}

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for (model, path) in [
        ("msg/m", MSG),
        ("msg/m", CHAT),
        ("msg/m", RESPONSES),
        ("rs/m", MSG),
        ("rs/m", CHAT),
    ] {
        for case in [
            "input",
            "zero",
            "missing",
            "thinking",
            "counted thinking",
            "limit",
            "safety",
            "hit",
            "write",
            "output",
        ] {
            if model == "rs/m" && matches!(case, "hit" | "write" | "output") {
                continue;
            }
            for streaming in [true, false] {
                let native = path == MSG && model == "msg/m";
                let fail = !native && matches!(case, "zero" | "missing" | "thinking");
                for whole in [false, true] {
                    if native && whole == streaming {
                        continue;
                    }
                    let s = if model == "msg/m" {
                        messages(case, whole)
                    } else {
                        responses(case, whole)
                    };
                    let expected = native.then(|| s.clone());
                    let request = body(path, model, streaming);
                    let (_, r) = up
                        .exchange(
                            g.post(path, &request.to_string()),
                            reply(200, if whole { JSON } else { SSE }, s),
                        )
                        .await;
                    let status = r.status().as_u16();
                    let answer = r.text().await.unwrap();
                    if let Some(raw) = expected {
                        assert_eq!(answer, raw, "{case}");
                    }
                    check(
                        &answer,
                        status,
                        path,
                        ExpectedReply {
                            stream: streaming,
                            fail,
                        },
                    );
                    if case == "input" {
                        assert!(answer.contains("11"), "{answer}");
                    }
                }
                cases.record(format!(
                    "empty {case} {path} via {model} stream={streaming}"
                ));
            }
        }
    }
}
