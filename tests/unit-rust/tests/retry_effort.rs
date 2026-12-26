use moepie_gateway::retry::{
    effort::{Threads, Update},
    *,
};
use moepie_protocol::{
    Protocol::{self, *},
    vendor::Vendor,
};
use serde_json::{Value, json};
fn r(wire: Protocol) -> Route<'static> {
    Route {
        wire,
        provider: "p",
        model: "ns/gpt-6-test",
        key_id: None,
        account: Some("one"),
    }
}
fn err(message: &str) -> Refusal<'_> {
    Refusal {
        status: 400,
        message,
    }
}
fn ask(wire: Protocol, v: Value, msg: &str) -> Decision {
    Budget::default().decide(
        r(wire),
        Sent {
            body: &serde_json::to_vec(&v).unwrap(),
            ..Sent::default()
        },
        err(msg),
    )
}
fn got(d: Decision) -> Value {
    serde_json::from_slice(&d.body.unwrap()).unwrap()
}
#[test]
fn accounts() {
    let msg = "Unsupported value: 'high' is not supported. Supported values are: 'none', 'low', 'medium', 'low', 'other'.";
    let route = r(Responses);
    let d = ask(Responses, json!({"reasoning":{"effort":"high"}}), msg);
    assert!(d.body.is_none());
    assert_eq!(
        d.now,
        [Fact::Account {
            refused: vec!["high".into()],
            takes: vec!["none".into(), "low".into(), "medium".into()]
        }]
    );
    let mut table = Table::default();
    table.remember(route, &d.now, 0);
    assert!(
        table
            .known(
                Route {
                    account: Some("two"),
                    ..route
                },
                0
            )
            .is_empty()
    );
    assert!(
        table
            .known(
                Route {
                    model: "other",
                    ..route
                },
                0
            )
            .is_empty()
    );
    assert_eq!(table.known(r(Chat), 3600000), d.now);
    assert!(table.known(route, 3600001).is_empty());
    let second = effort::account(
        route,
        err("reasoning.effort 'medium' is not available on your plan"),
        "medium",
        &[],
    )
    .unwrap();
    table.remember(route, &[second], 1);
    let facts = table.known(route, 1);
    assert_eq!(
        facts,
        [Fact::Account {
            refused: vec!["medium".into(), "high".into()],
            takes: vec!["none".into(), "low".into(), "medium".into()],
        }]
    );
    for e in ["high", "medium", "ultra"] {
        assert!(!learned::takes(&facts, e, None));
    }
    assert!(learned::takes(&facts, "low", Some(&[])));
    assert!(!learned::takes(&[], "low", Some(&[])));
    assert!(learned::takes(&[], "", Some(&[])));
    for m in [
        r#"{"error":{"message":"Unsupported value: 'high' is not supported.","param":"text.verbosity"}}"#,
        "Invalid input",
        "Unsupported value: 'low' is not supported.",
    ] {
        assert!(effort::account(route, err(m), "high", &[]).is_none());
    }
    assert!(effort::account(route, err(msg), "high", &["medium".into()]).is_none());
    assert!(
        effort::account(
            Route {
                account: None,
                ..route
            },
            err(msg),
            "high",
            &[]
        )
        .is_none()
    );
    assert!(
        effort::account(
            route,
            Refusal {
                status: 500,
                message: msg
            },
            "high",
            &[]
        )
        .is_none()
    );
}
#[test]
fn required_words() {
    for wire in [Chat, Responses] {
        for msg in [
            "Reasoning effort is required for this model",
            "Missing required parameter: 'reasoning.effort'.",
            "This model requires a reasoning effort",
            "reasoning_effort is mandatory",
            "Reasoning is mandatory for this endpoint and cannot be disabled.",
            "reasoning cannot be disabled for this model",
        ] {
            let d = ask(wire, json!({}), msg);
            assert!(d.body.is_some(), "{wire:?}: {msg}");
            assert_eq!(effort::sent(wire, &got(d)), "low");
        }
        for msg in [
            "Unsupported parameter: 'reasoning.effort' is not supported with this model.",
            "max_output_tokens is too large",
            "This model does not support reasoning",
            "missing reasoning_details field",
        ] {
            assert!(ask(wire, json!({}), msg).body.is_none());
        }
    }
    let d = Budget::default().decide(
        r(Chat),
        Sent {
            body: br#"{"reasoning_effort":"minimal"}"#,
            levels: &["minimal".into(), "high".into()],
            ..Sent::default()
        },
        err("Invalid option: expected one of low, medium, high"),
    );
    assert_eq!(got(d)["reasoning_effort"], "high");
}
#[test]
fn stream_levels() {
    let m = "Unsupported value: 'none' is not supported. Supported values are: 'low', 'medium', 'high'.";
    assert!(effort::stream(err(m), "none", None));
    assert!(effort::stream(
        Refusal {
            status: 502,
            message: m
        },
        "none",
        Some(400)
    ));
    assert!(effort::stream(
        err("Invalid reasoning_effort expected one of low, high"),
        "minimal",
        None
    ));
    assert!(effort::stream(
        err("Unsupported value: 'minimal' not supported, use low, medium"),
        "minimal",
        None
    ));
    assert!(!effort::stream(err(m), "low", None));
    assert!(!effort::stream(err(m), "minimal", None));
    for status in [401, 403, 429, 503] {
        assert!(!effort::stream(err(m), "none", Some(status)));
        assert!(!effort::stream(
            Refusal { status, message: m },
            "none",
            None
        ));
    }
    for msg in [
        "Invalid max_tokens",
        "Unsupported shipping priority. Supported values are: 'low', 'medium', 'high'.",
        "Reasoning effort low, medium",
        "Unsupported reasoning effort",
    ] {
        assert!(!effort::stream(err(msg), "none", None));
    }
}
#[test]
fn gemini_envelope_edits_only_the_active_level() {
    let inner = json!({"generationConfig":{"thinkingConfig":{"thinkingLevel":"high","includeThoughts":true}},"contents":[{"parts":[{"text":"keep"}]}]});
    let mut wrapped = json!({"request":inner, "project":"fixture", "requestId":"fixture-id"});
    let refusal = "Thinking level HIGH is not supported";
    assert_eq!(effort::sent(Gemini, &wrapped), "high");
    let decision = ask(Gemini, wrapped.clone(), refusal);
    assert_eq!(decision.now, [Fact::Level("high".into())]);
    wrapped["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"] = "medium".into();
    assert_eq!(got(decision), wrapped);
    wrapped["generationConfig"] = inner["generationConfig"].clone();
    wrapped["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"] = "low".into();
    assert_eq!(effort::sent(Gemini, &wrapped), "high");
    let direct = ask(Gemini, wrapped.clone(), refusal);
    wrapped["generationConfig"]["thinkingConfig"]["thinkingLevel"] = "medium".into();
    assert_eq!(got(direct), wrapped);
}

