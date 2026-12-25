//! Nothing private may survive redaction, wherever the text is cut.
use super::*;

fn said(text: &str) -> String {
    let body = serde_json::json!({"error":{"message":text}}).to_string();
    one(503, &body).message
}

#[test]
fn cut_inside_a_secret() {
    // The scan ends 5 bytes into each secret, and the long header before it
    // folds away, so the remains would otherwise reach the message.
    let limit = 32 * 1024;
    for secret in [
        "alice@example.com",
        "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY",
    ] {
        for lead in ["X-Dump: ", "https://example.invalid/?"] {
            for prefix in ["", "Service Unavailable: "] {
                let pad = limit - prefix.len() - lead.len() - 1 - 5;
                let text = format!("{lead}{}\n{secret} was refused", "a".repeat(pad));
                let (json, plain) = (said(&text), one(503, &text).message);
                for message in [&json, &plain] {
                    assert!(!message.contains(&secret[..3]), "{lead}{secret}: {message}");
                }
                let aligned = if prefix.is_empty() { json } else { plain };
                assert_eq!(aligned, format!("{prefix}[redacted]"));
            }
        }
    }
    // The same for text packed without a space, and for a page of markup.
    let packed = format!(
        r#"{{"a":"https://e.invalid?{}","b":"alice@example.com"}}"#,
        "a".repeat(limit - 57)
    );
    assert!(!one(503, &packed).message.contains("ali"));
    let page = format!(
        "<p>Down now</p><!--{}-->alice@example.com</p>",
        "a".repeat(limit - 28)
    );
    let message = one(503, &page).message;
    assert!(
        message.contains("Down") && !message.contains("ali"),
        "{message}"
    );
    // Other scripts have no private words to lose.
    let long = "题".repeat(20_000);
    assert_eq!(said(&long), format!("{}…", "题".repeat(300)));
}

#[test]
fn refusal_note_cut_inside_a_secret() {
    let explanation = format!("{} alice@example.com", "a ".repeat(97).trim_end());
    let body = serde_json::json!({"content":[],"stop_reason":"refusal","stop_details":{"explanation":explanation}});
    let message = one(200, &body.to_string()).message;
    assert!(
        message.contains("[redac…") && !message.contains("ali"),
        "{message}"
    );
    for spaces in [0, 30] {
        let padding = " ".repeat(spaces);
        let text = format!(
            "X-Dump: {}\nalice@example.com",
            "a".repeat(32 * 1024 - 14 - spaces)
        );
        let body =
            serde_json::json!({"error":{"code":"refusal","message":format!("{padding}{text}")}});
        let message = one(403, &body.to_string()).message;
        assert!(!message.contains("ali"), "{message}");
    }
}

#[test]
fn unusual_credentials() {
    for (text, shown) in [
        (
            "your token is AbCdEfGhIjKlMnOpQrS",
            "your token is [redacted]",
        ),
        ("password is my$ecret!Pass", "password is [redacted]"),
        ("password is my$ecret!pass", "password is [redacted]"),
        (
            "password is Pa(ss)word,x1 now",
            "password is [redacted] now",
        ),
        (
            "auth failed: Basic dXNlcjpwYXNz",
            "auth failed: Basic [redacted]",
        ),
        (
            "auth failed: basic dGVzdDp0ZXN0==",
            "auth failed: basic [redacted]",
        ),
        (
            "bad secret YWJjZGVmZ2hpamtsbW5vcHFyc3R1/dnd4eXoxMjM0NTY=",
            "bad secret [redacted]",
        ),
        (
            "bad id YWJjZGVmZ2hpamtsbW5vcHFyc3R1/dnd4eXoxMjM0NTY= here",
            "bad id [redacted] here",
        ),
        (
            "bad id YWJjZGVmZ2hpamtsbW5vcHFyc3R1/dnd4eXoxMjM0NTY.tail@example.invalid",
            "bad id [redacted]",
        ),
        (
            "at https://u:p@example.com/YWJjZGVmZ2hpamtsbW5vcHFyc3R1/dnd4eXoxMjM0NTY?x=1",
            "at [redacted]",
        ),
    ] {
        assert_eq!(said(text), shown);
    }
}

