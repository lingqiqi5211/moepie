use super::*;

fn chunk(parts: Value, reason: &str) -> Value {
    json!({"responseId":"rid","modelVersion":"sent","candidates":[{"content":{"parts":parts},"finishReason":reason}]})
}
fn read(v: &Value) -> Result<Vec<Event>, Error> {
    Reply::new(Chat, "seed").whole(v.to_string().as_bytes())
}
fn stream(parts: &[Value]) -> Vec<Event> {
    let mut reply = Reply::new(Chat, "seed");
    let mut events = Vec::new();
    for v in parts {
        for b in format!("data: {v}\r\n\r\n").bytes() {
            reply.read(Some(&[b]), &mut events).unwrap();
        }
    }
    reply.read(None, &mut events).unwrap();
    assert_eq!(reply.model(), Some("sent"));
    events
}
#[test]
fn reply_events() {
    let mut v = chunk(
        json!([{"thought":true,"text":"thinking","thoughtSignature":"sig"},{"text":"ok","thoughtSignature":"ts"},{"functionCall":{"name":"default_api:_x_3x","id":"a","args":null},"thoughtSignature":"raw!"}]),
        "STOP",
    );
    v["usageMetadata"] = json!({"promptTokenCount":30,"cachedContentTokenCount":8,"candidatesTokenCount":7,"thoughtsTokenCount":2});
    for frame in [v.clone(), json!({"response":v,"responseId":"wrong"})] {
        for events in [read(&frame).unwrap(), stream(std::slice::from_ref(&frame))] {
            let [
                Event::Start(id),
                Event::Thinking(t),
                Event::Signature(sig),
                Event::Text(text),
                Event::TextSignature(ts),
                Event::Call {
                    index: 0,
                    id: call,
                    name,
                },
                Event::Arguments { index: 0, delta },
                Event::Stop(Stop::Tools),
                Event::Usage(u),
                Event::Complete,
            ] = events.as_slice()
            else {
                panic!("unexpected {} events", events.len())
            };
            assert_eq!(
                (
                    id.as_str(),
                    t.as_str(),
                    sig.data.as_str(),
                    text.as_str(),
                    ts.as_str()
                ),
                ("rid", "thinking", "sig", "ok", "ts")
            );
            assert_eq!(call, &signature::signed_id("a", "raw!", false));
            assert_eq!((name.as_str(), delta.as_str()), ("3x", "{}"));
            assert_eq!(
                (u.input, u.cache_read, u.output, u.reasoning),
                (Some(30), Some(8), Some(9), Some(2))
            );
        }
    }
}
#[test]
fn stored_signatures_only_after_success() {
    let sig = "long".repeat(1024);
    let v = chunk(
        json!([{"functionCall":{"name":"f","id":"x"},"thoughtSignature":sig}]),
        "STOP",
    );
    for (client, saved, short) in [
        (Chat, true, true),
        (Messages, false, false),
        (Gemini, true, false),
    ] {
        let expected = sig.clone();
        let events = Reply::new(client, "seed")
            .with_signature_sink(move |s| {
                assert_eq!(s, expected);
                saved
            })
            .whole(v.to_string().as_bytes())
            .unwrap();
        assert!(
            matches!(&events[1],Event::Call{id,..} if id==&signature::signed_id("x", &sig,short))
        );
    }
}

#[test]
fn finish_across_frames_only_once() {
    let mut last = chunk(json!([]), "MALFORMED_FUNCTION_CALL");
    last["candidates"][0]["finishMessage"] = json!("call:default_api:f{} ");
    let mut first = chunk(json!([{"text":"answer"}]), "STOP");
    let events = stream(&[first.clone(), last.clone()]);
    first["candidates"]
        .as_array_mut()
        .unwrap()
        .push(last["candidates"][0].clone());
    assert!(
        matches!(read(&first).unwrap().as_slice(), [Event::Start(_),Event::Text(t),Event::Stop(Stop::End),Event::Complete] if t=="answer")
    );
    assert!(
        matches!(events.as_slice(),[Event::Start(_),Event::Text(t),Event::Stop(Stop::End),Event::Complete] if t=="answer")
    );
}

