use super::*;
fn route(c: &Candidate) -> Route<'_> {
    Route {
        candidate: c,
        responses: true,
    }
}
fn agent_body(kind: &str) -> Vec<u8> {
    json!({"input":[{"type":"agent_message","content":[{"type":"input_text","text":format!("Message Type: {kind}\n")},{"type":"encrypted_content","encrypted_content":"gAAAAABc-1_=="}]}]}).to_string().into_bytes()
}
#[test]
fn task_and_message() {
    let req = Requirements::inspect(&agent_body("TASK"), |_| panic!());
    let relay = candidate("");
    let other = candidate("gemini");
    let codex = candidate("codex");
    assert!(req.eligible(route(&codex), &[]).is_ok());
    assert!(matches!(
        req.eligible(route(&relay), &[]),
        Err(Denied::Task)
    ));
    assert!(matches!(
        req.eligible(route(&other), &["gemini".into()]),
        Err(Denied::Task)
    ));
    let answers = ["relay".into()];
    assert!(matches!(
        req.eligible(route(&relay), &answers),
        Ok(Reader::SameResponsesRelay)
    ));
    assert!(matches!(
        req.eligible(
            Route {
                candidate: &relay,
                responses: false
            },
            &answers
        ),
        Err(Denied::Task)
    ));
    assert_eq!(req.without_reader(agent_body("TASK")), Err(Denied::Task));
    let b = agent_body("MESSAGE");
    let b = Requirements::inspect(&b, |_| panic!())
        .without_reader(b)
        .unwrap();
    assert!(String::from_utf8(b).unwrap().contains("cannot open"));
    assert!(Denied::Task.to_string().contains("sealed agent task"));
}
#[test]
fn checkpoints() {
    let b=br#"{"input":[{"type":"compaction_summary","encrypted_content":"one"},{"type":"compaction","encrypted_content":"magpie1:eA=="},{"type":"compaction","encrypted_content":""},{"type":"message","encrypted_content":"two"}]}"#;
    let mut c = candidate("codex");
    let mut other = candidate("");
    let r = Requirements::inspect(b, |_| Some(Writer::of(&c)));
    assert_eq!(r.writer, Some(Writer::of(&c)));
    c.row.key = "codex@two".into();
    assert!(r.eligible(route(&c), &[]).is_ok());
    assert!(matches!(
        r.eligible(route(&other), &[]),
        Err(Denied::Checkpoint)
    ));
    assert!(matches!(
        r.eligible(
            Route {
                candidate: &c,
                responses: false
            },
            &[]
        ),
        Err(Denied::Checkpoint)
    ));
    assert_eq!(r.without_reader(vec![]), Err(Denied::Checkpoint));
    let r = Requirements::inspect(b, |_| Some(Writer::of(&other)));
    assert!(r.eligible(route(&other), &[]).is_ok());
    other.row.key = "relay#two".into();
    assert!(matches!(
        r.eligible(route(&other), &[]),
        Err(Denied::Checkpoint)
    ));
    let mut looked_up = Vec::new();
    let r = Requirements::inspect(b, |key| {
        looked_up.push(key);
        None
    });
    let input: Value = serde_json::from_slice(b).unwrap();
    let keys: Vec<_> = input["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| checkpoint(&serde_json::value::to_raw_value(item).unwrap()))
        .collect();
    assert_eq!(looked_up.len(), 1);
    assert_eq!(keys, [Some(looked_up[0]), None, None, None]);
    assert!(matches!(
        r.eligible(route(&c), &[]),
        Ok(Reader::Unavailable)
    ));
    assert!(matches!(
        r.eligible(
            Route {
                candidate: &other,
                responses: false
            },
            &[]
        ),
        Ok(Reader::Unavailable)
    ));
    Arc::make_mut(&mut c.provider).options.native_compaction = true;
    assert!(r.eligible(route(&c), &[]).is_ok());
    assert_eq!(r.writer, None);
    assert_eq!(r.without_reader(b.to_vec()).unwrap(), b);
    assert!(Denied::Checkpoint.to_string().contains("checkpoint"));
}
#[test]
fn latest_known_writer() {
    let c = candidate("codex");
    let relay = candidate("");
    let body = br#"{"input":[{"type":"compaction_trigger"},{"type":"compaction","encrypted_content":"a"},{"type":"compaction_summary","encrypted_content":"b"},{"type":"compaction","encrypted_content":"unknown"}]}"#;
    let digest = |value| {
        checkpoint(
            &serde_json::value::to_raw_value(
                &json!({"type":"compaction","encrypted_content":value}),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let mut keys = Vec::new();
    let r = Requirements::inspect(body, |k| {
        keys.push(k);
        if k == digest("a") {
            Some(Writer::of(&c))
        } else if k == digest("b") {
            Some(Writer::of(&relay))
        } else {
            None
        }
    });
    assert!(matches!(
        r.eligible(route(&relay), &[]),
        Ok(Reader::Unavailable)
    ));
    assert!(matches!(
        r.eligible(route(&c), &[]),
        Err(Denied::Checkpoint)
    ));
    assert_eq!(keys, [digest("unknown"), digest("b")]);
    assert!(r.trigger);
}
#[test]
fn message_only_changes_the_sealed_part() {
    let before = r#"{ "input" : [ { "type":"reasoning", "n":1.0 }, {"type":"reasoning","content":[{"text":"visible"}]}, {"type":"agent_message", "author":"A", "content":[{"type":"input_text","text":"Message Type: MESSAGE\n"}, "#;
    let after = r#", { "type":"input_text", "text":"keep" }]} ], "access_programs":["x"] }"#;
    let b = format!(
        r#"{before}{{"type":"encrypted_content","encrypted_content":"gAAAAABc-1_=="}}{after}"#
    )
    .into_bytes();
    let out = Requirements::inspect(&b, |_| panic!())
        .without_reader(b)
        .unwrap();
    let s = String::from_utf8(out).unwrap();
    let part = s.strip_prefix(before).unwrap().strip_suffix(after).unwrap();
    let value: Value = serde_json::from_str(part).unwrap();
    assert_eq!(value["type"], "input_text");
    assert!(
        value["text"]
            .as_str()
            .unwrap()
            .contains("from A was sealed")
    );
    assert!(value.get("encrypted_content").is_none());
}
#[test]
fn message_before_checkpoint_and_trigger() {
    let owner = candidate("");
    for extra in [
        json!({"type":"compaction_trigger"}),
        json!({"type":"compaction","encrypted_content":"known"}),
    ] {
        let mut v: Value = serde_json::from_slice(&agent_body("MESSAGE")).unwrap();
        v["input"].as_array_mut().unwrap().push(extra.clone());
        let b = v.to_string().into_bytes();
        let inspect = |b: &[u8]| Requirements::inspect(b, |_| Some(Writer::of(&owner)));
        let req = inspect(&b);
        assert!(matches!(
            req.eligible(route(&candidate("gemini")), &[]),
            Err(Denied::Task)
        ));
        let out = req.without_reader(b).unwrap();
        let r = inspect(&out);
        assert!(!r.task);
        assert_eq!(
            serde_json::from_slice::<Value>(&out).unwrap()["input"][1],
            extra
        );
        assert!(matches!(
            r.eligible(route(&owner), &[]),
            Ok(Reader::Unavailable)
        ));
        let expected = if r.trigger {
            Denied::Carrier
        } else {
            Denied::Checkpoint
        };
        assert!(matches!(r.eligible(route(&candidate("gemini")),&[]),Err(e) if e==expected));
    }
}
#[test]
fn carriers() {
    let mut c = candidate("copilot");
    let other = candidate("gemini");
    let r = Requirements::inspect(
        br#"{"input":[{"type":"compaction_trigger"}]}"#,
        |_| panic!(),
    );
    assert!(r.eligible(route(&c), &[]).is_ok());
    assert!(matches!(
        r.eligible(route(&other), &[]),
        Err(Denied::Carrier)
    ));
    assert_eq!(r.without_reader(vec![]), Err(Denied::Carrier));
    assert!(!native_for(&[route(&c)], &[route(&c)]));
    Arc::make_mut(&mut c.provider).options.native_compaction = true;
    assert!(native_for(&[route(&c)], &[route(&c)]));
    assert!(!native_for(&[route(&c), route(&other)], &[route(&c)]));
    assert!(!native_for(&[], &[route(&c)]));
    assert!(!native_for(&[route(&c)], &[route(&other)]));
    assert!(Denied::Carrier.to_string().contains("Responses"));
}