#[test]
fn quoted_and_symbol_credentials() {
    let cases = [
        (
            "password is \"My$ecret!Pass\"",
            "password is \"[redacted]\"",
        ),
        (
            "invalid token 'AbCdEfGhIjKlMnOpQrS'",
            "invalid token '[redacted]'",
        ),
        (
            "auth failed: Basic \"dXNlcjpwYXNz\"",
            "auth failed: Basic \"[redacted]\"",
        ),
        (
            "bad id Abcdefgh12/Abcdefgh34/Abcdefgh56/Abcdefgh78=",
            "bad id [redacted]",
        ),
        (
            "bad id ZxYwVuTsRqPoN/gHijklmnopqrstuvwxyzabcdefg1234567890@example.invalid",
            "bad id [redacted]",
        ),
        ("password is Pa(ss)word", "password is [redacted]"),
        ("password is my:Pass", "password is [redacted]"),
        ("password is My[Secret]Pass", "password is [redacted]"),
        (
            "bad secret AbCdEfGh12/IjKlMnOp34/QrStUvWx56/YzAbCdEf78=",
            "bad secret [redacted]",
        ),
        (
            "bad secret YWJjZGVmZ2hpamtsbW5vcHFyc3R1/dnd4eXphYmNkZWZnaGlq=",
            "bad secret [redacted]",
        ),
        (
            "bad id AbCdEfGhIj/KlMnOpQrSt/UvWxYzAbCd/EfGhIjKlMn=",
            "bad id [redacted]",
        ),
        (
            "bad id AbCdEfGh12/IjKlMnOp34/QrStUvWx56/YzAbCdEf78=",
            "bad id [redacted]",
        ),
        (
            "bad id YWJjZGVmZ2hpamtsbW5vcHFyc3R1/dnd4eXphYmNkZWZnaGlq=",
            "bad id [redacted]",
        ),
    ];
    assert_eq!(
        cases.map(|(text, _)| said(text)),
        cases.map(|(_, shown)| shown)
    );
}

#[test]
fn refusal_fields_are_safe_before_classification() {
    let messages = [
        (
            serde_json::json!({"content":[],"stop_reason":"refusal","stop_details":{"category":"u@example.invalid","explanation":"ok"}}),
            "safety filter: refusal (category [redacted]: ok)",
        ),
        (
            serde_json::json!({"error":{"code":"sk-abcdef123456SensitiveContentDetected"}}),
            "safety filter: [redacted]",
        ),
        (
            serde_json::json!({"error":{"code":"OutputImageSensitiveContentDetected"}}),
            "safety filter: OutputImageSensitiveContentDetected",
        ),
    ];
    let h = HeaderMap::new();
    let actual = messages.each_ref().map(|(v, _)| {
        let data = v.to_string();
        let raw = data.as_bytes();
        let status = if v["stop_reason"] == "refusal" {
            200
        } else {
            403
        };
        [
            fault(Vendor::Other, status, &h, raw),
            Fault::whole(Vendor::Other, status, &h, raw, v),
            Fault::event(Vendor::Other, None, raw, v, false),
        ]
        .map(|f| f.and_then(|f| f.refusal))
    });
    assert_eq!(
        actual,
        messages.map(|(_, s)| [
            Some(s.to_string()),
            Some(s.to_string()),
            Some(s.to_string())
        ])
    );
}

#[test]
fn readable_paths_and_mask_boundaries() {
    for text in [
        "404 Not Found: /v1beta/models/gemini-flash/generateContent",
        "upstream /v1/providers/OpenRouter/models/claude-sonnet-4 failed",
        "upstream /api/providers/OpenRouter/models/claude-sonnet-4 failed",
        "see https://docs.claude.com/en/api/RateLimits/tier-configuration",
        "see https://docs.example.org/guide/RateLimits/account-configuration",
        "OpenAI/[redacted]/RateLimits failed",
    ] {
        assert_eq!(said(text), text);
    }
    assert_eq!(
        said("OpenAI/key=mysecret failed"),
        "OpenAI/key=[redacted] failed"
    );
    assert_eq!(
        said("OpenAI/key=mysecret,RateLimits"),
        "OpenAI/key=[redacted],RateLimits"
    );
    assert_eq!(
        said("OpenAI/key=AbCdEfGh12/IjKlMnOp34/QrStUvWx56/YzAbCdEf78= failed"),
        "OpenAI/key=[redacted] failed"
    );
}

