use jiff::Timestamp;
use moepie_core::providers::{
    Conversation, Endpoints, Protocol, ProviderError, ProviderInput, ProviderSet, ProviderSettings,
    split_keys,
};
use serde_json::{Value, json};

fn now() -> Timestamp {
    "2026-12-01T01:02:03Z".parse().unwrap()
}

fn relay() -> ProviderSettings {
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    p.add_key("sample-a", Some("Personal".into())).unwrap();
    p
}

fn parse(p: &ProviderSettings) -> Result<ProviderSettings, ProviderError> {
    let bytes = serde_json::to_vec(&json!({"version":1,"providers":[p]})).unwrap();
    Ok(ProviderSet::parse(&bytes)?.providers.remove(0))
}

#[test]
fn protocol_uses_the_persisted_name() {
    let protocol: Protocol = moepie_protocol::Protocol::Messages;
    assert_eq!(serde_json::to_string(&protocol).unwrap(), r#""anthropic""#);
    assert_eq!(
        serde_json::from_str::<Protocol>(r#""anthropic""#).unwrap(),
        protocol
    );
    assert!(serde_json::from_str::<Protocol>(r#""messages""#).is_err());
}

#[test]
fn f2_edits_keep_private_fields_and_only_explicit_keys_replace() {
    let mut p = relay();
    let first = p.keys[0].id.clone();
    let team = p.add_key("sample-b", Some("Team".into())).unwrap();
    p.headers.insert("X-Token".into(), "private-header".into());
    p.proxy = Some("https://user:private-proxy@proxy.invalid".into());
    p.routing = serde_json::from_str(r#"{"fallback":["next"]}"#).unwrap();
    p.accounts = serde_json::from_str(r#"{"secretAccessKey":"private-access"}"#).unwrap();
    p.extra_body = serde_json::from_str(r#"{"private-field":"private-body"}"#).unwrap();
    let mut form = json!({"name":"Relay","enabled":false,"models":["owner/m"],"endpoints":{"chat":"https://relay.invalid/v1"},"options":{"firstTokenSeconds":12,"patienceSeconds":-1}});
    for keys in [
        None,
        Some(Value::Null),
        Some(json!(["sample-b", "sample-a"])),
    ] {
        if let Some(keys) = keys {
            form["keys"] = keys;
        }
        p.apply(serde_json::from_value(form.clone()).unwrap())
            .unwrap();
        assert_eq!(p.keys.len(), 2);
        assert!(
            p.keys
                .iter()
                .any(|k| k.id == first && k.label.as_deref() == Some("Personal"))
        );
    }
    assert_eq!(p.keys[0].id, team);
    assert_eq!(p.keys[0].label.as_deref(), Some("Team"));
    let view = serde_json::to_value(p.view(now())).unwrap();
    assert_eq!(
        view["credentials"],
        json!([{"id":team,"label":"Team"},{"id":first,"label":"Personal"}])
    );
    assert_eq!(view["options"]["firstTokenSeconds"], 12);
    assert_eq!(view["enabled"], false);
    assert_eq!(view["ready"], true);
    let public = view.to_string();
    for token in [
        "sample-",
        "private-",
        "proxy",
        "headers",
        "keys",
        "extraBody",
        "generation",
        "fallback",
    ] {
        assert!(!public.contains(token));
    }
    form["keys"] = json!(["sample-b", "sample-b"]);
    assert_eq!(
        p.apply(serde_json::from_value(form.clone()).unwrap())
            .unwrap_err()
            .kind(),
        &ProviderError::Key
    );
    assert_eq!(p.revision(), view["revision"]);
    form["keys"] = json!([]);
    p.apply(serde_json::from_value(form.clone()).unwrap())
        .unwrap();
    assert!(p.keys.is_empty() && !p.ready(now()));
    assert_eq!(p.headers["X-Token"], "private-header");
    assert!(p.proxy.unwrap().contains("private-proxy"));
    assert_eq!(p.routing["fallback"].get(), r#"["next"]"#);
    assert_eq!(p.accounts["secretAccessKey"].get(), r#""private-access""#);
    form["options"]["secret"] = json!("private");
    assert!(serde_json::from_value::<ProviderInput>(form).is_err());
}

#[test]
fn promote_stop_and_remove_preserve_labels_and_last_enabled() {
    let mut p = relay();
    let a = p.keys[0].id.clone();
    let b = p.add_key("sample-b", Some("Team".into())).unwrap();
    assert!(p.add_key("sample-b", None).is_err());
    p.key_mut(&a).unwrap().label = Some("New".into());
    p.use_key(&b).unwrap();
    assert_eq!(p.keys[0].label.as_deref(), Some("Team"));
    assert_eq!(p.keys[1].label.as_deref(), Some("New"));
    p.set_key_enabled(&b, false, now()).unwrap();
    assert_eq!(p.keys[0].id, a);
    assert_eq!(p.enabled_keys(now()).count(), 1);
    assert_eq!(
        p.set_key_enabled(&a, false, now()),
        Err(ProviderError::LastKey)
    );
    assert_eq!(p.remove_keys(&[&a], now()), Err(ProviderError::LastKey));
    p.set_key_enabled(&b, true, now()).unwrap();
    p.remove_keys(&[&a], now()).unwrap();
    assert_eq!(p.keys.len(), 1);
    assert_eq!(p.keys[0].id, b);
}

#[test]
fn timed_stops_wake_at_the_deadline_and_manual_changes_cancel_them() {
    let mut p = relay();
    let a = p.keys[0].id.clone();
    let b = p.add_key("sample-b", None).unwrap();
    let c = p.add_key("sample-c", None).unwrap();
    let later: Timestamp = "2026-12-01T02:02:03Z".parse().unwrap();
    let end: Timestamp = "2026-12-01T03:02:03Z".parse().unwrap();
    p.pause_key(&b, later, now()).unwrap();
    p.pause_key(&a, end, now()).unwrap();
    assert_eq!(p.keys[0].id, c);
    assert_eq!(p.pause_key(&c, end, now()), Err(ProviderError::LastKey));
    assert_eq!(p.enabled_keys(now()).count(), 1);
    assert_eq!(p.enabled_keys(later).count(), 2);
    assert_eq!(p.enabled_keys(end).count(), 3);
    assert!(p.wake_keys(later));
    assert!(!p.wake_keys(later));
    assert!(p.key_mut(&b).unwrap().off_until.is_none());
    p.set_key_enabled(&a, false, later).unwrap();
    assert_eq!(p.enabled_keys(end).count(), 2);
    p.pause_key(&a, now(), end).unwrap();
    assert!(p.key_mut(&a).unwrap().enabled);
    p.set_key_enabled(&b, false, now()).unwrap();
    p.key_mut(&b).unwrap().off_until = Some("not a date".into());
    assert_eq!(parse(&p).unwrap().enabled_keys(now()).count(), 3);
}

#[test]
fn rotated_credentials_keep_their_id_position_and_restrictions() {
    let mut p = relay();
    let a = p.keys[0].id.clone();
    p.proxy = Some("localhost:9000".into());
    p.keys[0].weight = 2;
    let b = p.add_key("sample-b", Some("Team".into())).unwrap();
    let key = p.key_mut(&b).unwrap();
    key.protocol = Some(Protocol::Messages);
    key.weight = 3;
    key.models = Some(vec!["m".into()]);
    key.proxy = Some("direct".into());
    key.max_concurrency = Some(4);
    p.set_key_enabled(&b, false, now()).unwrap();
    let old = p.revision();
    p.replace_key(&b, "  rotated-b\n").unwrap();
    assert_ne!(p.revision(), old);
    p.replace_key(&a, "rotated-a").unwrap();
    let mut p = parse(&p).unwrap();
    assert_eq!(p.keys[0].id, a);
    assert_eq!(p.keys[0].weight, 2);
    assert_eq!(p.proxy_for(&p.keys[0]), Some("localhost:9000"));
    let key = &p.keys[1];
    assert_eq!(key.id, b);
    assert_eq!(key.secret(), "rotated-b");
    assert_eq!(key.label.as_deref(), Some("Team"));
    assert_eq!(key.models.as_ref().unwrap(), &["m"]);
    assert_eq!(key.max_concurrency, Some(4));
    assert_eq!(p.proxy_for(key), Some("direct"));
    assert_eq!(key.effective_weight(), 3);
    assert_eq!(key.protocol, Some(Protocol::Messages));
    assert!(!key.enabled);
    let same = p.revision();
    for (id, value) in [(&b[..], "rotated-a"), (&a, "  "), ("missing", "new")] {
        assert!(p.replace_key(id, value).is_err());
    }
    p.replace_key(&a, "rotated-a").unwrap();
    assert_eq!(p.revision(), same);
}

#[test]
fn bulk_changes_are_ordered_deduplicated_and_atomic() {
    assert_eq!(
        split_keys("a\nb, c;\t\"d\"\r\n a e，f　'g'；`h`"),
        ["a", "b", "c", "d", "e", "f", "g", "h"]
    );
    assert!(split_keys(" , \n").is_empty());
    let mut p = relay();
    assert_eq!(
        p.add_keys(&["sample-a", "b", "b", "c"], None).unwrap(),
        (2, 2)
    );
    assert_eq!(
        p.add_keys(&["c", "d", "e"], Some(Protocol::Chat)).unwrap(),
        (2, 1)
    );
    assert_eq!(p.keys[3].protocol, Some(Protocol::Chat));
    assert_eq!(p.keys[2].effective_weight(), 1);
    assert!(p.add_keys(&[], None).is_err());
    assert!(p.add_keys(&["c", "e"], None).is_err());
    assert!(p.add_keys(&["f", ""], None).is_err());
    let ids: Vec<_> = p.keys.iter().map(|k| k.id.clone()).collect();
    p.set_key_enabled(&ids[1], false, now()).unwrap();
    p.set_key_enabled(&ids[4], false, now()).unwrap();
    assert_eq!(p.remove_keys(&[&ids[0], &ids[1], "missing"], now()), Ok(2));
    assert_eq!(
        p.keys.iter().map(|k| k.secret()).collect::<Vec<_>>(),
        ["c", "d", "e"]
    );
    assert!(p.remove_keys(&[&ids[2], &ids[3]], now()).is_err());
    assert!(p.remove_keys(&["none"], now()).is_err());
    assert_eq!(p.remove_keys(&[&ids[4]], now()), Ok(1));
    assert_eq!(p.keys.len(), 2);
    let batch: Vec<_> = (0..1000).map(|i| format!("example-{i}")).collect();
    let repeated: Vec<_> = batch
        .iter()
        .cycle()
        .take(2000)
        .map(String::as_str)
        .collect();
    assert_eq!(p.add_keys(&repeated, None), Ok((1000, 1000)));
    assert_eq!(p.enabled_keys(now()).count(), 1002);
}

#[test]
fn plans_select_endpoints_keep_the_mirror_and_narrow_protocols() {
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    let a = p.add_key("a", None).unwrap();
    let b = p.add_key("b", None).unwrap();
    let c = p.add_key("c", None).unwrap();
    p.set_key_plan(&a, Some("coding")).unwrap();
    assert!(p.keys[0].plan.is_none());
    assert!(!p.plans_mixed(now()));
    assert!(
        serde_json::to_value(&p.keys[0])
            .unwrap()
            .get("plan")
            .is_none()
    );
    p.set_key_plan(&b, Some("api")).unwrap();
    assert!(p.plans_mixed(now()));
    p.set_key_enabled(&b, false, now()).unwrap();
    assert!(!p.plans_mixed(now()));
    p.set_key_enabled(&b, true, now()).unwrap();
    p.set_key_plan(&c, Some("agent")).unwrap();
    assert!(p.set_key_plan(&b, Some("unknown")).is_err());
    for (i, path) in ["/api/coding/v3", "/api/v3", "/api/plan/v3"]
        .iter()
        .enumerate()
    {
        let urls = p.endpoints_for(&p.keys[i]);
        assert_eq!(urls.chat, urls.responses);
        assert_eq!(
            urls.chat.unwrap(),
            format!("https://ark.cn-beijing.volces.com{path}")
        );
        assert_eq!(urls.anthropic.is_some(), i != 1);
    }
    p.endpoints.chat = Some("http://127.0.0.1:9001/api/coding/v3".into());
    p.endpoints.responses = p.endpoints.chat.clone();
    p.endpoints.anthropic = Some("http://127.0.0.1:9001/api/coding".into());
    assert_eq!(
        p.endpoints_for(&p.keys[2]).chat.as_deref(),
        Some("http://127.0.0.1:9001/api/plan/v3")
    );
    p.keys[2].protocol = Some(Protocol::Messages);
    p.use_key(&c).unwrap();
    let custom = p.endpoints_for(&p.keys[0]);
    assert_eq!(
        custom.anthropic.as_deref(),
        Some("http://127.0.0.1:9001/api/plan")
    );
    assert!(custom.chat.is_none() && custom.responses.is_none());
    p.keys[1].plan = Some("retired".into());
    assert!(p.endpoints_for(&p.keys[1]) == p.endpoints);
    p.preset = Some("qwen".into());
    assert!(p.set_key_plan(&a, Some("api")).is_err());
    assert!(p.endpoints_for(&p.keys[2]) == p.endpoints);
}

fn plan_at(preset: &str, base: &str, plan: &str) -> Endpoints {
    let mut p = ProviderSettings::from_preset(preset, None).unwrap();
    p.endpoints.chat = Some(base.to_owned());
    let key = p.add_key("example-plan", None).unwrap();
    p.set_key_plan(&key, Some(plan)).unwrap();
    let p = parse(&p).unwrap();
    p.endpoints_for(&p.keys[0])
}

#[test]
fn mirror_root_has_no_trailing_slash() {
    let urls = plan_at("stepfun", "http://nas:1234/step_plan/v1", "api");
    assert_eq!(urls.chat.as_deref(), Some("http://nas:1234/v1"));
    assert_eq!(urls.anthropic.as_deref(), Some("http://nas:1234"));
}

#[test]
fn unknown_paths_distinguish_official_regions_from_custom_mirrors() {
    for (base, expected) in [
        (
            "https://api.siliconflow.cn/v1/custom",
            "https://api.siliconflow.com/v1",
        ),
        (
            "https://api.siliconflow.cn:8443/custom",
            "https://api.siliconflow.cn:8443/v1",
        ),
        ("https://mirror.invalid/custom", "https://mirror.invalid/v1"),
    ] {
        let urls = plan_at("siliconflow", base, "intl");
        assert_eq!(urls.chat.as_deref(), Some(expected), "{base}");
    }
}

#[test]
fn official_hosts_keep_the_selected_region_scheme() {
    let urls = plan_at("siliconflow", "http://API.siliconflow.cn/v1", "intl");
    assert_eq!(urls.chat.as_deref(), Some("https://api.siliconflow.com/v1"));
    let reverse = plan_at("siliconflow", "http://api.siliconflow.com/v1", "cn");
    assert_eq!(
        reverse.chat.as_deref(),
        Some("https://api.siliconflow.cn/v1")
    );
}

#[test]
fn provider_ids_cannot_shadow_reserved_names() {
    for id in ["magpie", "group"] {
        let mut p = relay();
        p.id = id.into();
        assert_eq!(parse(&p).err().unwrap().kind(), &ProviderError::Id, "{id}");
    }
}

#[test]
fn first_key_must_be_enabled_even_when_the_next_key_is_active() {
    let mut p = relay();
    p.add_key("sample-b", None).unwrap();
    p.keys[0].enabled = false;
    assert_eq!(parse(&p).err().unwrap().kind(), &ProviderError::Key);
    p.keys.swap(0, 1);
    assert!(parse(&p).is_ok());
}

#[test]
fn keyless_readiness_requires_every_host_to_be_local() {
    let mut p = ProviderSettings::new("mixed");
    p.endpoints.chat = Some("http://127.0.0.1:9123/v1".into());
    p.endpoints.responses = Some("https://relay.invalid/v1".into());
    assert!(!parse(&p).unwrap().ready(now()));
    p.endpoints.responses = Some("http://192.168.0.2/v1".into());
    assert!(parse(&p).unwrap().ready(now()));
    p.decide = Some("https://relay.invalid/v1".into());
    assert!(!parse(&p).unwrap().ready(now()));
}

#[test]
fn bases_and_readiness_distinguish_local_drafts_and_external_hosts() {
    let mut p = ProviderSettings::new("custom");
    p.endpoints = Endpoints {
        chat: Some("relay.invalid/v1/".into()),
        responses: Some("https://relay.invalid/v1".into()),
        anthropic: Some("https://relay.invalid/v1/messages/".into()),
        gemini: Some(
            "https://relay.invalid/proxy/v1beta/models/m:streamGenerateContent?alt=sse".into(),
        ),
    };
    let p = parse(&p).unwrap();
    assert!(!p.ready(now()));
    assert_eq!(p.endpoints.chat, p.endpoints.responses);
    assert_eq!(
        p.endpoints.anthropic.as_deref(),
        Some("https://relay.invalid")
    );
    assert_eq!(
        p.endpoints.get(Protocol::Gemini),
        Some("https://relay.invalid/proxy/v1beta")
    );
    for (host, ready) in [
        ("localhost", true),
        ("[::1]", true),
        ("192.168.2.1", true),
        ("100.127.0.1", true),
        ("100.128.0.1", false),
        ("169.254.1.1", true),
        ("foo.local", true),
        ("localhost.invalid", false),
        ("example.invalid", false),
    ] {
        let mut local = ProviderSettings::new("local");
        local.endpoints.gemini = Some(format!("http://{host}"));
        let local = parse(&local).unwrap();
        assert_eq!(local.ready(now()), ready, "{host}");
        assert!(local.endpoints.gemini.unwrap().ends_with("/v1beta"));
    }
    let mut vertex = ProviderSettings::from_preset("google-vertex", None).unwrap();
    assert!(!parse(&vertex).unwrap().ready(now()));
    vertex.add_key("sample", None).unwrap();
    assert!(parse(&vertex).is_err());
    let mut decision = ProviderSettings::from_preset("typesafe", None).unwrap();
    decision.base_api = Some("decide".into());
    assert_eq!(
        parse(&decision).unwrap().base_api.as_deref(),
        Some("decide")
    );
}

#[test]
fn extra_fields_expand_values_only_keep_precision_and_protect_the_conversation() {
    let mut p = ProviderSettings::from_preset("openrouter", None).unwrap();
    p.headers
        .insert(" HTTP-Referer ".into(), " https://example.invalid ".into());
    p.headers.insert(" ".into(), "discard".into());
    p.headers.insert(
        "X-Ids".into(),
        "${sessionId}:${threadId}:${subagentId}".into(),
    );
    p.extra_body = serde_json::from_str(r#"{"prompt_cache_key":"${sessionId}","!service_tier":"flex","metadata":{"${sessionId}":["s-${threadId}","${subagentId}",123456789012345678901234567890]}}"#).unwrap();
    let p = ProviderSet::parse(
        &serde_json::to_vec(&ProviderSet {
            version: 1,
            providers: vec![p],
        })
        .unwrap(),
    )
    .unwrap();
    let p = &p.providers[0];
    assert!(p.asks_thread());
    let ids = Conversation {
        session: "A\r\nB",
        thread: "${sessionId}",
        subagent: "worker\x7f",
    };
    let headers = p.request_headers(ids);
    assert_eq!(headers.len(), 2);
    assert_eq!(headers["HTTP-Referer"], "https://example.invalid");
    assert_eq!(headers["X-Ids"], "AB:${sessionId}:worker");
    let ids = Conversation {
        session: "S",
        thread: "T",
        subagent: "worker",
    };
    let out = p.with_extra_body(br#"{"model":"m","service_tier":"auto","prompt_cache_key":"mine","input":"a<b>&c","metadata":{"own":true}}"#, ids).unwrap();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["model"], "m");
    assert_eq!(v["service_tier"], "flex");
    assert_eq!(v["prompt_cache_key"], "mine");
    assert_eq!(v["metadata"], json!({"own":true}));
    assert!(std::str::from_utf8(&out).unwrap().contains("a<b>&c"));
    let out = p
        .with_extra_body(
            b"{}",
            Conversation {
                session: "S",
                ..Default::default()
            },
        )
        .unwrap();
    let s = std::str::from_utf8(&out).unwrap();
    assert!(s.contains(r#""${sessionId}":["s-S","",123456789012345678901234567890]"#));
    assert!(s.contains(r#""prompt_cache_key":"S""#));
    for bytes in ["", "[1]", "not json", "{"] {
        assert_eq!(
            p.with_extra_body(bytes.as_bytes(), ids).unwrap().as_ref(),
            bytes.as_bytes()
        );
    }
    let mut p = p.clone();
    let untouched = br#"{"b":1, "a":2}"#;
    p.account_only = true;
    assert_eq!(
        p.with_extra_body(untouched, ids).unwrap().as_ref(),
        untouched
    );
    p.account_only = false;
    p.extra_body.clear();
    assert_eq!(
        p.with_extra_body(untouched, ids).unwrap().as_ref(),
        untouched
    );
    p.headers.clear();
    p.headers.insert("X-S".into(), "${sessionId}".into());
    assert!(!p.asks_thread());
    p.extra_body = serde_json::from_str(
        r#"{"metadata":{"s":"${sessionId}","t":"${threadId}","worker":"${subagentId}"}}"#,
    )
    .unwrap();
    assert!(p.asks_thread());
    let value: Value = serde_json::from_slice(&p.with_extra_body(b"{}", ids).unwrap()).unwrap();
    assert_eq!(
        value["metadata"],
        json!({"s":"S","t":"T","worker":"worker"})
    );
    reject_reserved_and_duplicate_fields(p);
}

fn reject_reserved_and_duplicate_fields(mut p: ProviderSettings) {
    for name in [
        "model",
        "stream",
        "messages",
        "input",
        "contents",
        "system",
        "systemInstruction",
        "system_instruction",
        "instructions",
        "tools",
        "",
    ] {
        p.extra_body = serde_json::from_value(json!({format!("!{name}"): 1})).unwrap();
        assert_eq!(parse(&p).err().unwrap().kind(), &ProviderError::ExtraBody);
    }
    p.extra_body = serde_json::from_str(r#"{"tier":1," !tier ":2}"#).unwrap();
    assert_eq!(parse(&p).err().unwrap().kind(), &ProviderError::ExtraBody);
}
