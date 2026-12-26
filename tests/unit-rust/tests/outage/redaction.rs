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

// All review examples share an exact-output oracle, including the text on
// both sides of a mask. Unknown JSON fields go through the raw-body fallback.
const fn keep(text: &str) -> (&str, &str) {
    (text, text)
}

#[path = "redaction/boundaries.rs"]
mod boundaries;

const REVIEW: &[(&str, &str)] = &[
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
    keep("404 Not Found: /v1beta/models/gemini-flash/generateContent"),
    keep("upstream /v1/providers/OpenRouter/models/claude-sonnet-4 failed"),
    keep("upstream /api/providers/OpenRouter/models/claude-sonnet-4 failed"),
    keep("see https://docs.claude.com/en/api/RateLimits/tier-configuration"),
    keep("see https://docs.example.org/guide/RateLimits/account-configuration"),
    keep("OpenAI/[redacted]/RateLimits failed"),
    ("OpenAI/key=mysecret failed", "OpenAI/key=[redacted] failed"),
    (
        "OpenAI/key=mysecret,RateLimits",
        "OpenAI/key=[redacted],RateLimits",
    ),
    (
        "OpenAI/key=AbCdEfGh12/IjKlMnOp34/QrStUvWx56/YzAbCdEf78= failed",
        "OpenAI/key=[redacted] failed",
    ),
    (
        r#"{"err":"password is \"My$ecret!Pass\""}"#,
        r#"Internal Server Error: {"err":"password is \"[redacted]\""}"#,
    ),
    (
        r#"{"err":"{\"api_key\":\"MyPass123\"}"}"#,
        r#"Internal Server Error: {"err":"{\"api_key\":\"[redacted]\"}"}"#,
    ),
    (
        "auth failed: Basic QUJDREVG==",
        "auth failed: Basic [redacted]",
    ),
    (
        "auth failed: Basic QUJDREVGR0hJ",
        "auth failed: Basic [redacted]",
    ),
    ("password is my:secret:pass", "password is [redacted]"),
    ("password is foo+bar=baz", "password is [redacted]"),
    (
        "open C:/Users/AliceSmith/AppData/Roaming/moepie.prod/tokens/secret.json failed",
        "open [redacted] failed",
    ),
    (
        "read /Users/AliceSmith/Library/ApplicationSupport/.config/moepie/accounts.json failed",
        "read [redacted] failed",
    ),
    (
        "read /Users/AliceSmith/Library/ApplicationSupport/.ssh/id_rsa_prod failed",
        "read [redacted] failed",
    ),
    (
        "x-organization-CustomAuthHeaderForGateway: mysecret",
        "[redacted]",
    ),
    (
        "myOrganizationProductionGateway_password=correcthorse",
        "[redacted]",
    ),
    (
        "key is https://api.example.com/oauth?code=secret_oauth_code",
        "key is [redacted]",
    ),
    (
        "token is https://example.com/download?sig=abc123def456",
        "token is [redacted]",
    ),
    (
        "secret is https://my_secret_user:p$ss@example.com",
        "secret is [redacted]",
    ),
    keep("404 Not Found: /api/v1.0/providers/OpenRouter/models/claude-sonnet-4"),
    keep("404 Not Found: /v1beta/models/gemini-2.5-pro-experimental/methods/generateContent"),
    keep("route v1beta/models/gemini-flash/generateContent not found"),
    keep("API key 401: unauthorized"),
    keep("maximum output token 4096 exceeded"),
    keep("parse error at token 12: unexpected"),
    keep("Basic HTTP authentication required"),
    keep("Basic API access is disabled"),
    keep("Basic OAuth is not supported"),
    keep("Basic Options are invalid"),
    keep("Basic Overview unavailable"),
    keep("Basic Open access"),
    keep("Basic dGVzdA."),
    keep("Basic YToK"),
    keep("Basic Plan2024"),
    ("Basic YTo=.", "Basic [redacted]."),
    ("read /var/lib/app now", "read [redacted] now"),
    (
        "read /api/v1/abcdefghijklmnopqrstuvwxyzabcdefghijklmn now",
        "read [redacted] now",
    ),
    (
        "bad id abcdefghijklmnopqrstuvwxyzabcdefghijklm1",
        "bad id [redacted]",
    ),
    keep("bad id ABCDEFGHIJK/ABCDEFGHIJKLM/ABCDEFGHIJKLMNO"),
    keep("bad id abcdefghij1/abcdefghijklm/abcdefghijklmno"),
    ("password=expired", "password=[redacted]"),
    keep("password is missing: please sign in"),
    keep("this key is for another protocol"),
    ("key=for", "key=[redacted]"),
    ("token x1", "token [redacted]"),
    keep("token 12345"),
    keep("key 1"),
    keep("unexpected key: 'cache_control'"),
    keep("path /api/v1/chat/AlphaBeta/v1.0/longer/generateContent"),
    keep("bad id abcdefghijklmnopqrstuvwxyzabcdefghijklmn"),
    keep("bad id AbCdEfGh12/IjKlMnOp34/QrStUvWx56/YzAbCd"),
    (
        "bad id AbCdEfGh12/IjKlMnOp34/QrStUvWx56/YzAbCd=",
        "bad id [redacted]",
    ),
    (
        "bad id ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMN",
        "bad id [redacted]",
    ),
    (
        "bad id abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuv",
        "bad id [redacted]",
    ),
    ("invalid token AbCdEf", "invalid token [redacted]"),
    ("token abc123", "token [redacted]"),
    ("password my$pass", "password [redacted]"),
    ("password is a,b&c}d", "password is [redacted]"),
    ("password=a,b&c}d", "password=[redacted]"),
    ("password is a", "password is [redacted]"),
    ("password is a\\", "password is [redacted]"),
    ("token is Bearer fakeword", "token is [redacted]"),
    ("token=Bearer fakeword", "token=[redacted]"),
    ("a=1 sk-fake@example.invalid b=2", "a=1 [redacted] b=2"),
    (
        "at https://fixture:word@example.invalid/file now",
        "at [redacted] now",
    ),
    (
        "see https://example.invalid/a?sig=fiction now",
        "see [redacted] now",
    ),
    (
        "called /v1beta/models/demo?sig=fiction again",
        "called [redacted] again",
    ),
    ("bad /api/foo%20bar/route here", "bad [redacted] here"),
    ("read /home/example/.config/file now", "read [redacted] now"),
    (r"open \\server\share\file failed", "open [redacted] failed"),
    ("at ~/fake/file now", "at [redacted] now"),
    ("before X-Test: value\nafter", "before [redacted] after"),
    ("auth failed: Basic ajow.", "auth failed: Basic [redacted]."),
    ("auth failed (Basic ajow)", "auth failed (Basic [redacted])"),
    (
        r#"{"err":"password is \"left\\\\right\""}"#,
        r#"Internal Server Error: {"err":"password is \"[redacted]\""}"#,
    ),
    (r#"password is "left\right""#, r#"password is "[redacted]""#),
    ("password is my::secret", "password is [redacted]"),
    ("password is abc:/def", "password is [redacted]"),
    ("token is 4096", "token is [redacted]"),
    ("key=401", "key=[redacted]"),
    ("key: 401", "key: [redacted]"),
    ("key=one,two", "key=[redacted]"),
    ("key is 1", "key is [redacted]"),
    ("token 123456", "token [redacted]"),
    ("token abcdefghijklmnopqrst", "token [redacted]"),
    ("key 401 is invalid", "key 401 is invalid"),
    ("token ABC", "token ABC"),
    keep("token Expired"),
    keep("token 文本过长需要重新登录请检查"),
    keep("key https://example.invalid/v1/api"),
    keep("bad /api/v2/abcdefghijklmnopqrst"),
    ("token abcDEF", "token [redacted]"),
    ("key=foo=123 tail", "key=[redacted] tail"),
    ("token=abc_password=def now", "token=[redacted] now"),
    ("key=\"\" now", "key=\"\" now"),
    ("key=one\u{2003}now", "key=[redacted]\u{2003}now"),
    (
        "key is one)(password is \"morewords\"",
        "key is [redacted] is \"[redacted]\"",
    ),
    (
        "read /api/v1/01234567890123456789 now",
        "read [redacted] now",
    ),
    ("Basic abcd+efg", "Basic [redacted]"),
    ("Basic abcdefg=", "Basic [redacted]"),
    ("Basic QUJDREVG", "Basic [redacted]"),
    ("password is correcthorse", "password is [redacted]"),
    (
        "unknown key: \"ghp_fakevalue\"",
        "unknown key: \"[redacted]\"",
    ),
    keep("unknown key: \"x\""),
    (
        "read /api/v1/ghp_fakevalue now",
        "read /api/v1/[redacted] now",
    ),
    (
        "before (C:/private/file) after",
        "before ([redacted]) after",
    ),
    (
        "before (a@example.invalid) after",
        "before ([redacted]) after",
    ),
    ("before Bearer fakepass after", "before [redacted] after"),
    (
        "before sk-fakevalue[redacted] after",
        "before [redacted][redacted] after",
    ),
];

#[test]
fn review_examples() {
    let mut failures = Vec::new();
    for &(text, expected) in REVIEW.iter().chain(boundaries::CASES) {
        let actual = if text.starts_with('{') {
            one(500, text).message
        } else {
            said(text)
        };
        if actual != expected {
            failures.push((text, expected, actual));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn dense_assignments_keep_the_next_field() {
    let input = format!("org{}", "/key=a,".repeat(1_024));
    let expected = format!("org{}", "/key=[redacted],".repeat(1_024));
    assert_eq!(said(&input), format!("{}…", &expected[..300]));
}

#[test]
fn generated_secrets_and_prose() {
    let mut seed = 0x5c04_2026_u32;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let words = [
        "Basic Options",
        "Basic HTTP error",
        "Basic OAuth failed",
        "key 401:",
        "token 4096 exceeded",
        "password is missing",
        "token expired!",
        "Basic Open",
        "see https://docs.example.org/guide/RateLimits/account-configuration",
        "route v1beta/models/gemini-2.5-pro-experimental/methods/generateContent",
        "no route for /api/v1.0/providers/OpenRouter/models/claude-sonnet-4",
        "unknown key: \"store\"",
        "API key 已经过期",
        "invalid access token or token expired",
    ];
    let alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    for i in 0..128 {
        let secrets: [String; 4] = std::array::from_fn(|_| {
            (0..16 + pick(10))
                .map(|_| char::from(alphabet[pick(alphabet.len())]))
                .collect()
        });
        let [key, password, path, user] = &secrets;
        let mut items = [
            format!("sk-{key}"),
            format!(
                "password is \"{password}{}{password}\"",
                ["::", ":/", "\\", "+"][pick(4)]
            ),
            format!(
                "{}{path}/.config/{path}.json",
                ["/Users/", "C:/Users/", "~/"][pick(3)]
            ),
            format!("https://{user}:p$ss@example.invalid/oauth?code={user}"),
        ];
        items.rotate_left(pick(4));
        let pair = items.join([" ", ",", "; ", "\"\"", " | ", ")("][pick(6)]);
        let input = format!(
            "{} ({pair}) failed",
            ["open", "key is", "secret is", "invalid token"][pick(4)]
        );
        let body = serde_json::json!({"err":input}).to_string();
        for output in [said(&input), one(500, &body).message] {
            assert!(
                output.contains("[redacted]") && output.contains("failed"),
                "{i}: {output}"
            );
            for secret in &secrets {
                for start in 0..=secret.len() - 6 {
                    assert!(
                        !output.contains(&secret[start..start + 6]),
                        "{i}: {input} -> {output}"
                    );
                }
            }
        }
        let normal = format!(
            "{}{}{}",
            words[pick(words.len())],
            [". ", " — ", "; ", ", "][pick(4)],
            words[pick(words.len())]
        );
        assert_eq!(said(&normal), normal);
    }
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
