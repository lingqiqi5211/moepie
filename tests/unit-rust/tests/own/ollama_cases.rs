#[path = "ollama_cases/nullable.rs"]
mod nullable;
use super::*;
use axum::http::{HeaderMap, StatusCode};
use moepie_core::catalog::Preferences;
use moepie_gateway::ollama::{self, Forward, Mode, Writer};
use std::time::Duration;

fn setup() -> Inputs {
    groups::inputs(
        vec![groups::provider("a", &["x", "y", "explicit:latest"])],
        Preferences::default(),
    )
}
fn prepare(v: Value, mode: Mode) -> Result<Forward, Box<Response>> {
    let src = setup();
    let snap = Snapshot::build(src.clone(), Default::default());
    let b = serde_json::to_vec(&v).unwrap();
    ollama::prepare(
        call(&post("/api/chat", &b), None),
        &inventory(&src, &snap, &[]),
        mode,
        now(),
    )
}
fn chat(stream: bool) -> Writer {
    prepare(
        json!({"model":"a/x","messages":[{"role":"user","content":"hi"}],"stream":stream}),
        Mode::Chat,
    )
    .unwrap()
    .reply
}
fn lines(buf: &[u8]) -> Vec<Value> {
    assert!(buf.ends_with(b"\n"));
    std::str::from_utf8(buf)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
#[tokio::test]
async fn discovery_and_load() {
    let src = setup();
    let snap = Snapshot::build(src.clone(), Default::default());
    let inv = inventory(&src, &snap, &[]);
    let mut k = id();
    k.models = vec!["a/x".into()];
    let req = request("/api/tags");
    let mut c = call(&req, Some(&k));
    c.local = false;
    assert_eq!(body(ollama::version(c), 200).await["version"], "0.12.6");
    let tags = body(ollama::tags(c, &inv), 200).await;
    assert_eq!(tags["models"].as_array().unwrap().len(), 1);
    let x = &tags["models"][0];
    assert_eq!(x["model"], "a/x");
    assert_eq!(x["digest"].as_str().unwrap().len(), 64);
    assert_eq!(x["details"]["family"], "magpie");
    assert!(x["details"].get("context_length").is_none());
    assert_eq!(x["capabilities"], json!(["completion", "tools"]));
    let req = post("/api/show", br#"{"model":null,"name":" a/x:latest "}"#);
    let show = body(ollama::show(call(&req, Some(&k)), &inv), 200).await;
    assert_eq!(show["model_info"]["magpie.context_length"], 32768);
    assert_eq!(show["model_info"]["magpie.embedding_length"], 0);
    assert_eq!(show["model_info"]["general.parameter_count"], 0);
    assert_eq!(show["capabilities"], x["capabilities"]);
    let deny = post("/api/show", br#"{"model":"a/y","prompt":"hello"}"#);
    let child = call(&deny, Some(&k));
    assert_eq!(ollama::show(child, &inv).status(), 404);
    for mode in [Mode::Generate, Mode::Chat] {
        let missing = post("/", br#"{"model":"a/y"}"#);
        assert_eq!(
            ollama::prepare(call(&missing, Some(&k)), &inv, mode, now())
                .err()
                .unwrap()
                .status(),
            404
        );
        for model in ["a/x:high", "pair", "a/missing", "a/y"] {
            let raw = serde_json::to_vec(
                &json!({"model":model,"prompt":"hi","messages":[{"role":"user","content":"hi"}]}),
            )
            .unwrap();
            let f = ollama::prepare(call(&post("/", &raw), Some(&k)), &inv, mode, now())
                .ok()
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&f.body).unwrap()["model"],
                model
            );
        }
        let r = prepare(json!({"model":"a/explicit:latest"}), mode)
            .err()
            .unwrap();
        assert_eq!(r.headers()["content-type"], "application/x-ndjson");
        let load = body(*r, 200).await;
        assert_eq!(load["done_reason"], "load");
        assert_eq!(load["model"], "a/explicit:latest");
        assert_eq!(load["done"], true);
    }
    c.who = None;
    for r in [
        ollama::version(c),
        ollama::tags(c, &inv),
        ollama::show(c, &inv),
    ] {
        assert_eq!(r.status(), 403)
    }
    for b in [b"{}".as_slice(), b"{"] {
        let req = post("/api/show", b);
        assert_eq!(ollama::show(call(&req, None), &inv).status(), 400);
    }
}
#[test]
fn request_mapping() {
    let v = json!({"model":"a/x:latest","tools":[{"type":"function"}],"think":"high","options":{"temperature":0.1,"num_predict":-1,"top_k":4},"messages":[
        {"role":"system","content":"sys"},{"role":"developer","content":"dev"},{"role":"user","content":"hi"},
        {"role":"assistant","thinking":"reason","tool_calls":[{"function":{"name":"f"}},{"id":"custom","function":{"name":"g","arguments":"{ }"}}]},
        {"role":"tool","tool_name":"g","images":["AA=="]},{"role":"tool","content":"yes"},
        {"role":"assistant","content":"ok"}, {"role":"tool","tool_call_id":"given"}]});
    let f = prepare(v, Mode::Chat).unwrap();
    let b: Value = serde_json::from_slice(&f.body).unwrap();
    assert_eq!(b["model"], "a/x");
    assert_eq!(b["stream_options"]["include_usage"], true);
    assert_eq!(b["reasoning_effort"], "high");
    assert_eq!(b["tools"][0]["type"], "function");
    assert!(b.get("top_k").is_none() && b.get("max_tokens").is_none());
    let m = &b["messages"];
    assert_eq!(m[3]["reasoning_content"], "reason");
    assert!(m[3]["content"].is_null());
    assert_eq!(m[3]["tool_calls"][0]["function"]["arguments"], "{}");
    assert_eq!(m[3]["tool_calls"][1]["function"]["arguments"], "{ }");
    assert_eq!(m[4]["tool_call_id"], "custom");
    assert_eq!(
        m[5]["content"][0]["image_url"]["url"],
        "data:image/png;base64,AA=="
    );
    assert_eq!(m[6]["tool_call_id"], "call_3_0");
    assert_eq!(m[7]["content"], "ok");
    assert_eq!(m[8]["tool_call_id"], "given");
    for bad in [
        json!({}),
        json!({"model":"a/x","messages":[{"role":"tool"}]}),
        json!({"model":"a/x","messages":[{"role":"bad"}]}),
        json!({"model":"a/x","think":42,"messages":[{"role":"user"}]}),
    ] {
        assert_eq!(prepare(bad, Mode::Chat).err().unwrap().status(), 400);
    }
}
#[test]
fn explicit_call_ids_win_over_names() {
    let v = json!({"model":"a/x", "messages":[
        {"role":"assistant","tool_calls":[{"id":"one","function":{"name":"f"}},{"id":"two","function":{"name":"g"}}]},
        {"role":"tool","tool_call_id":"two","tool_name":"f"},
        {"role":"tool","content":"fallback"}
    ]});
    let raw = prepare(v, Mode::Chat).unwrap().body;
    let b: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(b["messages"][1]["tool_call_id"], "two");
    assert_eq!(b["messages"][2]["tool_call_id"], "one");
}
#[test]
fn generated_text_and_whole() {
    let f=prepare(json!({"model":"future","prompt":"hi","system":"s","images":["/9j/AAAA","data:test"],"stream":false,"think":false,"format":"json","options":{"num_predict":22}}),Mode::Generate).unwrap();
    let b: Value = serde_json::from_slice(&f.body).unwrap();
    assert_eq!(b["messages"][0]["content"], "s");
    let parts = &b["messages"][1]["content"];
    assert_eq!(parts[0]["text"], "hi");
    assert_eq!(
        parts[1]["image_url"]["url"],
        "data:image/jpeg;base64,/9j/AAAA"
    );
    assert_eq!(parts[2]["image_url"]["url"], "data:test");
    assert_eq!(b["max_tokens"], 22);
    assert!(b.get("stream_options").is_none());
    assert_eq!(b["response_format"]["type"], "json_object");
    assert_eq!(f.reply.content_type(), "application/json");
    let data=br#"{"choices":[{"message":{"content":"ok","reasoning":"hidden"}}],"usage":{"completion_tokens":3}}"#;
    let rows = lines(&f.reply.whole(data, now()).unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["response"], "ok");
    assert_eq!(rows[0]["eval_count"], 3);
    assert!(rows[0].get("thinking").is_none());
    let data=br#"{"choices":[{"message":{"content":"ok","reasoning":"why","tool_calls":[{"function":{"name":"f","arguments":"bad"}},{"function":{"name":"g"}}]}}]}"#;
    let rows = lines(&chat(false).whole(data, now()).unwrap());
    let m = &rows[0]["message"];
    assert_eq!(m["content"], "ok");
    assert_eq!(m["thinking"], "why");
    assert_eq!(m["tool_calls"][0]["function"]["arguments"], "bad");
    assert_eq!(
        m["tool_calls"][1],
        json!({"id":"call_1","function":{"name":"g","index":1,"arguments":{}}})
    );
    assert_eq!(rows[0]["done_reason"], "stop");
}
#[test]
fn fragmented_stream() {
    let start = now();
    let first = start.checked_add(Duration::from_millis(7)).unwrap();
    let end = first.checked_add(Duration::from_millis(13)).unwrap();
    let mut w = chat(true);
    let mut seen = vec![];
    let msg = json!({"choices":[{"delta":{"content":"你好","reasoning_content":"why","tool_calls":[{"index":2,"id":"c","function":{"name":"f","arguments":"{\"x\":"}}]}}]});
    for byte in format!("data: {msg}\r\n\r\n").bytes() {
        seen.extend(w.push(&[byte], first).unwrap())
    }
    assert_eq!(
        lines(&seen)[0]["message"],
        json!({"role":"assistant","content":"你好","thinking":"why"})
    );
    let next = json!({"choices":[{"delta":{"tool_calls":[{"index":2,"function":{"arguments":"2}"}}]},"finish_reason":"length"}]});
    seen.extend(w.push(format!("data:{next}\n\ndata: [DONE]\n\ndata: {{\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":4}}}}").as_bytes(),end).unwrap());
    seen.extend(w.finish(end).unwrap());
    let rows = lines(&seen);
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[1]["message"]["tool_calls"][0],
        json!({"id":"c","function":{"index":2,"name":"f","arguments":{"x":2}}})
    );
    assert_eq!(rows[1]["done"], false);
    let done = &rows[2];
    assert_eq!(done["done"], true);
    assert_eq!(done["done_reason"], "length");
    assert_eq!(done["eval_count"], 4);
    assert_eq!(done["prompt_eval_count"], 5);
    assert_eq!(done["total_duration"], 20_000_000);
    assert_eq!(done["prompt_eval_duration"], 7_000_000);
    assert_eq!(done["eval_duration"], 13_000_000);
    assert_eq!(done["message"]["content"], "");
}
#[tokio::test]
async fn errors_are_terminal() {
    let mut w = chat(true);
    let data = b"data: {\"error\":{\"message\":\"private\"}}\n\n";
    assert_eq!(
        lines(&w.push(data, now()).unwrap()),
        [json!({"error":"private"})]
    );
    assert!(w.push(data, now()).unwrap().is_empty());
    assert!(w.finish(now()).unwrap().is_empty());
    let mut headers = HeaderMap::new();
    headers.insert("x-magpie-limit-reset", "private".parse().unwrap());
    headers.insert("x-should-retry", "false".parse().unwrap());
    let retry = "Wed, 21 Oct 2015 07:28:00 GMT";
    headers.insert("retry-after", retry.parse().unwrap());
    headers.insert("x-api-key", "private".parse().unwrap());
    let r = Writer::failure(
        StatusCode::TOO_MANY_REQUESTS,
        &headers,
        "limit reached",
        true,
    );
    assert_eq!(r.headers()["retry-after"], retry);
    assert!(!r.headers().contains_key("x-api-key"));
    assert!(!r.headers().contains_key("x-magpie-limit-reset"));
    assert_eq!(r.headers()["x-should-retry"], "false");
    assert_eq!(body(r, 429).await, json!({"error":"limit reached"}));
    for code in [StatusCode::NOT_FOUND, StatusCode::FORBIDDEN] {
        let r = Writer::failure(code, &headers, "detail", true);
        assert_eq!(body(r, 404).await, json!({"error":"model not found"}));
    }
}
#[tokio::test]
async fn bare_names_are_scoped() {
    let src = groups::inputs(
        vec![
            groups::provider("other", &["y"]),
            groups::provider("a", &["x", "y"]),
        ],
        Preferences {
            bare_model_ids: true,
            ..Default::default()
        },
    );
    let snap = Snapshot::build(src.clone(), Default::default());
    let inv = inventory(&src, &snap, &[]);
    let mut key = id();
    key.models = vec!["a/y".into()];
    let shown = post("/api/show", br#"{"model":"y:latest"}"#);
    let hidden = post("/api/show", br#"{"model":"x"}"#);
    assert_eq!(ollama::show(call(&shown, Some(&key)), &inv).status(), 404);
    key.models = vec!["a/y".into(), "group/auto-y".into()];
    let view = body(ollama::show(call(&shown, Some(&key)), &inv), 200).await;
    assert_eq!(view["model_info"]["general.architecture"], "magpie");
    assert_eq!(ollama::show(call(&hidden, Some(&key)), &inv).status(), 404);
    let r = prepare(json!({"model":"a/x","stream":false}), Mode::Generate)
        .err()
        .unwrap();
    assert_eq!(r.headers()["content-type"], "application/json");
    assert_eq!(body(*r, 200).await["response"], "");
}
#[test]
fn restricted_terminal_errors() {
    let src = setup();
    let snap = Snapshot::build(src.clone(), Default::default());
    let mut key = id();
    key.models = vec!["a/x".into()];
    let req = post("/api/generate", br#"{"model":"a/x","prompt":"hi"}"#);
    let writer = || {
        ollama::prepare(
            call(&req, Some(&key)),
            &inventory(&src, &snap, &[]),
            Mode::Generate,
            now(),
        )
        .unwrap()
        .reply
    };
    let expected = [json!({"error":"chat request failed"})];
    for data in [
        "event: error\ndata: {\"message\":\"provider account\"}\n\n",
        "data: {\"error\":{\"message\":\"provider account\"}}\n\n",
    ] {
        let mut w = writer();
        assert_eq!(lines(&w.push(data.as_bytes(), now()).unwrap()), expected);
        assert!(w.finish(now()).unwrap().is_empty());
    }
    let data = br#"{"error":"provider account"}"#;
    assert_eq!(lines(&writer().whole(data, now()).unwrap()), expected);
    assert_eq!(
        lines(&chat(false).whole(data, now()).unwrap()),
        [json!({"error":"provider account"})]
    );
}
#[test]
fn contiguous_data_and_tool_cap() {
    let mut w = chat(true);
    let data=b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\ndata: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n";
    let parts = lines(&w.push(data, now()).unwrap());
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1]["message"]["content"], "b");
    let too_many =
        json!({"choices":[{"message":{"tool_calls":vec![json!({"function":{"name":"f"}});4097]}}]});
    assert!(matches!(
        chat(false).whole(&serde_json::to_vec(&too_many).unwrap(), now()),
        Err(moepie_protocol::reply::Error::Limit)
    ));
    let failed =
        b"data: {\"error\":{}}\ndata: {\"choices\":[{\"delta\":{\"content\":\"private\"}}]}\n\n";
    let last = lines(&w.push(failed, now()).unwrap());
    assert_eq!(last, [json!({"error":"chat request failed"})]);
}
#[test]
fn unfinished_tools_have_a_shared_byte_limit() {
    use moepie_protocol::reply::{Error, LIMIT};
    // No individual frame approaches the limit. An unfinished call can still
    // exhaust the reply budget over the lifetime of a stream.
    let padding = "x".repeat(1 << 20);
    let delta = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":padding}}]}}]});
    let frame = format!("data: {delta}\n\n");
    let mut w = chat(true);
    for _ in 1..LIMIT / (1 << 20) {
        assert_eq!(w.push(frame.as_bytes(), now()).unwrap(), b"");
    }
    assert!(matches!(w.push(frame.as_bytes(), now()), Err(Error::Limit)));
}
#[test]
#[ignore = "requires OWN_REFERENCE and sibling response.jsonl"]
fn replay_replies() {
    let path = std::env::var_os("OWN_REFERENCE").unwrap();
    let source = std::path::PathBuf::from(path).with_file_name("response.jsonl");
    let mut n = 0;
    for row in std::fs::read_to_string(source).unwrap().lines() {
        let v: Value = serde_json::from_str(row).unwrap();
        let mode = if v[0] == true {
            Mode::Generate
        } else {
            Mode::Chat
        };
        let input = json!({"model":"a/x","messages":[{"role":"user","content":"hi"}],"prompt":"hi","stream":v[1],"think":v[2]==false});
        let mut w = prepare(input, mode).unwrap().reply;
        let data = v[4].as_str().unwrap().as_bytes();
        let out = if v[3] == true {
            let mut buf = Vec::new();
            for chunk in data.chunks(7) {
                buf.extend(w.push(chunk, now()).unwrap())
            }
            buf.extend(w.finish(now()).unwrap());
            buf
        } else {
            w.whole(data, now()).unwrap()
        };
        assert_eq!(Value::Array(lines(&out)), v[5], "case {n}");
        n += 1;
    }
    assert_eq!(n, 64);
}
#[test]
#[ignore = "requires OWN_REFERENCE from 0.1.17"]
fn replay_conversion() {
    let path = std::env::var_os("OWN_REFERENCE").unwrap();
    let mut n = 0;
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        if v[0] != "ollama" {
            continue;
        }
        let mode = if v[1] == true {
            Mode::Generate
        } else {
            Mode::Chat
        };
        match prepare(v[2].clone(), mode) {
            Ok(f) => assert_eq!(serde_json::from_slice::<Value>(&f.body).unwrap(), v[3]),
            Err(e) => {
                assert_eq!(e.status(), 400);
                assert!(v[3].is_null())
            }
        }
        n += 1;
    }
    assert_eq!(n, 128);
}