#[test]
fn levels() {
    let m = "reasoning effort 'none' is not supported, use low, medium or high";
    let d = ask(Chat, json!({"reasoning_effort":"none"}), m);
    assert_eq!(d.now, [Fact::Off]);
    assert_eq!(got(d)["reasoning_effort"], "low");
    assert_eq!(
        got(ask(
            Responses,
            json!({"reasoning":{"effort":"none","summary":"auto"}}),
            m
        ))["reasoning"],
        json!({"effort":"low","summary":"auto"})
    );
    assert_eq!(
        got(ask(
            Chat,
            json!({"reasoning_effort":"minimal"}),
            "does not support disabled thinking mode"
        ))["reasoning_effort"],
        "low"
    );
    assert_eq!(
        got(ask(
            Chat,
            json!({"reasoning":{"enabled":false,"summary":"auto"},"reasoning_effort":"none"}),
            "Reasoning is mandatory for this endpoint and cannot be disabled"
        )),
        json!({"reasoning":{"summary":"auto"}})
    );
    assert_eq!(
        got(ask(Responses, json!({}), "reasoning effort is required")),
        json!({"reasoning":{"effort":"low"}})
    );
    let last = json!({"reasoning":{"effort":"high"},"input":[{"type":"configuration_update","reasoning":{"effort":"none"}},{"type":"message"}]});
    let out = got(ask(Responses, last, m));
    assert_eq!(out["reasoning"]["effort"], "high");
    assert_eq!(out["input"][0]["reasoning"]["effort"], "low");
    let v = json!({"generationConfig":{"thinkingConfig":{"thinkingLevel":"MINIMAL"}}});
    for msg in [
        "Thinking level MINIMAL is not supported",
        "Thinking level is unsupported: THINKING_LEVEL_MINIMAL",
    ] {
        let d = ask(Gemini, v.clone(), msg);
        assert_eq!(d.now, [Fact::Level("minimal".into())]);
        assert_eq!(
            got(d)["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "low"
        );
    }
    assert!(
        ask(Gemini, v, "Thinking level MEDIUM is not supported")
            .body
            .is_none()
    );
    assert!(
        ask(
            Chat,
            json!({"reasoning_effort":"none"}),
            "unsupported shipping, use low, medium"
        )
        .body
        .is_none()
    );
}
#[test]
fn thinking() {
    let mandatory = "Reasoning is mandatory for this endpoint and cannot be disabled";
    assert_eq!(
        got(ask(Chat, json!({"reasoning":{"effort":"none"}}), mandatory)),
        json!({})
    );
    assert!(
        ask(Chat, json!({"reasoning":{"effort":"high"}}), mandatory)
            .body
            .is_none()
    );
    let d = ask(
        Messages,
        json!({"output_config":{"effort":"minimal","other":1}}),
        "Unsupported reasoning effort 'minimal', use low, medium",
    );
    assert_eq!(got(d), json!({"output_config":{"effort":"low","other":1}}));
    let v = json!({"thinking":{"type":"disabled"},"output_config":{"effort":"max"},"max_tokens":32,"top_k":1});
    for msg in [
        r#"reasoning effort \"none\"; use low, medium, high"#,
        "thinking.type.disabled is not supported",
        "thinking cannot be disabled",
    ] {
        let d = ask(Messages, v.clone(), msg);
        assert_eq!(d.now, [Fact::Off], "{msg}");
        assert!(got(d).get("thinking").is_none());
    }
    let d = got(ask(Messages, v.clone(), "use thinking.type.between_tools"));
    assert_eq!(d["thinking"]["type"], "between_tools");
    assert_eq!(d["output_config"]["effort"], "high");
    let d = got(ask(Messages, v.clone(), "thinking.type must be enabled"));
    assert_eq!(
        d["thinking"],
        json!({"type":"enabled","budget_tokens":1024})
    );
    assert_eq!(d["max_tokens"], 1056);
    assert!(d.get("top_k").is_none());
    assert!(
        ask(
            Messages,
            v,
            "reasoning effort 'xhigh' exceeds this group's limit, use low, medium or high"
        )
        .body
        .is_none()
    );
}
fn ctx() -> Update<'static> {
    Update {
        route: r(Responses),
        conversation: "thread",
        vendor: Vendor::Codex,
        enabled: true,
    }
}
fn turn(e: &str, n: usize) -> Vec<u8> {
    let items: Vec<_> = (0..n)
        .map(|i| json!({"role":if i%2==0{"user"}else{"assistant"},"content":i}))
        .collect();
    serde_json::to_vec(&json!({"input":items,"reasoning":{"effort":e},"prompt_cache_key":"keep"}))
        .unwrap()
}
#[test]
fn update_threads_use_the_api_key_but_bound_blocks_do_not() {
    let key = |id| Route {
        account: None,
        key_id: Some(id),
        ..r(Responses)
    };
    let ctx_for = |id| Update {
        route: key(id),
        vendor: Vendor::OpenAi,
        ..ctx()
    };
    let mut t = Threads::default();
    assert!(t.prepare(ctx_for("k1"), &turn("high", 1), 0).is_none());
    assert!(t.prepare(ctx_for("k2"), &turn("medium", 3), 1).is_none());
    assert!(t.prepare(ctx_for("k1"), &turn("medium", 3), 2).is_some());
    let mut facts = Table::default();
    let bound = Fact::Bound([42; 32]);
    facts.remember(key("k1"), &[Fact::NoUpdates, bound.clone()], 0);
    assert_eq!(facts.known(key("k2"), 1), [bound]);
    assert!(facts.known(key("k1"), 1).contains(&Fact::NoUpdates));
}

