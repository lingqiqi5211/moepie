//! Errors carried by a reply that arrived with a success status or in escapes.
use super::*;

/// As Python's `json.dumps` writes it.
fn escape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\0'..='\x7f' => c.to_string(),
            _ => format!("\\u{:04x}", c as u32),
        })
        .collect()
}

#[test]
fn whole_reply_ended_by_error() {
    let read = |body: &str| {
        let h = HeaderMap::new();
        let reply = Reply {
            status: 200,
            body: body.as_bytes(),
            headers: &h,
            now: now(),
        };
        classify(target(), reply, &Options::default(), &RestTable::default())
    };
    for body in [
        r#"{"choices":[{"message":{"content":"partial answer"},"finish_reason":"error"}]}"#,
        r#"{"choices":[{"message":{"tool_calls":[{"id":"a"}]},"finish_reason":"error"}]}"#,
        r#"{"choices":[{"message":{"content":""},"finish_reason":"error"},{"message":{"content":"b"},"finish_reason":"stop"}]}"#,
    ] {
        assert!(read(body).is_none(), "{body}");
    }
    let d = read(r#"{"choices":[{"message":{"content":""},"finish_reason":"error"}]}"#).unwrap();
    assert_eq!((d.status, d.class), (502, FailureClass::Transient));
    assert!(d.rest.is_none());
}

fn verdict(body: &str, h: &HeaderMap) -> Option<u16> {
    let raw = body.as_bytes();
    let status = fault(Vendor::Other, 200, h, raw).map(|f| f.status);
    let d = classify(
        target(),
        Reply {
            status: 200,
            body: raw,
            headers: h,
            now: now(),
        },
        &Options::default(),
        &RestTable::default(),
    );
    assert_eq!(d.as_ref().map(|d| d.status), status);
    if status == Some(400) {
        let d = d.unwrap();
        assert_eq!(
            (d.reason, d.class),
            (Reason::Refused, FailureClass::Request)
        );
        assert!(d.rest.is_none());
    }
    if body.starts_with('{') {
        let v = serde_json::from_str(body).unwrap();
        assert_eq!(
            Fault::whole(Vendor::Other, 200, h, raw, &v).map(|f| f.status),
            status
        );
    }
    status
}

#[test]
fn same_chat_as_a_whole_and_as_events() {
    use serde_json::json;
    let h = HeaderMap::new();
    let last = json!({"choices":[{"delta":{},"finish_reason":"error"}]});
    for (message, expected) in [
        (json!({"content":"partial answer"}), None),
        (json!({"content":false}), None),
        (json!({"tool_calls":[{"id":"a"}]}), None),
        (json!({"role":"assistant"}), Some(502)),
        (json!({"reasoning_content":"let me think"}), Some(502)),
        (json!({"reasoning":"thinking"}), Some(502)),
        (json!({"content":""}), Some(502)),
    ] {
        let whole = json!({"choices":[{"message":message,"finish_reason":"error"}]});
        let first = json!({"choices":[{"delta":message}]});
        let stream = format!("data: {first}\n\ndata: {{}}\n\ndata: {last}\n\n");
        assert_eq!(verdict(&format!("data: {first}\n\n"), &h), None);
        let prior = Fault::chat_output(&first["choices"][0]);
        let single = Fault::event(
            Vendor::Other,
            None,
            last.to_string().as_bytes(),
            &last,
            prior,
        );
        let full = verdict(&whole.to_string(), &h);
        assert_eq!(full, expected);
        assert_eq!(
            [verdict(&stream, &h), single.map(|f| f.status)],
            [full; 2],
            "{stream}"
        );
    }
    assert_eq!(
        verdict(
            r#"data: {"choices":[{"finish_reason":"error"},{"delta":{"content":"ok"}}]}"#,
            &h
        ),
        None
    );
    let explicit = json!({"error":{"status":503}});
    assert_eq!(
        Fault::event(Vendor::Other, None, b"", &explicit, true)
            .unwrap()
            .status,
        503
    );
}

#[test]
fn output_precedes_empty_summary() {
    let end = r#"data: {"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":0,"output_tokens":0}}}"#;
    let h = HeaderMap::new();
    for (first, expected) in [
        (
            r#"data: {"type":"response.output_text.delta","delta":"hello"}"#,
            None,
        ),
        (
            "event: response.output_text.delta\ndata: {\"delta\":\"hello\"}",
            None,
        ),
        (
            r#"data: {"type":"response.output_item.added","item":{"type":"function_call"}}"#,
            None,
        ),
        (
            r#"data: {"type":"response.output_text.delta","delta":""}"#,
            Some(502),
        ),
        (
            r#"data: {"type":"response.output_text.done","text":"ok"}"#,
            None,
        ),
        (
            r#"data: {"type":"response.content_part.done","part":{"type":"output_text","text":"ok"}}"#,
            None,
        ),
        (
            r#"data: {"type":"response.output_item.added","item":{"type":"message","content":[]}}"#,
            Some(502),
        ),
        (
            r#"data: {"type":"response.refusal.delta","delta":"no"}"#,
            None,
        ),
        (
            r#"data: {"type":"response.function_call_arguments.delta","delta":"{}"}"#,
            None,
        ),
        (
            r#"data: {"type":"response.custom_tool_call_input.delta","delta":"x"}"#,
            None,
        ),
        (
            r#"data: {"type":"response.output_item.done","item":{"type":"function_call"}}"#,
            None,
        ),
        (
            r#"data: {"type":"response.content_part.added","part":{"type":"output_text","text":"ok"}}"#,
            None,
        ),
        (r#"data: {"type":"response.created"}"#, Some(502)),
    ] {
        assert_eq!(
            verdict(&format!("{first}\n\ndata: {{}}\n\n{end}\n\n"), &h),
            expected,
            "{first}"
        );
    }
}

#[test]
fn thinking_before_an_empty_completion() {
    let end = r#"{"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":0,"output_tokens":0}}}"#;
    let h = HeaderMap::new();
    let frame = |s: &str| {
        let v = serde_json::from_str(s).unwrap();
        Fault::event(Vendor::Other, None, s.as_bytes(), &v, false).map(|f| f.status)
    };
    let whole = verdict(end, &h);
    for item in [
        r#"{"type":"reasoning","summary":[{"type":"summary_text","text":"thinking"}]}"#,
        r#"{"type":"message","content":[{"type":"output_text","text":"hello"}]}"#,
        r#"{"type":"message","content":[{"type":"refusal","refusal":"no"}]}"#,
        r#"{"type":"function_call"}"#,
    ] {
        let turn = format!(r#"{{"status":"completed","output":[{item}]}}"#);
        assert!(!empty_reply(turn.as_bytes()), "{turn}");
    }
    assert_eq!(whole, Some(502));
    assert_eq!(frame(end), whole);
    for first in [
        r#"{"type":"response.reasoning_text.delta","delta":"thinking"}"#,
        r#"{"type":"response.output_item.added","item":{"type":"reasoning","summary":[{"type":"summary_text","text":"thinking"}]}}"#,
        r#"{"type":"response.output_item.done","item":{"type":"reasoning","content":[{"type":"reasoning_text","text":"thinking"}]}}"#,
        r#"{"type":"response.content_part.added","part":{"type":"reasoning_text","text":"thinking"}}"#,
        r#"{"type":"response.content_part.done","part":{"type":"summary_text","text":"thinking"}}"#,
        r#"{"type":"response.content_part.done","part":{"type":"thinking","thinking":"thinking"}}"#,
    ] {
        assert_eq!(frame(first), None);
        assert_eq!(verdict(first, &h), None);
        let stream = format!("data: {first}\n\ndata: {end}\n\n");
        assert_eq!(verdict(&stream, &h), whole, "{first}");
    }
}

#[test]
fn nim_string_error_uses_the_envelope() {
    let nim = Target {
        vendor: Vendor::Nim,
        ..target()
    };
    let screened = "input rejected by content safety screening";
    let bare = serde_json::json!({"error":screened}).to_string();
    let object = serde_json::json!({"error":{"message":screened}}).to_string();
    let note = format!("safety filter: content_safety — {screened}");
    for body in [&object, &bare] {
        let nested = format!(r#"{{"type":"response.failed","response":{body}}}"#);
        let failed = event_fault(Vendor::Nim, None, nested.as_bytes()).unwrap();
        assert_eq!((failed.status, failed.refusal.as_ref()), (400, Some(&note)));
        let direct = body.replacen('{', r#"{"type":"response.failed","response":{},"#, 1);
        let event = event_fault(Vendor::Nim, None, direct.as_bytes()).unwrap();
        assert_eq!((event.status, event.refusal.as_ref()), (400, Some(&note)));
        let event = event_fault(Vendor::Nim, None, body.as_bytes()).unwrap();
        assert_eq!((event.status, event.refusal.as_ref()), (400, Some(&note)));
        for (status, wire) in [
            (422, body.clone()),
            (200, body.clone()),
            (200, format!("data: {body}\n\n")),
        ] {
            let d = decide(nim, status, &wire, now(), &RestTable::default());
            assert_eq!(d.status, if status == 422 { 422 } else { 400 });
            assert_eq!(
                (d.reason, d.class),
                (Reason::Refused, FailureClass::Request)
            );
            assert_eq!(d.message, note);
            assert!(d.rest.is_none());
        }
    }
    for (t, body) in [
        (target(), bare.as_str()),
        (nim, r#"{"error":"content safety screening unavailable"}"#),
        (
            nim,
            r#"{"error":{"message":"down"},"message":"input rejected by content safety screening"}"#,
        ),
    ] {
        let d = decide(t, 200, body, now(), &RestTable::default());
        assert_eq!(
            (d.status, d.reason, d.class),
            (502, Reason::Other, FailureClass::Account)
        );
        assert_eq!(d.rest.unwrap().until, now() + secs(60));
    }
}

#[test]
fn policy_errors_agree_without_a_named_status() {
    let h = HeaderMap::new();
    for body in [
        r#"{"error":{"code":"content_filter","message":"blocked"}}"#,
        r#"{"error":{"code":"OutputImageSensitiveContentDetected"}}"#,
        r#"{"error":{"code":"cyber_policy","message":"x"}}"#,
    ] {
        let event = event_fault(Vendor::Other, None, body.as_bytes()).unwrap();
        assert_eq!(event.status, 400);
        assert_eq!(verdict(&format!("data: {body}"), &h), Some(400));
        assert_eq!(verdict(body, &h), Some(400));
        assert_eq!(
            fault(Vendor::Other, 200, &h, body.as_bytes())
                .unwrap()
                .refusal,
            event.refusal
        );
    }
    assert_eq!(
        verdict(
            r#"{"choices":[{"message":{"content":"ok"}}],"error":{"code":"content_filter"}}"#,
            &h
        ),
        None
    );
    assert_eq!(
        verdict(r#"{"code":"content_filter","message":"quoted"}"#, &h),
        None
    );
}

#[test]
fn named_refusals_agree() {
    let mut h = HeaderMap::new();
    h.insert("x-magpie-named-status", 403.into());
    let cases = [
        r#"{"error":{"code":"content_filter","message":"blocked"}}"#,
        r#"{"choices":[{"finish_reason":"content_filter"}]}"#,
        r#"{"stop_reason":"refusal","content":[]}"#,
        r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#,
        r#"{"status":"incomplete","incomplete_details":{"reason":"content_filter"}}"#,
    ];
    let statuses = cases.map(|body| [verdict(body, &h), verdict(&format!("data: {body}"), &h)]);
    assert_eq!(statuses, [[Some(400); 2]; 5]);
    assert_eq!(
        verdict(r#"{"error":{"message":"too many requests"}}"#, &h),
        Some(403)
    );
    assert_eq!(verdict("{}", &h), Some(403));
    assert_eq!(
        fault(Vendor::Other, 403, &HeaderMap::new(), cases[0].as_bytes())
            .unwrap()
            .status,
        403
    );
}

#[test]
fn escaped_stream_errors() {
    for (message, status, reason, until) in [
        ("余额不足", 402, Reason::Credit, 1800),
        ("服务器繁忙", 529, Reason::Overloaded, 30),
    ] {
        let escaped = escape(message);
        for said in [message, &escaped] {
            for body in [
                format!(r#"data: {{"error":{{"message":"{said}"}}}}"#),
                format!(r#"data: {{"error":"{said}"}}"#),
                format!(
                    "event: response.failed\ndata: {{\"response\":{{\"error\":{{\"message\":\"{said}\"}}}}}}\n\n"
                ),
                format!(r#"{{"error":{{"message":"{said}"}}}}"#),
            ] {
                let d = one(200, &body);
                assert_eq!((d.status, d.reason), (status, reason), "{body}");
                assert_eq!(d.rest.unwrap().until, now() + secs(until), "{body}");
            }
        }
    }
}

#[test]
fn malformed_stream_errors() {
    for (body, status) in [
        (r#"data: {"error":"the upstream is overloaded"}"#, 529),
        (r#"data: {"error":"too many requests"}"#, 429),
        (r#"data: {"type":"error","message":"rate limit"}"#, 429),
        (r#"data: {"error":{"message":7,"code":503}}"#, 503),
    ] {
        assert_eq!(one(200, body).status, status, "{body}");
    }
}

#[test]
fn counted_empty_replies() {
    let read = |usage: &str, output: &str| {
        let body = format!(
            r#"data: {{"type":"response.completed","response":{{"status":"completed","output":{output},"usage":{usage}}}}}"#
        );
        let h = HeaderMap::new();
        let reply = Reply {
            status: 200,
            body: body.as_bytes(),
            headers: &h,
            now: now(),
        };
        classify(target(), reply, &Options::default(), &RestTable::default()).map(|d| d.status)
    };
    let zero = r#"{"input_tokens":0,"output_tokens":0,"total_tokens":0}"#;
    for (usage, failed) in [
        (zero, true),
        ("{}", true),
        // The total and the reasoning share are not counts of their own.
        (
            r#"{"input_tokens":0,"output_tokens":0,"total_tokens":9}"#,
            true,
        ),
        (
            r#"{"input_tokens":0,"output_tokens":0,"output_tokens_details":{"reasoning_tokens":120}}"#,
            true,
        ),
        (
            r#"{"input_tokens":0,"output_tokens":0,"input_tokens_details":{"cached_tokens":5}}"#,
            false,
        ),
        (
            r#"{"input_tokens":0,"output_tokens":0,"input_tokens_details":{"cache_write_tokens":5}}"#,
            false,
        ),
        (r#"{"input_tokens":3,"output_tokens":0}"#, false),
        (r#"{"input_tokens":0,"output_tokens":3}"#, false),
        ("null", false),
    ] {
        assert_eq!(read(usage, "[]"), failed.then_some(502), "{usage}");
        assert_eq!(read(usage, "null"), failed.then_some(502), "{usage}");
        assert_eq!(read(usage, r#"[{"type":"message"}]"#), None);
    }
}

#[test]
fn long_escaped_bodies() {
    let body = |n: usize, said: &str| {
        format!(
            r#"{{"a":"{}","error":{{"message":"{said}"}}}}"#,
            "x".repeat(n)
        )
    };
    for n in [100, 25_000, 32_000, 40_000] {
        let d = one(429, &body(n, r"\u989d\u5ea6\u5df2\u7528\u5b8c"));
        assert_eq!(d.reason, Reason::Quota, "{n}");
        assert_eq!(d.rest.unwrap().until, now() + secs(900), "{n}");
        let d = one(400, &body(n, r"\u4f59\u989d\u4e0d\u8db3"));
        assert_eq!((d.reason, d.retryable), (Reason::Credit, true), "{n}");
        assert_eq!(d.rest.unwrap().until, now() + secs(1800), "{n}");
        let d = one(400, &body(n, r"\u4e0a\u4e0b\u6587\u8fc7\u957f"));
        assert_eq!(d.reason, Reason::Overflow, "{n}");
    }
}

#[test]
fn named_status_on_a_stream() {
    let mut h = HeaderMap::new();
    h.insert("x-magpie-named-status", 403.into());
    let read = |body: &str| {
        classify(
            target(),
            Reply {
                status: 200,
                body: body.as_bytes(),
                headers: &h,
                now: now(),
            },
            &Options::default(),
            &RestTable::default(),
        )
        .unwrap()
    };
    let d = read(r#"data: {"error":{"code":"content_filter","message":"blocked"}}"#);
    assert_eq!((d.status, d.reason), (400, Reason::Refused));
    assert_eq!(d.class, FailureClass::Request);
    assert!(d.rest.is_none());
    // The marked status still wins over the one the words suggest.
    let d = read(r#"data: {"error":{"message":"too many requests"}}"#);
    assert_eq!((d.status, d.message.as_str()), (403, "too many requests"));
    // A stream without an error event cannot hide the mark.
    assert_eq!(read("data: {\"type\":\"ping\"}\n\n").status, 403);
}

#[test]
fn stream_line_endings() {
    for end in ["\n", "\r\n", "\r"] {
        let body = format!(
            "data: {{\"ok\":1}}{end}{end}event: error{end}data: {{\"error\":{end}data: {{\"status\":429}}}}{end}{end}"
        );
        assert_eq!(one(200, &body).status, 429, "{end:?}");
        // The last record counts without its blank line.
        assert_eq!(one(200, body.trim_end()).status, 429, "{end:?}");
    }
}

#[test]
fn escaped_words_reach_every_rule() {
    let o = Options {
        context: 100,
        tokens: 1000,
        ..Default::default()
    };
    for (status, message, reason) in [
        (400, "上下文长度超过限制", Reason::Overflow),
        (
            410,
            "Model m1 has been deprecated, 额度已用完",
            Reason::Quota,
        ),
        (400, "Unknown parameter: 'x'. 额度已用完", Reason::Quota),
        (400, "该模型不支持当前令牌计划", Reason::Unserved),
        (403, "该模型不支持当前令牌计划", Reason::Unserved),
    ] {
        for said in [message.to_string(), escape(message)] {
            let d = classify(
                target(),
                Reply {
                    status,
                    body: format!(r#"{{"error":{{"message":"{said}"}}}}"#).as_bytes(),
                    headers: &HeaderMap::new(),
                    now: now(),
                },
                &o,
                &RestTable::default(),
            )
            .unwrap();
            assert_eq!(d.reason, reason, "{said}");
            assert_eq!(
                d.retryable,
                status != 410 && reason != Reason::Overflow,
                "{said}"
            );
            assert!(!d.retired, "{said}");
            assert_eq!(d.rest.is_some(), d.retryable, "{said}");
        }
    }
}
