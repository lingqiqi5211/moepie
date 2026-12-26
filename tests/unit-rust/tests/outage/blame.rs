//! Failures that say nothing about the account must leave it in rotation.
use super::*;
use moepie_core::allowance::{Allowance, Limit};

fn quiet(d: &Decision, body: &str) {
    assert!(d.rest.is_none(), "{body}: {:?}", d.rest);
}

#[test]
fn lost_sign_in() {
    let codex = Target {
        vendor: Vendor::Codex,
        agent: "codex",
        user: "u",
        key: "codex@u",
        model: "gpt-5.5",
        ..target()
    };
    let claude = Target {
        vendor: Vendor::Claude,
        agent: "claude",
        user: "u",
        key: "claude@u",
        model: "claude-sonnet-4",
        ..target()
    };
    let login = "Not logged in · Please run /login";
    let full = Allowance {
        limits: vec![Limit {
            used: 100.,
            resets: Some(now() + secs(5 * 86400)),
            ..Default::default()
        }],
        ..Default::default()
    };
    for (t, status, body, retryable) in [
        (codex, 401, "token_revoked", true),
        (claude, 401, login, true),
        (claude, 400, login, false),
        (claude, 502, login, true),
    ] {
        for allowance in [None, Some(&full)] {
            let d = classify(
                t,
                Reply {
                    status,
                    body: body.as_bytes(),
                    headers: &HeaderMap::new(),
                    now: now(),
                },
                &Options {
                    allowance,
                    ..Default::default()
                },
                &RestTable::default(),
            )
            .unwrap();
            assert_eq!(d.reason, Reason::Auth, "{status}");
            assert_eq!(d.class, FailureClass::Account, "{status}");
            assert_eq!(d.retryable, retryable, "{status}");
            assert_eq!(d.passing, None, "{status}");
            quiet(&d, body);
        }
    }
    // Nothing was counted either: the first real failure starts at one minute.
    let r = decide(codex, 503, "down", now(), &RestTable::default())
        .rest
        .unwrap();
    assert_eq!((r.failures, r.until), (1, now() + secs(60)));
    // A moment's failure of the same check is still asked again and rested.
    let d = decide(claude, 502, "bad gateway", now(), &RestTable::default());
    assert_eq!(d.passing, Some(secs(1)));
    assert!(d.rest.is_some());
}

/// Claude's own words say so for it, and Copilot renews its token by itself.
#[test]
fn revoked_words_are_for_other_sign_ins() {
    for (agent, plugin, status, lost) in [
        ("codex", false, 401, true),
        ("codex", false, 403, false),
        ("codex", true, 401, false),
        ("claude", false, 401, false),
        ("copilot", false, 401, false),
        ("", false, 401, false),
    ] {
        let t = Target {
            agent,
            plugin,
            user: "u",
            key: "login@u",
            ..target()
        };
        let d = decide(t, status, "token_revoked", now(), &RestTable::default());
        assert_eq!(d.rest.is_none(), lost, "{agent} {plugin} {status}");
    }
}

#[test]
fn a_full_claude_process_pool_rests_nobody() {
    let full = "2 Claude Code processes are running, as many as may run at once (configured)";
    let claude = Target {
        vendor: Vendor::Claude,
        agent: "claude",
        user: "u",
        key: "claude@u",
        ..target()
    };
    for t in [claude, target()] {
        let d = decide(t, 503, full, now(), &RestTable::default());
        quiet(&d, full);
        assert_eq!(d.class, FailureClass::Transient);
        assert_eq!(d.passing, None);
        assert_eq!(d.plain, None);
        assert!(!d.late_rests);
        assert!(d.retryable);
        assert_eq!(d.reason, Reason::Other);
    }
    // A prompt that looks too long does not hide what really happened.
    let long = Options {
        context: 200_000,
        tokens: 250_000,
        ..Options::default()
    };
    let reply = Reply {
        status: 503,
        body: full.as_bytes(),
        headers: &HeaderMap::new(),
        now: now(),
    };
    let d = classify(claude, reply, &long, &RestTable::default()).unwrap();
    assert_eq!(d.reason, Reason::Other);
    assert_eq!(d.message, format!("Service Unavailable: {full}"));
    for (status, body) in [
        (502, full),
        (503, "Claude Code processes are running"),
        (503, &full.to_lowercase()),
    ] {
        let d = decide(claude, status, body, now(), &RestTable::default());
        assert_eq!(d.rest.unwrap().until, now() + secs(60));
        assert_eq!(d.passing, Some(secs(1)));
    }
}

