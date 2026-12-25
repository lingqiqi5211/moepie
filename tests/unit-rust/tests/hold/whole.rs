use super::*;
use serde_json::{Value, json};

async fn stream(p: Protocol, v: Value) -> (Vec<Value>, Outcome) {
    let mut alive = KeepAlive::default();
    alive.mark_open();
    let pass = ready(hold(reply(v.to_string()), rules(p), &mut alive).await);
    assert!(pass.streaming);
    let (out, o) = collect(pass).await;
    assert_eq!(o.ended, Ended::Complete);
    let text = std::str::from_utf8(&out).unwrap();
    if p == Chat {
        assert!(text.ends_with(DONE.replace("data:", "data: ").as_str()));
    }
    let events = text
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    (events, o)
}

#[tokio::test]
async fn only_signed_thinking_has_a_signature_delta() {
    let (events, _) = stream(
        Messages,
        json!({"type":"message","content":[
        {"type":"thinking","thinking":"why"},
        {"type":"text","text":"answer","signature":"stray"},
        {"type":"thinking","thinking":"more","signature":"proof"}
    ],"stop_reason":"end_turn"}),
    )
    .await;
    let signatures = events
        .iter()
        .filter(|e| e["delta"]["type"] == "signature_delta")
        .map(|e| (&e["index"], &e["delta"]["signature"]))
        .collect::<Vec<_>>();
    assert_eq!(signatures, [(&json!(2), &json!("proof"))]);
}

#[tokio::test]
async fn whole_after_keepalive() {
    let (v,o)=stream(Chat,json!({"id":"c","choices":[{"index":3,"message":{"role":"assistant","tool_calls":[{"function":{}},{"index":3,"function":{"name":"read"}}]},"finish_reason":"tool_calls"},{"message":{"tool_calls":[{"function":{}}]},"finish_reason":"tool_calls"}],"usage":{"completion_tokens":4}})).await;
    assert_eq!(v.len(), 2);
    assert_eq!(
        v[0]["choices"][0]["delta"]["tool_calls"],
        json!([{"index":0,"function":{"name":"read"}}])
    );
    assert_eq!(v[1]["choices"][1]["finish_reason"], "stop");
    assert_eq!(o.usage.output, Some(4));
    let (v,_)=stream(Messages,json!({"type":"message","id":"m","content":[{"type":"thinking","thinking":"why","signature":"opaque"},{"type":"text","text":"hi","citations":[{"id":"c"}]},{"type":"tool_use","input":{"x":1}}],"stop_reason":"tool_use","stop_details":{"category":"ok"},"usage":{"output_tokens":7}})).await;
    assert_eq!(v[0]["message"]["usage"]["output_tokens"], 0);
    assert_eq!(v.last().unwrap()["type"], "message_stop");
    assert_eq!(v[v.len() - 2]["delta"]["stop_details"]["category"], "ok");
    for t in ["signature_delta", "citations_delta", "input_json_delta"] {
        assert!(v.iter().any(|ev| ev["delta"]["type"] == t));
    }
    let reply = json!({"id":"r","object":"response","status":"completed","output":[{"type":"message","id":"item","content":[{"type":"output_text","text":"hi","annotations":[{"url":"local"}]}]},{"type":"function_call","arguments":"{}"},{"type":"reasoning","id":"rs","summary":[{"type":"summary_text","text":"why"}]}]});
    let (v, _) = stream(Responses, reply.clone()).await;
    for (i, ev) in v.iter().enumerate() {
        assert_eq!(ev["sequence_number"], i);
        assert_ne!(ev.get("item_id"), Some(&Value::Null));
    }
    assert_eq!(v.last().unwrap()["response"], reply);
    assert!(
        v.windows(3)
            .any(|w| w[0]["type"] == "response.output_text.delta"
                && w[1]["type"] == "response.output_text.annotation.added"
                && w[2]["type"] == "response.output_text.done")
    );
    let mut alive = KeepAlive::default();
    alive.mark_open();
    let f = failed(hold(super::reply("{}"), rules(Chat), &mut alive).await);
    assert!(f.stream_error.is_some());
    let mut r = rules(Chat);
    r.whole_limit = 60;
    let f = failed(
        hold(
            super::reply(r#"{"choices":[{"message":{"content":"hi"}}]}"#),
            r,
            &mut alive,
        )
        .await,
    );
    assert_eq!(f.kind, Failed::Limit);
}
