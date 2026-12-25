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