#[test]
fn updates() {
    let mut t = Threads::default();
    assert!(t.prepare(ctx(), &turn("low", 1), 0).is_none());
    assert!(t.prepare(ctx(), &turn("high", 3), 1).is_none());
    let plain = turn("medium", 5);
    let updated = t.prepare(ctx(), &plain, 2).unwrap();
    let v: Value = serde_json::from_slice(&updated).unwrap();
    assert_eq!(
        v["input"][4],
        json!({"type":"configuration_update","reasoning":{"effort":"medium"}})
    );
    assert_eq!(v["reasoning"]["effort"], "high");
    assert_eq!(v["prompt_cache_key"], "keep");
    let low: Value =
        serde_json::from_slice(&t.prepare(ctx(), &turn("low", 7), 3).unwrap()).unwrap();
    assert_eq!(low["input"][4], v["input"][4]);
    assert_eq!(low["input"][7]["reasoning"]["effort"], "low");
    let s = Sent {
        body: &updated,
        before_updates: Some(&plain),
        ..Sent::default()
    };
    let rejection = err("Invalid value 'configuration_update'");
    let d = Budget::default().decide(r(Responses), s, rejection);
    assert_eq!(d.body.unwrap(), plain);
    assert_eq!(d.on_success, [Fact::NoUpdates]);
    let mut encoded: Value = serde_json::from_slice(&plain).unwrap();
    encoded["tool_choice"] = "auto".into();
    let encoded = serde_json::to_vec(&encoded).unwrap();
    let mut fresh = Threads::default();
    fresh.prepare(ctx(), &turn("high", 3), 0);
    // Re-encoding from the original IR must skip Threads::prepare, even
    // before the pending NoUpdates fact has been committed.
    assert!(fresh.prepare(ctx(), &encoded, 3).is_some());
    let replayed = d
        .replay
        .apply(
            r(Responses),
            Sent {
                body: &encoded,
                ..Sent::default()
            },
        )
        .unwrap()
        .0;
    assert_eq!(replayed, encoded);
    assert!(d.now.is_empty());
    assert!(d.next.decide(r(Responses), s, rejection).body.is_none());
    assert!(
        Budget::default()
            .decide(
                r(Responses),
                Sent {
                    before_updates: None,
                    ..s
                },
                rejection
            )
            .body
            .is_none()
    );
    assert!(
        Budget::default()
            .decide(r(Responses), s, err("invalid input"))
            .body
            .is_none()
    );
    assert!(t.prepare(ctx(), &turn("low", 1), 4).is_none());
}
#[test]
fn evict_thread() {
    let mut threads = Threads::default();
    let high = turn("high", 1);
    let low = turn("low", 3);
    for i in 0..=learned::LIMIT {
        let id = i.to_string();
        assert!(
            threads
                .prepare(
                    Update {
                        conversation: &id,
                        ..ctx()
                    },
                    &high,
                    0
                )
                .is_none()
        );
    }
    assert!(
        threads
            .prepare(
                Update {
                    conversation: "1",
                    ..ctx()
                },
                &low,
                1
            )
            .is_some()
    );
    assert!(
        threads
            .prepare(
                Update {
                    conversation: "0",
                    ..ctx()
                },
                &low,
                1
            )
            .is_none()
    );
}
#[test]
fn update_boundaries() {
    for context in [
        Update {
            enabled: false,
            ..ctx()
        },
        Update {
            vendor: Vendor::Other,
            ..ctx()
        },
        Update {
            route: r(Chat),
            ..ctx()
        },
        Update {
            route: Route {
                model: "gpt-5",
                ..r(Responses)
            },
            ..ctx()
        },
    ] {
        let mut t = Threads::default();
        assert!(t.prepare(ctx(), &turn("high", 1), 0).is_none());
        assert!(t.prepare(context, &turn("low", 3), 1).is_none());
    }
    for (k, value) in [
        ("truncation", json!("auto")),
        ("context_management", json!([])),
        ("previous_response_id", json!("id")),
        ("input", json!([{"type":"configuration_update"}])),
    ] {
        let mut t = Threads::default();
        t.prepare(ctx(), &turn("high", 1), 0);
        let mut v: Value = serde_json::from_slice(&turn("low", 3)).unwrap();
        v[k] = value;
        assert!(
            t.prepare(ctx(), &serde_json::to_vec(&v).unwrap(), 1)
                .is_none()
        );
        assert!(t.prepare(ctx(), &turn("low", 5), 2).is_none());
    }
    let mut t = Threads::default();
    t.prepare(ctx(), &turn("high", 1), 0);
    assert!(
        t.prepare(
            Update {
                conversation: "other",
                ..ctx()
            },
            &turn("low", 3),
            1
        )
        .is_none()
    );
    assert!(t.prepare(ctx(), &turn("low", 3), 86_400_001).is_none());
}