#[test]
fn stream_boundaries() {
    let first = chunk(json!([{"text":"hello"}]), "");
    assert!(matches!(read(&first), Err(Error::Interrupted)));
    assert!(matches!(read(&chunk(json!([]), "STOP")), Err(Error::Empty)));
    for e in [
        json!({"error":{"message":"failed"}}),
        json!({"response":{"error":{"message":"failed"}}}),
    ] {
        assert!(matches!(read(&e),Err(Error::Failed(v)) if v["message"]=="failed"));
        let mut out = vec![];
        let s = format!("data: {first}\n\ndata: {e}\n\n");
        assert!(
            matches!(Reply::new(Messages,"id").read(Some(s.as_bytes()),&mut out),Err(Error::Failed(v)) if v["message"]=="failed")
        );
        assert!(matches!(out.as_slice(),[Event::Start(_),Event::Text(t)] if t=="hello"));
    }
    assert!(
        matches!(Reply::new(Messages,"id").read(Some(b"event: error\ndata: busy\n\n"),&mut vec![]),Err(Error::Failed(v)) if *v=="busy")
    );
    let mut reply = Reply::new(Chat, "id");
    let mut events = vec![];
    reply.read(Some(b": hi\n\ndata: bad\n\ndata: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\ndata: [DONE]\n\n"),&mut events).unwrap();
    reply.read(None, &mut events).unwrap();
    assert!(matches!(
        events.as_slice(),
        [Event::Start(_), Event::Stop(Stop::Filter), Event::Complete]
    ));
}
#[test]
fn grounding_and_media() {
    let mut first = chunk(
        json!([{"inlineData":{"mimeType":"image/png","data":"aQ=="}},{"executableCode":{"language":"PYTHON","code":"1+1"}},{"codeExecutionResult":{"output":"2"}}]),
        "",
    );
    let mut last = chunk(json!([]), "MAX_TOKENS");
    for v in [&mut first, &mut last] {
        v["candidates"][0]["groundingMetadata"] =
            json!({"webSearchQueries":["why"],"groundingChunks":[{"web":{"uri":"u"}}]});
    }
    let events = stream(&[
        first,
        json!({"response":last}),
        json!({"usageMetadata":{"promptTokenCount":6}}),
    ]);
    let [
        Event::Start(_),
        Event::Image { mime, data },
        Event::Text(code),
        Event::Text(output),
        Event::Search(s),
        Event::Stop(Stop::Limit),
        Event::Usage(u),
        Event::Complete,
    ] = events.as_slice()
    else {
        panic!("{} events", events.len())
    };
    assert_eq!((mime.as_str(), data.as_str()), ("image/png", "aQ=="));
    assert_eq!(code, "\n```python\n1+1\n```\n");
    assert_eq!(output, "\n```\n2\n```\n");
    assert_eq!(s.queries, ["why"]);
    assert_eq!(s.hits, [("u".into(), "u".into())]);
    assert_eq!(u.input, Some(6));
}
#[test]
fn search_precedes_finish_message_call() {
    let v = json!({"candidates":[{"groundingMetadata":{"webSearchQueries":["q"]},"finishReason":"MALFORMED_FUNCTION_CALL","finishMessage":"bad call:default_api:f{x:2}"}]});
    assert!(
        matches!(read(&v).unwrap().as_slice(),[Event::Start(_),Event::Search(_),Event::Call{name,..},Event::Arguments{..},Event::Stop(Stop::Tools),Event::Complete] if name=="f")
    );
}

#[test]
fn preserve_prose_around_printed_calls() {
    let v = chunk(
        json!([{"text":"before call:default_api:f{} after"}]),
        "STOP",
    );
    assert!(
        matches!(read(&v).unwrap().as_slice(),[Event::Start(_),Event::Text(first),Event::Call{name,..},Event::Arguments{delta,..},Event::Text(last),Event::Stop(Stop::Tools),Event::Complete] if first=="before " && name=="f" && delta=="{}" && last==" after")
    );
}

#[test]
fn written_calls() {
    let text = "call:default_api:read.v-2{a:<ctrl46>},x:y<ctrl46>, b:[1,2], c:one, two, n:23}";
    for i in 0..=text.len() {
        let first = chunk(json!([{"text":&text[..i]}]), "");
        let last = chunk(json!([{"text":&text[i..]}]), "STOP");
        let events = stream(&[first, json!({"response":last})]);
        assert!(
            matches!(events.as_slice(),[Event::Start(_),Event::Call{name,..},Event::Arguments{delta,..},Event::Stop(Stop::Tools),Event::Complete] if name=="read.v-2" && serde_json::from_str::<Value>(delta).unwrap()==json!({"a":"},x:y","b":[1,2],"c":"one, two","n":23})),
            "split {i}"
        );
    }
    for reason in ["MALFORMED_FUNCTION_CALL", "UNEXPECTED_TOOL_CALL"] {
        let mut v = chunk(json!([]), reason);
        v["candidates"][0]["finishMessage"] = json!("bad call:default_api:f{\"id\":12}");
        assert!(
            matches!(read(&v).unwrap().as_slice(),[Event::Start(_),Event::Call{name,..},Event::Arguments{delta,..},Event::Stop(Stop::Tools),Event::Complete] if name=="f" && delta=="{\"id\":12}")
        );
        v["candidates"][0]["content"]["parts"] = json!([{"functionCall":{"name":"existing"}}]);
        assert!(
            matches!(read(&v).unwrap().as_slice(),[Event::Start(_),Event::Call{name,..},Event::Arguments{..},Event::Stop(Stop::Tools),Event::Complete] if name=="existing")
        );
    }
    for s in [
        "call:default_api:bad{unfinished",
        "call:default_api:x{not args}",
        "call:default_api:f{x:<ctrl46>t<ctrl46>tail}",
        "call:default_api:!",
        "ca",
    ] {
        let e = read(&chunk(json!([{"text":s}]), "STOP")).unwrap();
        let text: String = e
            .iter()
            .filter_map(|e| {
                if let Event::Text(t) = e {
                    Some(t.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(text, s);
    }
}
