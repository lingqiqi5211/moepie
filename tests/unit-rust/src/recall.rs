use super::*;
use crate::{chat::Purpose, completion::Completion, hold::Ended};
use moepie_protocol::{Protocol, quirks::Rules};
use serde_json::json;

#[path = "private/recall_routes.rs"]
mod routes;

fn client(headers: &HeaderMap, body: &[u8], key: &str) -> Id {
    scope(
        &Ask {
            protocol: Protocol::Chat,
            model: "m",
            body,
            headers,
            socket_caller: None,
            stream: false,
            beta: false,
            input: None,
            purpose: Purpose::Generate,
        },
        "id",
        Some(key),
    )
}
#[test]
fn session_and_both_credential_boundaries_survive_socket_filtering() {
    let mut h = HeaderMap::new();
    h.insert("authorization", "Bearer test-a".parse().unwrap());
    let first = br#"{"messages":[{"role":"user","content":"question"}]}"#;
    let next = br#"{"messages":[{"role":"user","content":"question"},{"role":"tool"}]}"#;
    let a = client(&h, first, "provider");
    assert_eq!(a, client(&h, next, "provider"));
    assert_ne!(a, client(&h, b"{}", "provider"));
    assert_ne!(a, client(&h, first, "other"));
    h.insert("x-session-id", "one".parse().unwrap());
    let one = client(&h, first, "provider");
    h.insert("x-session-id", "two".parse().unwrap());
    assert_ne!(one, client(&h, first, "provider"));
    let digest = caller(&h);
    h.insert("authorization", "Bearer test-b".parse().unwrap());
    assert_ne!(digest, caller(&h));
    assert_ne!(a, client(&HeaderMap::new(), first, "provider"));
    let matches = |host, name, asked| Rules::new(host, "", name).recalls(Protocol::Chat, asked);
    assert!(matches("relay.test", "alias", "v/DeepSeek-reasoner"));
    assert!(matches("relay.test", "deepseek", "alias"));
    assert!(matches("api.deepseek.com", "m", "m"));
    assert!(!matches("api.mistral.ai", "deepseek", "deepseek"));
    assert!(!matches("api.deepseek.com.example", "m", "m"));
    assert!(!Rules::new("api.deepseek.com", "", "deepseek").recalls(Protocol::Messages, "m"));
}
#[test]
fn project_and_parent_are_not_session_ids() {
    let mut h = HeaderMap::new();
    for header in [
        "x-opencode-project",
        "x-opencode-parent-session-id",
        "x-parent-session-id",
        "x-claude-code-parent-agent-id",
    ] {
        h.clear();
        h.insert(header, "same".parse().unwrap());
        for (first, other) in [
            (r#"{"prompt_cache_key":"a"}"#, r#"{"prompt_cache_key":"b"}"#),
            (r#"{"input":"first"}"#, r#"{"input":"other"}"#),
        ] {
            let scope = client(&h, first.as_bytes(), "k");
            assert_ne!(scope, client(&h, other.as_bytes(), "k"), "{header}");
            assert_ne!(scope, client(&HeaderMap::new(), first.as_bytes(), "k"));
        }
        h.insert("x-session-id", "one".parse().unwrap());
        assert_eq!(
            client(&h, br#"{"input":"a"}"#, "k"),
            client(&h, br#"{"input":"b"}"#, "k")
        );
    }
}

#[test]
fn expanded_string_input_keeps_recall_scope() {
    use moepie_protocol::continuation::Input;
    let body = br#"{"input":"hello \"world\""}"#;
    let fresh = Input::parse(body).unwrap().fresh().unwrap();
    let next =
        Input::parse(br#"{"input":[{"type":"function_call_output","output":"42"}]}"#).unwrap();
    let expanded = next.expand(&[fresh], false, 4096).unwrap();
    let h = HeaderMap::new();
    let first = client(&h, body, "k");
    let store = Recall::default();
    let mut tap = store.tap(first);
    tap.observe(&json!({"choices":[{"message":{"reasoning_content":"step","tool_calls":[message("a","read")]}}]}));
    tap.finish(Instant::now());
    let result = store
        .tap(client(&h, &expanded, "k"))
        .restore(RAW.to_vec(), Instant::now());
    let v: Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(v["messages"][0]["reasoning_content"], "step");
}

#[test]
fn recall_keeps_each_identity_alive_until_the_last_lookup() {
    let mut previous = None;
    let result = quirks::recall(RAW.to_vec(), |id, _| {
        if let Some(ref weak) = previous {
            assert!(std::sync::Weak::upgrade(weak).is_some());
        }
        let text: Arc<str> = id.into();
        previous = Some(Arc::downgrade(&text));
        Some(text)
    });
    let v: Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(v["messages"][0]["reasoning_content"], "a\n\nb");
    assert!(previous.unwrap().upgrade().is_none());
}

fn message(id: &str, name: &str) -> Value {
    json!({"id":id,"function":{"name":name}})
}
const RAW:&[u8]=br#"{ "messages":[{"role":"assistant","tool_calls":[{"id":"a","function":{"name":"read"}},{"id":"b","function":{"name":"test"}}]}],"extra":1.00 }"#;
#[test]
fn recall_combines_distinct_turns_once_and_retires_siblings() {
    let store = Recall::default();
    let now = Instant::now();
    let scope = [1; 32];
    let save = |text: &str, calls: Vec<Value>| {
        let mut t = store.tap(scope);
        t.observe(&json!({"choices":[{"message":{"reasoning_content":text,"tool_calls":calls}}]}));
        t.finish(now);
    };
    let a = message("a", "read");
    let b = message("b", "test");
    save("first", vec![a.clone(), b.clone()]);
    let read = |s: &[u8]| String::from_utf8(store.tap(scope).restore(s.to_vec(), now)).unwrap();
    assert_eq!(read(RAW).matches("first").count(), 1);
    assert_eq!(store.tap([2; 32]).restore(RAW.to_vec(), now), RAW);
    save("second", vec![b]);
    assert!(!read(RAW).contains("first"));
    save("third", vec![a]);
    let got = read(RAW);
    assert!(got.contains(r#""reasoning_content":"third\n\nsecond""#));
    assert!(got.ends_with(r#""extra":1.00 }"#));
    for extra in [
        json!({"reasoning_content":"client"}),
        json!({"reasoning":"client"}),
        json!({"reasoning_details":[{"text":"client"}]}),
    ] {
        let mut q: Value = serde_json::from_slice(RAW).unwrap();
        q["messages"][0]
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let raw = q.to_string();
        assert_eq!(read(raw.as_bytes()), raw);
    }
    save("bad", vec![message("a", "other"), message("b", "other")]);
    assert_eq!(read(RAW).as_bytes(), RAW);
}
#[test]
fn recall_survives_a_translated_tool_loop() {
    use moepie_protocol::{Protocol::*, quirks::Options, request};
    let store = Recall::default();
    let now = Instant::now();
    let mut first = store.tap([1; 32]);
    first.observe(&json!({"choices":[{"message":{"reasoning_content":"first step","tool_calls":[message("abc", "read")]}}]}));
    first.finish(now);
    let input = json!({"input":[
        {"role":"user","content":"start"},
        {"type":"function_call","call_id":"abc","name":"read","arguments":"{}"},
        {"type":"function_call_output","call_id":"abc","output":"finished"}
    ]});
    let rules = Rules::new("relay.test", "", "deepseek-v4");
    let mut ir = request::for_upstream(Responses, Chat, input.to_string().as_bytes()).unwrap();
    rules.prepare(&mut ir, Chat);
    let body = rules.body(
        Chat,
        request::encode_for(&ir, Chat, rules),
        Options {
            translated: true,
            ..Default::default()
        },
    );
    assert_eq!(store.tap([2; 32]).restore(body.clone(), now), body);
    let bytes = store.tap([1; 32]).restore(body, now);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["messages"][1]["reasoning_content"], "first step");
    assert_eq!(v["messages"][2]["tool_call_id"], "abc");
    assert_eq!(v["messages"][2]["content"], "finished");
}

#[test]
fn resumed_observer_keeps_reasoning_counters_and_first_model() {
    let store = Recall::default();
    let scope = [2; 32];
    let done: crate::completion::Done = Box::new(|usage, ended, served| {
        assert!(matches!(ended, Ended::Complete));
        assert_eq!(served, "initial");
        assert_eq!((usage.input, usage.output), (Some(5), Some(7)));
    });
    let mut observed = Completion::new(Some(done), Protocol::Chat, true, Some(store.tap(scope)));
    observed.observe(Some(concat!(
        "data: {\"model\":\"initial\",\"usage\":{\"prompt_tokens\":5},\"choices\":[{\"delta\":{\"reasoning_content\":\"one\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"cut\",\"function\":{\"name\":\"\"}}]}}]}\n\n",
        "data: {\"partial\":"
    ).as_bytes()));
    observed.restart_stream();
    observed.observe(Some(b"data: {\"model\":\"later\",\"usage\":{\"completion_tokens\":7},\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"a\",\"function\":{\"name\":\"read\"}}]}}]}\n\n"));
    observed.finish(Ended::Complete);
    let abandoned = br#"{"messages":[{"role":"assistant","tool_calls":[{"id":"cut","function":{"name":"read"}}]}]}"#;
    let lookup = store.tap(scope);
    let abandoned = lookup.restore(abandoned.to_vec(), Instant::now());
    let old: Value = serde_json::from_slice(&abandoned).unwrap();
    assert!(
        old["messages"][0].get("reasoning_content").is_none(),
        "{old}"
    );
    let restored = lookup.restore(RAW.to_vec(), Instant::now());
    let value: Value = serde_json::from_slice(&restored).unwrap();
    assert_eq!(value["messages"][0]["reasoning_content"], "one");
}

#[test]
fn adjacent_chat_lines_restore_reasoning_once() {
    let store = Recall::default();
    let scope = [2; 32];
    let mut observed = Completion::new(None, Protocol::Chat, true, Some(store.tap(scope)));
    let data = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"one\"}}]}\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"a\",\"function\":{\"name\":\"read\"}}]}}]}\n",
        "data: [DONE]\n\n"
    );
    for byte in data.as_bytes() {
        observed.observe(Some(std::slice::from_ref(byte)));
    }
    observed.finish(Ended::Complete);
    let result = store.tap(scope).restore(RAW.to_vec(), Instant::now());
    let v: Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(v["messages"][0]["reasoning_content"], "one");
}

#[test]
fn only_successful_primary_choice_contributes_split_reasoning() {
    let store = Recall::default();
    let mut data = String::new();
    for delta in [
        json!({"reasoning":"one"}),
        json!({"reasoning_content":" two"}),
        json!({"tool_calls":[{"index":4,"id":"a"}]}),
        json!({"tool_calls":[{"index":4,"function":{"name":"read"}}]}),
    ] {
        let part = json!({"choices":[{"index":1,"delta":{"reasoning":"other"}},{"index":0,"delta":delta}]});
        data.push_str(&format!("event: message\r\ndata: {part}\r\n\r\n"));
    }
    for ended in [Ended::Failed, Ended::Disconnected, Ended::Complete] {
        let mut observed = Completion::new(None, Protocol::Chat, true, Some(store.tap([1; 32])));
        for byte in data.as_bytes() {
            observed.observe(Some(std::slice::from_ref(byte)));
        }
        let complete = matches!(ended, Ended::Complete);
        observed.finish(ended);
        let bytes = store.tap([1; 32]).restore(RAW.to_vec(), Instant::now());
        if complete {
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v["messages"][0]["reasoning_content"], "one two");
        } else {
            assert_eq!(bytes, RAW);
        }
    }
}
#[test]
fn oldest_expires_at_six_hours_and_limits_charge_metadata() {
    let mut s = Store::default();
    let now = Instant::now();
    let id = |i: usize| key([1; 32], &i.to_string());
    let calls = |i| HashMap::from([(id(i), [0; 32])]);
    s.save(now, "x".repeat((1 << 20) + 1).into(), calls(0));
    assert!(s.entries.is_empty());
    for i in 0..=4096 {
        s.save(now, "t".into(), calls(i));
    }
    assert_eq!(s.entries.len(), 4096);
    assert!(!s.by_id.contains_key(&id(0)));
    let last = now + Duration::from_secs(21600);
    assert!(
        s.get(last - Duration::from_nanos(1), id(1), [0; 32])
            .is_some()
    );
    assert!(s.get(last, id(1), [0; 32]).is_none());
    assert_eq!(s.bytes, 0);
    let text: Arc<str> = "x".repeat(1 << 20).into();
    for i in 0..32 {
        s.save(last, text.clone(), calls(i));
    }
    assert!(s.bytes <= 32 << 20);
    assert_eq!(s.entries.len(), 31);
    assert!(!s.by_id.contains_key(&id(0)));
}