#[test]
fn replies_with_nothing_in_them() {
    let empty = "an empty reply (the model answered nothing; try again)";
    let reset = "ChatGPT's Codex backend closed the connection before answering this 1.4 MiB request (503: reset). This usually passes, so magpie asked again without resting the account.";
    for (status, body, seen, again) in [
        (
            200,
            r#"data: {"choices":[{"delta":{},"finish_reason":"error"}]}"#,
            502,
            2,
        ),
        (
            200,
            r#"data: {"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":0,"output_tokens":0}}}"#,
            502,
            2,
        ),
        (502, empty, 502, 1),
        (503, reset, 503, 2),
    ] {
        for asked in 0..3 {
            let d = classify(
                target(),
                Reply {
                    status,
                    body: body.as_bytes(),
                    headers: &HeaderMap::new(),
                    now: now(),
                },
                &Options {
                    again: asked,
                    ..Default::default()
                },
                &RestTable::default(),
            )
            .unwrap();
            assert_eq!(d.status, seen, "{body}");
            assert_eq!(d.reason, Reason::Other, "{body}");
            assert_eq!(d.class, FailureClass::Transient, "{body}");
            assert!(d.retryable, "{body}");
            assert_eq!(d.passing.is_some(), asked < again, "{body} {asked}");
            quiet(&d, body);
        }
    }
    assert_eq!(one(503, reset).plain, None);
    // Another magpie passes the same words on in its own error shape.
    for said in [
        "the reply ended with finish_reason \"error\"",
        "the reply completed with nothing in it and counted no tokens",
        empty,
    ] {
        let body = serde_json::json!({"error":{"message":format!("Remote: {said}")}});
        let d = one(502, &body.to_string());
        assert_eq!(d.class, FailureClass::Transient, "{said}");
        quiet(&d, said);
    }
    // Said under another status, the same words are an ordinary failure.
    assert!(one(502, reset).rest.is_some());
}

#[test]
fn unretried_failures_rest_nobody() {
    for status in [400, 422] {
        for body in [
            "We're experiencing high demand right now",
            "服务器繁忙",
            r#"{"error":{"message":"\u670d\u52a1\u5668\u7e41\u5fd9"}}"#,
        ] {
            let d = one(status, body);
            assert!(!d.retryable, "{body}");
            assert_eq!(d.reason, Reason::Overloaded, "{body}");
            assert_eq!(d.class, FailureClass::Request, "{body}");
            quiet(&d, body);
        }
    }
    let d = one(409, "quota exceeded");
    assert_eq!((d.class, d.retryable), (FailureClass::Request, false));
    quiet(&d, "409");
    for status in [403, 429, 503] {
        let d = one(status, "We're experiencing high demand right now");
        assert!(d.retryable && d.rest.is_some(), "{status}");
    }
}

#[test]
fn overlapping_model_names() {
    for (model, body, scope) in [
        ("a@a", "quota exceeded xa@a@a", Scope::Model),
        ("a/a", "quota exceeded xa/a/a ", Scope::Model),
        ("a.a", "quota exceeded .a.a", Scope::Account),
        ("aa", "quota exceeded for aa", Scope::Model),
        ("-a-a", "quota exceeded x-a-a-a", Scope::Account),
        ("a:a", "quota exceeded a:a:a", Scope::Model),
    ] {
        let t = Target { model, ..target() };
        let r = decide(t, 429, body, now(), &RestTable::default())
            .rest
            .unwrap();
        assert_eq!(r.scope(), scope, "{model} in {body}");
    }
}

#[test]
fn comparable_outages() {
    let said = |status, words: &str| {
        one(
            status,
            &serde_json::json!({"error":{"message":words}}).to_string(),
        )
        .plain
    };
    let first = said(503, "AIError AI服务异常 req 9f8e7d6c5b4a3f2e1d0c");
    assert!(first.is_some());
    assert_eq!(
        first,
        said(503, "AIError AI服务异常 req 0a1b2c3d4e5f60718293")
    );
    assert_ne!(
        first,
        said(502, "AIError AI服务异常 req 0a1b2c3d4e5f60718293")
    );
    for (status, words, plain) in [
        (500, "Internal error", true),
        (502, "bad upstream", true),
        (504, "timed out", false),
        (503, "The model is overloaded", false),
        (529, "busy", false),
        (429, "slow down", false),
    ] {
        assert_eq!(said(status, words).is_some(), plain, "{status} {words}");
    }
    assert_eq!(one(503, "").plain, None);
}
