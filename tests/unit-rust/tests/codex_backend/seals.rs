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
    let b = req.without_reader(agent_body("MESSAGE")).unwrap();
    assert!(String::from_utf8(b).unwrap().contains("cannot open"));
    assert!(Denied::Task.to_string().contains("sealed agent task"));
}
#[test]
fn checkpoints() {
    let b=br#"{"input":[{"type":"compaction_summary","encrypted_content":"one"},{"type":"compaction","encrypted_content":"magpie1:eA=="},{"type":"compaction","encrypted_content":""},{"type":"message","encrypted_content":"two"}]}"#;
    let mut c = candidate("codex");
    let mut other = candidate("");
    let r = Requirements::inspect(b, |_| Some(Writer::of(&c)));
    assert_eq!(r.checkpoints.len(), 1);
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
    let r = Requirements::inspect(b, |_| None);
    assert!(matches!(
        r.eligible(route(&c), &[]),
        Err(Denied::Checkpoint)
    ));
    Arc::make_mut(&mut c.provider).options.native_compaction = true;
    assert!(r.eligible(route(&c), &[]).is_ok());
    assert!(!r.checkpoints.iter().any(Writer::pool));
    assert!(Denied::Checkpoint.to_string().contains("checkpoint"));
}
#[test]
fn conflicting_writers_never_drop_a_checkpoint() {
    let c = candidate("codex");
    let relay = candidate("");
    let mut writers = [Writer::of(&c), Writer::of(&relay)].into_iter();
    let r=Requirements::inspect(br#"{"input":[{"type":"compaction","encrypted_content":"a"},{"type":"compaction_summary","encrypted_content":"b"}]}"#,|_|writers.next());
    assert_eq!(r.checkpoints.len(), 2);
    for target in [&c, &relay] {
        assert!(matches!(
            r.eligible(route(target), &[]),
            Err(Denied::Checkpoint)
        ));
    }
    assert_eq!(r.without_reader(vec![]), Err(Denied::Checkpoint));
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
