use super::*;
use moepie_gateway::{
    code_assist::{self as google, Login, Variant},
    vertex,
};
use moepie_protocol::{Protocol, request};
fn input(text: &str) -> moepie_protocol::ir::Request {
    let v = json!({"contents":[{"role":"user","parts":[{"text":text}]}]});
    request::for_upstream(Protocol::Gemini, Protocol::Gemini, v.to_string().as_bytes()).unwrap()
}
#[test]
fn google_requests() {
    let mut l = Login {
        id: "one",
        token: "example",
        user_agent: "client",
        project: "demo",
        unified: false,
    };
    let v = Variant {
        nonce: "abc",
        sent: "gemini-3-flash",
        wire: "wire",
        tier: Some("low"),
        prompt_as_written: false,
    };
    let build = |who: &str, l: &Login<'_>| google::prepare(&candidate(who), l, &v, input("hi"));
    let r = build("gemini", &l).unwrap();
    assert_eq!(
        r.url().as_str(),
        "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse"
    );
    assert_eq!(r.headers()["authorization"], "Bearer example");
    assert_eq!(r.headers()["user-agent"], "client");
    assert_eq!(r.headers()["content-type"], "application/json");
    assert_eq!(r.headers().len(), 3);
    let b: Value = serde_json::from_slice(bytes(&r)).unwrap();
    assert_eq!(b["request"]["contents"][0]["parts"][0]["text"], "hi");
    assert_eq!(b["project"], "demo");
    assert_eq!(b["model"], "wire");
    assert_eq!(b["user_prompt_id"], "abc");
    l.project = "";
    let r = build("antigravity", &l).unwrap();
    assert_eq!(
        r.url().as_str(),
        "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse"
    );
    let b: Value = serde_json::from_slice(bytes(&r)).unwrap();
    assert_eq!(b["requestId"], "agent-abc");
    assert_eq!(b["requestType"], "agent");
    assert_eq!(b["userAgent"], "antigravity");
    assert!(b.get("project").is_none());
    assert_eq!(b["request"]["sessionId"], "-1099796703622425494");
    l.unified = true;
    let r = build("antigravity", &l).unwrap();
    assert_eq!(
        r.url().as_str(),
        "https://aicode.googleapis.com/v1beta:streamGenerateContent?alt=sse"
    );
    let b: Value = serde_json::from_slice(bytes(&r)).unwrap();
    assert_eq!(b["aicode"]["experience"], "wire");
    assert!(b.get("request").is_none());
    assert!(build("gemini", &l).is_err());
    assert!(build("codex", &l).is_err());
}
#[test]
fn reply_adapter() {
    let data = json!({"response":{"modelVersion":"served","candidates":[{"content":{"role":"model","parts":[{"text":"answer"}]},"finishReason":"STOP"}]}});
    let mut r = google::Reply::new(Protocol::Chat, "alias", false, "id", 42);
    let b: Value = serde_json::from_slice(&r.whole(data.to_string().as_bytes()).unwrap()).unwrap();
    assert_eq!(b["choices"][0]["message"]["content"], "answer");
    assert_eq!(b["model"], "alias");
    let mut relay = google::Reply::new(Protocol::Gemini, "", false, "id", 42);
    let raw = relay.whole(data.to_string().as_bytes()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&raw).unwrap()["modelVersion"],
        "served"
    );
    assert_eq!(r.decoder.model(), Some("served"));
    let mut r = google::Reply::new(Protocol::Chat, "alias", true, "id", 42);
    let mut out = Vec::new();
    for chunk in format!("data: {data}\n\n").as_bytes().chunks(3) {
        r.read(Some(chunk), &mut out).unwrap();
    }
    r.read(None, &mut out).unwrap();
    let s = String::from_utf8(out).unwrap();
    assert!(s.contains("answer") && s.contains("[DONE]"));
    let mut r = google::Reply::new(Protocol::Chat, "alias", true, "id", 42);
    assert!(
        r.read(
            Some(b"data: {\"error\":{\"code\":403,\"message\":\"forbidden\"}}\n\n"),
            &mut vec![]
        )
        .is_err()
    );
}
#[test]
fn vertex_paths() {
    let mut c = candidate("");
    let mut p = ProviderSettings::from_preset("google-vertex", None).unwrap();
    p.discovery.insert(
        "vertex".into(),
        serde_json::value::to_raw_value(&json!({"project":"demo-42"})).unwrap(),
    );
    p.headers.insert("x-goog-api-key".into(), "other".into());
    p.headers.insert("custom".into(), "ok".into());
    c.provider = Arc::new(p);
    let mut outside = reqwest::Request::new(Method::POST,"https://aiplatform.googleapis.com/v1/projects/other/locations/global/endpoints/openapi/chat/completions".parse().unwrap());
    assert!(matches!(
        moepie_core::providers::vertex::VertexClient::prepare(
            &c.provider,
            &mut outside,
            Default::default()
        ),
        Err(moepie_core::providers::vertex::VertexError::Address)
    ));
    assert!(outside.headers().is_empty());
    let send = |c: &Candidate, model: &str| {
        vertex::prepare(
            c,
            "example",
            vertex::Input {
                model,
                path: "",
                stream: false,
                ids: Default::default(),
            },
            b"{}".to_vec(),
        )
    };
    let (_, mut raw) = send(&c, "gemini").unwrap();
    raw.url_mut().set_path("/v1/projects/demo-42/locations/global/publishers/google/models/gemini%2fother:generateContent");
    assert!(
        raw.url()
            .path()
            .ends_with("/gemini%2fother:generateContent")
    );
    assert!(matches!(
        moepie_core::providers::vertex::VertexClient::prepare(
            &c.provider,
            &mut raw,
            Default::default()
        ),
        Err(moepie_core::providers::vertex::VertexError::Address)
    ));
    assert!(matches!(send(&c, "gemini%2fother"), Err(Error::Address)));
    let mut bad = candidate("");
    bad.provider = c.provider.clone();
    Arc::make_mut(&mut bad.provider)
        .headers
        .insert("bad key".into(), "bad".into());
    assert!(matches!(send(&bad, "gemini"), Err(Error::Header)));
    for (model, wire, path) in [
        (
            "gemini-3-flash",
            Protocol::Gemini,
            "/publishers/google/models/gemini-3-flash:streamGenerateContent?alt=sse",
        ),
        (
            "claude-sonnet-4-5@20250929",
            Protocol::Messages,
            "/publishers/anthropic/models/claude-sonnet-4-5@20250929:streamRawPredict",
        ),
        (
            "team/m",
            Protocol::Chat,
            "/endpoints/openapi/chat/completions",
        ),
    ] {
        let b = if wire == Protocol::Gemini {
            vertex::gemini(input("hi"), model, &[])
        } else {
            json!({"model":model,"stream":true})
                .to_string()
                .into_bytes()
        };
        let (protocol, r) = vertex::prepare(
            &c,
            "example",
            vertex::Input {
                model,
                path: "",
                stream: true,
                ids: Default::default(),
            },
            b,
        )
        .unwrap();
        assert_eq!(protocol, wire);
        assert_eq!(
            r.url().as_str(),
            format!("https://aiplatform.googleapis.com/v1/projects/demo-42/locations/global{path}")
        );
        assert_eq!(r.headers()["authorization"], "Bearer example");
        assert_eq!(r.headers()["custom"], "ok");
        assert!(!r.headers().contains_key("x-goog-api-key"));
    }
}
