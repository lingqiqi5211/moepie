use moepie_core::outage::{Fault, Vendor, event_fault, fault};
use reqwest::header::HeaderMap;

#[test]
fn multiline_event_preserves_raw_spans() {
    use moepie_protocol::sse::{self, Format};
    let raw = b": ok\r\nevent: error\r\ndata: {\"error\":\r\ndata:  {\"code\":429}}\r\n\r\n";
    let mut spans = Vec::new();
    let e = sse::mapped(raw, Format::Joined, |r, at| spans.push((r, at)));
    assert_eq!(e.name, Some("error"));
    assert_eq!(e.data.as_ref(), br#"{"error":{"code":429}}"#);
    assert_eq!(spans.len(), 2);
    for (range, start) in spans {
        assert_eq!(raw[start..start + range.len()], e.data[range]);
    }
    assert_eq!(
        fault(Vendor::Other, 200, &HeaderMap::new(), raw)
            .unwrap()
            .status,
        429
    );
    let e = sse::event(
        b"event: first\nevent: second\ndata: a\ndata:  b\n",
        Format::Lines,
    );
    assert_eq!(e.name, Some("first"));
    assert_eq!(e.data.as_ref(), b"a\n b");
}

#[test]
fn single_events_agree_with_received_prefixes() {
    let facts = |f: Fault| (f.status, f.refusal.is_some());
    for (name, data, expected) in [
        (
            None,
            r#"{"error":{"code":429,"message":"busy"}}"#,
            Some((429, false)),
        ),
        (
            None,
            r#"{"choices":[{"finish_reason":"content_filter"}]}"#,
            Some((400, true)),
        ),
        (
            Some("error"),
            r#"{"error":{"type":"api_error","status":503}}"#,
            Some((503, false)),
        ),
        (
            Some("message_delta"),
            r#"{"delta":{"stop_reason":"refusal"}}"#,
            Some((400, true)),
        ),
        (
            Some("response.failed"),
            r#"{"response":{"error":{"status":504}}}"#,
            Some((504, false)),
        ),
        (
            Some("response.incomplete"),
            r#"{"response":{"incomplete_details":{"reason":"content_filter"}}}"#,
            Some((400, true)),
        ),
        (
            None,
            r#"{"error":{"code":403,"status":"PERMISSION_DENIED"}}"#,
            Some((403, false)),
        ),
        (
            None,
            r#"{"candidates":[{"finishReason":"SAFETY"}]}"#,
            Some((400, true)),
        ),
        (
            None,
            r#"{"choices":[{"delta":{"tool_calls":[]},"finish_reason":"content_filter"}]}"#,
            Some((400, true)),
        ),
        (None, r#"{"choices":[{"delta":{"content":"ok"}}]}"#, None),
        (Some("message_start"), r#"{"type":"message_start"}"#, None),
        (Some("response.created"), r#"{"response":{"id":"r"}}"#, None),
        (
            None,
            r#"{"candidates":[{"content":{"parts":[{"text":"ok"}]}}]}"#,
            None,
        ),
    ] {
        let prefix = name.map(|n| format!("event: {n}\n")).unwrap_or_default();
        let sse = format!(": hello\n\n{prefix}data: {data}\n\n");
        assert_eq!(
            event_fault(Vendor::Other, name, data.as_bytes()).map(facts),
            expected,
            "{sse}"
        );
        assert_eq!(
            fault(Vendor::Other, 200, &HeaderMap::new(), sse.as_bytes()).map(facts),
            expected,
            "{sse}"
        );
    }
}
