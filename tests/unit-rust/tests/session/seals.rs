use super::*;
use moepie_gateway::affinity::{Affinity, SealKind::*};
use serde_json::Value;

const BODY: &[u8] = br#"{"extra":12345678901234567890123456789,"input":[{"type":"reasoning","encrypted_content":"foreign"},{"type":"reasoning","summary":"text"},{"type":"compaction","encrypted_content":"other"},{"type":"compaction_summary","encrypted_content":"summary"}]}"#;

#[test]
fn only_previous_refusals_for_this_account() {
    let state = Affinity::default();
    let k = session("s").key("caller", "g");
    let mut c = route("a");
    Arc::make_mut(&mut c.provider).preset = Some("remote-magpie".into());
    c.row.member.model = "one/m".into();
    state.refused(k, &c, BODY, (Reasoning, 100));
    let mut other = c.clone();
    other.row.member.model = "two/m".into();
    for (key, candidate) in [
        (k, &other),
        (k, &route("b")),
        (session("s").key("second", "g"), &c),
        (session("x").key("caller", "g"), &c),
    ] {
        assert!(state.without_refused(key, candidate, BODY, 101).is_none());
    }
    c.row.member.model = "one/other".into();
    let body = state.without_refused(k, &c, BODY, 101).unwrap();
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .contains("12345678901234567890123456789")
    );
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["input"].as_array().unwrap().len(), 3);
    assert_eq!(v["input"][0]["summary"], "text");
    assert!(state.without_refused(k, &c, &body, 101).is_none());
    state.refused(k, &c, &body, (Compaction, 110));
    let body = state
        .without_refused(k, &c, BODY, 110 + 30 * 86400000_i64)
        .unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["input"],
        serde_json::json!([{"type":"reasoning","summary":"text"}])
    );
    assert!(
        state
            .without_refused(k, &c, BODY, 111 + 30 * 86400000_i64)
            .is_none()
    );
    for body in [br#"{"input":[{"type":"reasoning","encrypted_content":"mine"},{"type":"message","encrypted_content":"foreign"}]}"#.as_slice(),br#"{"input":"hi"}"#,b"{"] {
        assert!(state.without_refused(k,&c,body,120).is_none());
    }
}
