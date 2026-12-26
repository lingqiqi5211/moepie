use super::{HeaderMap, Value, json};
use moepie_core::catalog::Entry;
use moepie_gateway::codex::{compact::Buffered, models::*};
fn own() -> Vec<Value> {
    vec![
        json!({"slug":"a","priority":9,"max_context_window":32,"extra":{"name":"yes"}}),
        json!({"slug":"b","priority":2}),
        json!({"slug":"old","visibility":"hide","priority":1}),
        json!({"slug":"disabled","visibility":"hide"}),
    ]
}
fn ids(list: &[Value]) -> Vec<&str> {
    list.iter()
        .map(|v| v["slug"].as_str().unwrap_or("?"))
        .collect()
}
#[test]
fn picks_and_order() {
    let listed = [
        json!({"slug":"group/m","priority":-1}),
        json!({"slug":"p/2"}),
    ];
    let mut o = Options::default();
    assert_eq!(
        ids(&o.merge(own(), &listed)),
        ["b", "a", "group/m", "p/2", "old", "disabled"]
    );
    o.picked = Some(["a".into()].into());
    o.off.insert("disabled".into());
    o.windows.insert("a".into(), (64, 0));
    let mut native = own();
    native.push(json!({"unknown":1}));
    let list = o.merge(native, &listed);
    assert_eq!(ids(&list), ["?", "a", "group/m", "p/2", "old"]);
    assert_eq!(
        list[1],
        json!({"slug":"a","extra":{"name":"yes"},"priority":2,"max_context_window":64,"context_window":64})
    );
    o.windows.insert("a".into(), (48, 100));
    o.order = Some([("p/2".into(), 0), ("old".into(), 1)].into());
    let list = o.merge(own(), &listed);
    assert_eq!(ids(&list), ["p/2", "a", "group/m", "old"]);
    assert_eq!(list[1]["max_context_window"], 100);
    o.own_only = true;
    o.windows.insert("a".into(), (0, 2));
    let list = o.merge(own(), &listed);
    assert_eq!(ids(&list), ["a", "old"]);
    assert_eq!(list[0]["max_context_window"], 32);
    assert!(list[0].get("context_window").is_none());
}
#[test]
fn first_hundred() {
    let items = |n| {
        (0..n)
            .map(|i| json!({"slug":format!("m{i}")}))
            .collect::<Vec<_>>()
    };
    let mut o = Options {
        used: vec!["codex/m102".into(), "m101".into()],
        ..Default::default()
    };
    let native = vec![
        json!({"slug":"own","priority":500}),
        json!({"slug":"secret","visibility":"hide"}),
    ];
    let list = o.merge(native, &items(103));
    assert_eq!(
        &ids(&list)[96..],
        [
            "m96", "m101", "m102", "own", "m97", "m98", "m99", "m100", "secret"
        ]
    );
    assert_eq!(list[99]["priority"], 100);
    let all = items(110);
    let list = o.merge(all.clone(), &[]);
    assert_eq!(ids(&list), ids(&all));
    o.used = (0..110).rev().map(|i| format!("m{i}")).collect();
    assert_eq!(ids(&o.merge(vec![], &all))[0], "m10");
    let mut big = items(102);
    big.push(json!({"slug":"codex/last"}));
    let output = catalog(big, &[]);
    let v: Value = serde_json::from_slice(&output.body).unwrap();
    assert_eq!(v["models"][99]["slug"], "codex/last");
    let output = catalog(
        vec![
            json!({"slug":"a"}),
            json!({"slug":"b","description":"x".repeat(1<<20)}),
            json!({"slug":"c"}),
        ],
        &[],
    );
    assert_eq!(output.headers["x-magpie-left-out"], "1");
    assert_eq!(
        output.body,
        b"{\"models\":[{\"priority\":1,\"slug\":\"a\"},{\"priority\":3,\"slug\":\"c\"}]}\n"
    );
}
#[test]
fn denial_cache_and_tag() {
    let mut o = Options {
        tag: "abc".into(),
        ..Default::default()
    };
    let upstream = |code, v: Value| {
        let mut h = HeaderMap::new();
        h.insert("etag", "W/\"server\"".parse().unwrap());
        Buffered {
            status: axum::http::StatusCode::from_u16(code).unwrap(),
            headers: h,
            body: v.to_string().into_bytes(),
        }
    };
    let error = json!({"error":{"code":"access_denied","message":"no permission","type":"permission_error"}});
    let revoked = json!({"error":{"code":"token_revoked","message":"The token has been revoked"}});
    for (code, body) in [(401, &error), (403, &error), (403, &revoked)] {
        let denied = o.reply(Some(upstream(code, body.clone())), own(), &[]);
        assert_eq!(denied.status.as_u16(), code);
        assert_eq!(denied.body, body.to_string().as_bytes());
    }
    for (code, v) in [
        (401, revoked),
        (502, json!({"models":[]})),
        (200, json!({"models":null})),
    ] {
        let fallback = o.reply(Some(upstream(code, v)), own(), &[]);
        assert_eq!(fallback.headers["etag"], "+magpie-abc");
        assert_eq!(
            serde_json::from_slice::<Value>(&fallback.body).unwrap()["models"][0]["slug"],
            "b"
        );
    }
    let ok = o.reply(Some(upstream(200, json!({"models":[]}))), own(), &[]);
    assert_eq!(ok.headers["etag"], "W/\"server+magpie-abc\"");
    assert_eq!(ok.body, br#"{"models":[]}"#);
    assert_eq!(o.tagged("\""), "\"+magpie-abc");
    o.used = vec!["z".into(), "a".into()];
    let tag = o.tagged("u");
    assert_eq!(tag.len(), 25);
    o.used.reverse();
    let mut h = HeaderMap::new();
    h.insert("x-models-etag", "u".parse().unwrap());
    o.tag_headers(&mut h);
    assert_eq!(h["x-models-etag"], tag);
    h.insert("x-models-etag", "".parse().unwrap());
    o.tag_headers(&mut h);
    assert_eq!(h["x-models-etag"], "");
    o.own_only = true;
    assert_eq!(o.tagged("u"), "u+magpie-abc");
}
#[test]
fn denial_keeps_only_content_type() {
    for code in [401, 403] {
        let mut headers = HeaderMap::new();
        for (k, v) in [
            ("connection", "close"),
            ("transfer-encoding", "chunked"),
            ("set-cookie", "old"),
            ("content-length", "42"),
            ("content-encoding", "gzip"),
            ("content-type", "application/problem+json"),
        ] {
            headers.insert(k, v.parse().unwrap());
        }
        let body = br#"{ "error":{"code":"access_denied","message":"no permission"} }"#;
        let deny = |headers| {
            Options::default().reply(
                Some(Buffered {
                    status: axum::http::StatusCode::from_u16(code).unwrap(),
                    headers,
                    body: body.to_vec(),
                }),
                own(),
                &[],
            )
        };
        let denied = deny(headers.clone());
        assert_eq!(denied.status.as_u16(), code);
        assert_eq!(denied.body, body);
        assert_eq!(denied.headers["content-type"], "application/problem+json");
        assert_eq!(denied.headers.len(), 1);
        headers.remove("content-type");
        let missing = deny(headers);
        assert_eq!(missing.status.as_u16(), code);
        assert_eq!(missing.body, body);
        assert!(missing.headers.is_empty());
    }
}
#[test]
fn vendor_compaction_threshold() {
    let mut e = Entry {
        id: "p/m".into(),
        ..Default::default()
    };
    e.model.context = 1000;
    for raw in [json!({"auto_compact_token_limit":800}), json!({})] {
        e.model.codex = Some(serde_json::value::to_raw_value(&raw).unwrap());
        e.compact = 0;
        let row = listed(&e, "", "", &[], Window::Default(272));
        assert_eq!(
            listed(&e, "", "", &[], Window::Configured(310))["auto_compact_token_limit"],
            310
        );
        assert_eq!(
            row.get("auto_compact_token_limit"),
            raw.get("auto_compact_token_limit")
        );
        for cap in [1000, 1001] {
            let row = listed(&e, "", "", &[], Window::Configured(cap));
            assert_eq!(
                row.get("auto_compact_token_limit"),
                raw.get("auto_compact_token_limit")
            );
        }
        e.compact = 120;
        for window in [Window::Configured(272), Window::Default(272)] {
            assert_eq!(
                listed(&e, "", "", &[], window)["auto_compact_token_limit"],
                120
            );
        }
    }
}
#[test]
fn sparse_vendor() {
    let mut e = Entry {
        id: "p/m".into(),
        ..Default::default()
    };
    e.model.name = "Example".into();
    e.model.efforts = vec!["high".into()];
    e.model.codex = Some(
        serde_json::value::to_raw_value(&json!({"description":"","supported_reasoning_levels":[]}))
            .unwrap(),
    );
    let row = listed(&e, "fill", "", &[], Window::Default(0));
    assert_eq!(row["base_instructions"], "fill");
    assert_eq!(row["default_reasoning_level"], "high");
    assert_eq!(row["description"], "Example via magpie");
    assert!(row.get("input_modalities").is_none());
}
#[test]
fn escaped_tag() {
    let o = Options {
        tag: "t".into(),
        used: vec!["x<y&z".into()],
        ..Default::default()
    };
    assert_eq!(o.tagged(""), "+magpie-t.8d661d69fba0");
}
#[test]
fn metadata() {
    let mut e = Entry {
        id: "deepseek/DEEPSEEK-v4".into(),
        images: true,
        ..Default::default()
    };
    e.model.name = "Demo".into();
    e.model.context = 200;
    e.model.efforts = vec!["low".into(), "medium".into()];
    let row = listed(&e, "prompt", "high", &[], Window::Default(120));
    assert_eq!(row["supports_reasoning_summaries"], true);
    assert_eq!(row["auto_compact_token_limit"], 120);
    assert_eq!(row["default_reasoning_level"], "medium");
    assert_eq!(row["supports_image_detail_original"], true);
    assert_eq!(row["input_modalities"], json!(["text", "image"]));
    assert_eq!(row["shell_type"], "shell_command");
    e.compact = 210;
    e.images = false;
    for (id, shell, text) in [
        ("group/deepseek-v5", false, false),
        ("auto/deepseek-chat", true, false),
        ("p/deepseek-v10", true, true),
        ("deepseek/deepseek-v3", false, true),
        ("p/m", false, true),
    ] {
        e.id = id.into();
        let row = listed(&e, "", "", &[], Window::Default(100));
        assert_eq!(row["shell_type"] == "shell_command", shell);
        assert_eq!(
            row["description"].as_str().unwrap().contains("text only"),
            text
        );
        assert!(row.get("auto_compact_token_limit").is_none());
        assert!(row.get("supports_image_detail_original").is_none());
    }
    e.model.codex=Some(serde_json::value::to_raw_value(&json!({"base_instructions":"own","upgrade":{},"availability_nux":{},"description":" test ","input_modalities":["image","text"],"supported_reasoning_levels":[{"effort":"low","description":"fast"}],"default_reasoning_level":"high"})).unwrap());
    let row = listed(&e, "prompt", "low", &[], Window::Default(0));
    assert_eq!(row["description"], "test via magpie");
    assert_eq!(row["base_instructions"], "own");
    assert!(row.get("upgrade").is_none() && row.get("availability_nux").is_none());
    assert_eq!(row["input_modalities"], json!(["text"]));
    assert_eq!(
        row["supported_reasoning_levels"],
        json!([{"effort":"low","description":"fast"},{"effort":"medium"}])
    );
    assert_eq!(row["default_reasoning_level"], "low");
    e.model.efforts.pop();
    e.images = true;
    let row = listed(&e, "prompt", "", &[], Window::Default(0));
    assert_eq!(row["default_reasoning_level"], "high");
    assert_eq!(row["input_modalities"], json!(["image", "text"]));
    e.id = "codex/a".into();
    assert_eq!(
        listed(&e, "", "", &[], Window::Default(0))["description"],
        " test "
    );
}
