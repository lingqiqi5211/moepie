use super::*;
use moepie_core::providers::GatewayConfig;
use serde_json::{Value, json};
fn segment(s: &str) -> Items {
    Items::array(s).unwrap()
}
fn entry(now: Instant, input: Vec<Items>) -> Entry {
    Entry {
        created: now,
        input,
        order: 0,
        route: None,
    }
}
fn local() -> IpAddr {
    "127.0.0.1".parse().unwrap()
}

#[test]
fn history_charges_384_bytes_plus_the_utf8_key_even_for_an_empty_turn() {
    let mut store = Store::default();
    let now = Instant::now();
    let first = key(local(), "aaa");
    let other = key(local(), "中x");
    let cap = 384 * 2 + 3 + 4;
    store.put(first.clone(), entry(now, vec![]), 0, cap);
    assert_eq!(store.bytes, 387);
    store.put(other.clone(), entry(now, vec![]), 0, cap);
    assert_eq!(store.bytes, cap);
    store.put(key(local(), "b"), entry(now, vec![]), 0, cap);
    assert!(store.get(&first, now).is_none());
    assert!(store.get(&other, now).is_some());
    assert_eq!(store.bytes, 388 + 385);
}

#[test]
fn history_expires_evicts_and_charges_shared_input_until_its_last_owner() {
    let mut store = Store::default();
    let now = Instant::now();
    let a = key(local(), "a");
    let b = key(local(), "b");
    let c = key(local(), "c");
    let shared = segment("[123]");
    let t = entry(now, vec![shared.clone()]);
    let cap = (Store::metadata(&a, &t) + 3) * 2;
    store.put(a.clone(), t, 3, cap);
    store.put(b.clone(), entry(now, vec![shared.clone()]), 3, cap);
    assert_eq!(store.bytes, cap - 3);
    assert!(store.get(&a, now + TTL).is_some());
    store.put(c.clone(), entry(now, vec![segment("[456]")]), 3, cap);
    assert!(store.get(&b, now).is_none());
    assert_eq!(store.bytes, cap);
    store.put(a.clone(), entry(now, vec![]), cap / 2 + 1, cap);
    assert_eq!(store.get(&a, now).unwrap().0[0].bytes(), "123");
    assert!(store.get(&a, now + TTL + Duration::from_secs(1)).is_none());
    store.remove(&c);
    assert_eq!(store.bytes, 0);
    assert!(store.uses.is_empty());
}
#[test]
fn scope_and_storage_are_checked_before_using_the_original_turn() {
    let h = History::default();
    let mut body = br#"{"input":"original","instructions":"drop"}"#.to_vec();
    let (_, pending) = h.begin(local(), Bytes::copy_from_slice(&body)).unwrap();
    body.fill(b'0');
    pending.unwrap().save(
        serde_json::from_str(r#"{"id":"a","output":[{"n":1.50}]}"#).unwrap(),
        None,
        BTreeMap::new(),
    );
    let next = Bytes::from_static(
        br#"{"input":[],"previous_response_id":"a","store":false,"unknown":1.00}"#,
    );
    let (full, no_save) = h.begin("::1".parse().unwrap(), next.clone()).unwrap();
    assert!(no_save.is_none());
    let text = str::from_utf8(&full).unwrap();
    assert!(
        text.contains("original")
            && text.contains("1.50")
            && text.contains("1.00")
            && !text.contains("drop")
            && !text.contains("previous_response_id")
    );
    for ip in ["192.0.2.1", "192.0.2.2"] {
        assert_eq!(h.begin(ip.parse().unwrap(), next.clone()).unwrap().0, next);
    }
    assert_ne!(
        key("192.0.2.1".parse().unwrap(), "a"),
        key("192.0.2.2".parse().unwrap(), "a")
    );
}

#[test]
fn only_a_storing_route_with_the_same_key_and_item_count_gets_the_delta() {
    let h = History::default();
    let provider = |id: &str, token: &str, host: &str| {
        let v = json!({"providers":[{"id":id,"models":["m"],"responses":format!("https://{host}/v1"),"key":token}]});
        let config = GatewayConfig::parse(v.to_string().as_bytes()).unwrap();
        let p = &config.providers.providers[0];
        std::sync::Arc::new(Provider::selected(p, p.keys.first(), None).unwrap())
    };
    let p = provider("p", "first", "api.openai.com");
    let (_, pending) = h
        .begin(local(), Bytes::from_static(br#"{"input":"first"}"#))
        .unwrap();
    pending.unwrap().save(
        serde_json::from_str(r#"{"id":"a","output":[{}]}"#).unwrap(),
        Route::of(&p),
        BTreeMap::new(),
    );
    let (full, pending) = h
        .begin(
            local(),
            Bytes::from_static(br#"{"input":[1.50,2],"previous_response_id":"a"}"#),
        )
        .unwrap();
    let pending = pending.unwrap();
    let raw = pending.delta(&p, &full).unwrap();
    let value: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(value, json!({"previous_response_id":"a","input":[1.5,2]}));
    assert!(str::from_utf8(&raw).unwrap().contains("1.50"));
    for other in [
        provider("q", "first", "api.openai.com"),
        provider("p", "second", "api.openai.com"),
        provider("p", "first", "unrelated.invalid"),
        provider("p", "first", "east.openai.azure.com"),
        provider("p", "first", "api.openai.com:8443"),
        provider("p", "first", "api.openai.com/deployment"),
    ] {
        assert!(pending.delta(&other, &full).is_none());
    }
    assert_eq!(
        pending
            .delta(&provider("p", "first", "API.OPENAI.COM:443"), &full)
            .unwrap(),
        raw
    );
    assert!(pending.delta(&p, br#"{"input":[1,2,3]}"#).is_none());
    assert!(
        pending
            .delta(&p, br#"{"input":[1,2,3,4],"store":false}"#)
            .is_none()
    );
    use moepie_protocol::quirks::stores_responses;
    for host in [
        "a.openai.azure.com",
        "a.cognitiveservices.azure.com",
        "a.services.ai.azure.com",
    ] {
        assert!(stores_responses(host, "/", None));
    }
    assert!(!stores_responses("notopenai.azure.com", "/", None));
    assert!(!stores_responses(
        "relay.example",
        "/",
        Some("notopenai.azure.com")
    ));
    assert!(stores_responses(
        "ark.cn-beijing.volces.com",
        "/api/v3/responses",
        None
    ));
    assert!(!stores_responses(
        "ark.cn-beijing.volces.com",
        "/v1/responses",
        None
    ));
}

#[test]
fn capture_orders_done_items_and_rejects_a_failed_or_oversized_reply() {
    let history = History::default();
    let start = |remaining| {
        Some(Capture {
            pending: history
                .begin(local(), Bytes::from_static(br#"{"input":[]}"#))
                .unwrap()
                .1
                .unwrap(),
            route: None,
            remaining,
            events: Events::default(),
            done: BTreeMap::new(),
        })
    };
    let raw = "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":\"二\"}\r\n\r\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":1}\n\nevent: response.incomplete\ndata: {\"response\":{\"id\":\"a\",\"output\":[]}}\n\n";
    for kind in ["response.failed", "response.cancelled", "error"] {
        let mut aborted = start(REPLY_MAX);
        Capture::observe(
            &mut aborted,
            format!("data: {{\"type\":\"{kind}\"}}\n\n").as_bytes(),
            true,
        );
        Capture::observe(&mut aborted,b"data: {\"type\":\"response.completed\",\"response\":{\"id\":\"late\",\"output\":[]}}\n\n",true);
        assert!(history.0.lock().unwrap().entries.is_empty(), "{kind}");
    }
    let mut short = start(raw.len() - 1);
    Capture::observe(&mut short, raw.as_bytes(), true);
    Capture::observe(
        &mut start(REPLY_MAX),
        br#"{"id":"a","status":"failed"}"#,
        false,
    );
    assert!(history.0.lock().unwrap().entries.is_empty());
    let mut keep = start(raw.len());
    for b in raw.as_bytes().chunks(1) {
        Capture::observe(&mut keep, b, true);
    }
    let mut s = history.0.lock().unwrap();
    assert_eq!(
        s.get(&key(local(), "a"), Instant::now()).unwrap().0[0].bytes(),
        "1,\"二\""
    );
}