#[test]
fn escaped_credentials_in_unknown_fields() {
    for (text, secret) in [
        (r#"password is "My$ecret!Pass""#, "My$ecret!Pass"),
        (r#"{"api_key":"MyPass123"}"#, "MyPass123"),
        (r#"{"password":"onlylower"}"#, "onlylower"),
        (r#"{"api_key":"left\\right"}"#, r"left\\\\right"),
        (r#"Basic "QUJDREVG==""#, "QUJDREVG=="),
    ] {
        let body = serde_json::json!({"err":text}).to_string();
        let d = one(500, &body);
        assert!(
            d.message.ends_with(&body.replace(secret, "[redacted]")),
            "{}",
            d.message
        );
        assert_eq!(d.rest.unwrap().message, d.message);
    }
}

#[test]
fn basic_and_labelled_passwords() {
    for value in [
        "QUJDREVG==",
        "QUJDREVGR0hJ",
        "QUJDREVG",
        "YTo=",
        "ab/cdefg",
        "ajow",
    ] {
        assert_eq!(
            said(&format!("auth failed: Basic {value}")),
            "auth failed: Basic [redacted]"
        );
    }
    for value in [
        "my:secret:pass",
        "foo+bar=baz",
        "foo+bar",
        "foo=bar",
        "foo:bar",
        "foo=",
        "foo+",
        "a+b",
        "a:b",
        "a=b",
        "abc+de==",
    ] {
        assert_eq!(
            said(&format!("password is {value} now")),
            "password is [redacted] now"
        );
    }
}

#[test]
fn ordinary_words_stay() {
    for text in [
        "password is 'expired' now",
        "token is INVALID here",
        "token is \"Invalid\" here",
        "Basic authentication (required)",
        "Basic Authentication required",
        "Basic plan required",
        "Basic plan is invalid",
        "basic help is available",
        "password is missing: please sign in",
        "Models/organizations/settings/billing/overview/latest is gone",
        "invalid API key provided",
        "the token expired!",
        "API key 已经过期，请重新登录",
        "Basic authentication required",
        "Basic access is not enough",
        "get a key https://example.com/account/keys",
        "no route for https://example.com/v1beta/models/alpha-beta-gamma/versions/latest/generate",
        "models/organizations/settings/billing/overview/2026 is gone",
        "invalid access token or token expired",
    ] {
        assert_eq!(said(text), text);
    }
}

#[test]
fn unnamed_status() {
    let page = "<!DOCTYPE html><title>Proxy</title>";
    for status in [0, 529] {
        assert_eq!(one(status, "overloaded").message, "overloaded");
        assert_eq!(
            one(status, page).message,
            "a web page, not an API reply: “Proxy”"
        );
    }
    assert_eq!(one(503, "down").message, "Service Unavailable: down");
}

#[test]
fn verification_link_choice() {
    let refusal = |url: &str| {
        serde_json::json!({"error":{"message":"verify your account","details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":url}}]}}).to_string()
    };
    for c in ['\u{1b}', '\u{7f}', '\u{1}', '\u{85}'] {
        let d = one(
            403,
            &refusal(&format!("https://accounts.google.com/v?a={c}[31m")),
        );
        assert_eq!(d.reason, Reason::Verify);
        assert!(!d.message.contains(c), "{:?}", d.message);
        assert_eq!(d.rest.unwrap().link, None);
    }
    let advice =
        |url: &str| format!("this Google account needs to be verified: open {url} in a browser");
    let (bad, good) = (
        advice("https://example.invalid/a"),
        advice("https://accounts.google.com/v?a=1"),
    );
    for body in [
        serde_json::json!({"error":{"message":bad},"message":good}).to_string(),
        serde_json::json!({"error":{"message":format!("{bad}. {good}")}}).to_string(),
        serde_json::json!({"error":{"message":bad},"note":good}).to_string(),
        format!("{bad}\n{good}"),
    ] {
        let d = one(403, &body);
        assert_eq!(
            d.rest.unwrap().link.as_deref(),
            Some("https://accounts.google.com/v?a=1"),
            "{body}"
        );
        assert!(!d.message.contains("example.invalid"), "{}", d.message);
    }
}
