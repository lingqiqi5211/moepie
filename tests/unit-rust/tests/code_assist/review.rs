use super::*;

fn feed(reply: &mut Reply, out: &mut Vec<Event>, frame: &Value) {
    reply
        .read(Some(format!("data: {frame}\n\n").as_bytes()), out)
        .unwrap();
}
fn candidate(text: &str, reason: &str) -> Value {
    json!({"content":{"parts":[{"text":text}]},"finishReason":reason})
}
#[test]
fn only_first_useful_grounding_breaks_a_written_call() {
    let query = json!({"webSearchQueries":["q"]});
    let hit = json!({"groundingChunks":[{"web":{"uri":"u"}}]});
    for (meta, repeated) in [
        (json!({}), false),
        (json!({"groundingChunks":[{"web":{}}]}), false),
        (query.clone(), true),
        (hit.clone(), true),
    ] {
        let mut call = candidate("call:default_api:read{", "");
        call["groundingMetadata"] = meta;
        let mut parts = vec![];
        if repeated {
            parts.push(json!({"groundingMetadata":query}));
        }
        parts.push(call);
        parts.push(candidate("path:\"a\"}", "STOP"));
        for split in [true, false] {
            let mut r = Reply::new(Chat, "id");
            let mut out = vec![];
            for batch in parts.chunks(if split { 1 } else { 3 }) {
                feed(&mut r, &mut out, &json!({"candidates":batch}));
            }
            r.read(None, &mut out).unwrap();
            assert_eq!(
                out.iter().filter(|e| matches!(e, Event::Search(_))).count(),
                usize::from(repeated)
            );
            assert!(
                matches!(&out[1+usize::from(repeated)..],[Event::Call{name,..},Event::Arguments{delta,..},Event::Stop(Stop::Tools),Event::Complete] if name=="read" && delta==r#"{"path":"a"}"#)
            );
        }
    }
    for g in [query, hit] {
        let mut c = candidate("ca", "");
        c["groundingMetadata"] = g;
        let mut r = Reply::new(Chat, "id");
        let mut out = vec![];
        feed(&mut r, &mut out, &json!({"candidates":[c]}));
        assert!(
            matches!(out.as_slice(),[Event::Start(_),Event::Text(t),Event::Search(_)] if t=="ca")
        );
    }
}
#[test]
fn first_nonempty_model_wins() {
    let mut r = Reply::new(Chat, "id");
    let mut out = vec![];
    for v in [
        json!({}),
        json!({"modelVersion":""}),
        json!({"modelVersion":42}),
    ] {
        feed(&mut r, &mut out, &v);
        assert_eq!(r.model(), None);
    }
    feed(
        &mut r,
        &mut out,
        &json!({"response":{"modelVersion":"actual"}}),
    );
    feed(&mut r, &mut out, &json!({"modelVersion":"later"}));
    assert_eq!(r.model(), Some("actual"));
}
#[test]
fn malformed_content_skips_the_chunk_before_state_changes() {
    for bad in [json!([]), json!(1), json!("bad"), json!(true)] {
        let mut r = Reply::new(Chat, "id");
        let mut out = vec![];
        feed(
            &mut r,
            &mut out,
            &json!({"candidates":[candidate("ca","")]}),
        );
        feed(
            &mut r,
            &mut out,
            &json!({"modelVersion":"wrong","candidates":[{"content":bad,"finishReason":"STOP"},candidate("bad","")]}),
        );
        assert_eq!(r.model(), None);
        feed(
            &mut r,
            &mut out,
            &json!({"candidates":[candidate("ll:default_api:f{}","STOP")]}),
        );
        r.read(None, &mut out).unwrap();
        assert!(
            matches!(out.as_slice(),[Event::Start(_),Event::Call{name,..},Event::Arguments{delta,..},Event::Stop(Stop::Tools),Event::Complete] if name=="f" && delta=="{}")
        );
    }
}
#[test]
fn google_zero_status_is_empty_only_for_account_replies() {
    for error in [
        json!({"code":0}),
        json!({"details":[]}),
        json!({"code":0.0,"details":[],"message":"","inner":{"flag":false}}),
    ] {
        let v = json!({"error":error,"candidates":[candidate("ok","STOP")]});
        assert!(matches!(
            moepie_protocol::reply::check_failure(&v),
            Err(Error::Failed(_))
        ));
        for frame in [v.clone(), json!({"response":v})] {
            let events = Reply::new(Chat, "id")
                .whole(frame.to_string().as_bytes())
                .unwrap();
            assert!(
                matches!(events.as_slice(),[Event::Start(_),Event::Text(t),Event::Stop(Stop::End),Event::Complete] if t=="ok")
            );
        }
    }
    for v in [
        json!({"error":{"code":1}}),
        json!({"response":{"error":{"details":[{}]}}}),
        json!({"error":{"code":0},"status":"failed"}),
        json!({"error":{"code":0},"response":{"error":{"message":"bad"}}}),
    ] {
        assert!(matches!(
            Reply::new(Chat, "id").whole(v.to_string().as_bytes()),
            Err(Error::Failed(_))
        ));
    }
}
#[test]
fn stopped_stream_preserves_held_suffix_once() {
    for done in [true, false] {
        let mut r = Reply::new(Chat, "id");
        let mut out = vec![];
        feed(
            &mut r,
            &mut out,
            &json!({"candidates":[candidate("ok","STOP"),candidate("etc","")]}),
        );
        if done {
            r.read(Some(b"data: [DONE]\n\n"), &mut out).unwrap();
        }
        r.read(None, &mut out).unwrap();
        assert!(
            matches!(out.as_slice(),[Event::Start(_),Event::Text(t),Event::Stop(Stop::End),Event::Text(a),Event::Text(b),Event::Complete] if t=="ok" && a=="et" && b=="c")
        );
    }
    let mut r = Reply::new(Chat, "id");
    let mut out = vec![];
    feed(
        &mut r,
        &mut out,
        &json!({"candidates":[candidate("etc","")]}),
    );
    assert!(matches!(r.read(None, &mut out), Err(Error::Interrupted)));
    assert!(matches!(out.as_slice(),[Event::Start(_),Event::Text(a)] if a=="et"));
}
#[test]
fn only_the_first_finish_releases_text_before_stop() {
    let mut r = Reply::new(Chat, "id");
    let mut out = vec![];
    feed(
        &mut r,
        &mut out,
        &json!({"candidates":[candidate("ca", "STOP"),candidate("ca", "STOP")]}),
    );
    assert!(
        matches!(out.as_slice(), [Event::Start(_),Event::Text(t),Event::Stop(Stop::End)] if t=="ca")
    );
    r.read(None, &mut out).unwrap();
    assert!(matches!(&out[3..], [Event::Text(t),Event::Complete] if t=="ca"));
}

#[test]
fn malformed_frames_remain_bounded_and_panic_free() {
    let mut seed = 3262026_u32;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed as usize >> 8) % n
    };
    let values = [
        json!(null),
        json!(false),
        json!(0),
        json!("ca"),
        json!([]),
        json!({}),
        json!([42]),
        json!({"parts":[1,"x",{"functionCall":false}]}),
    ];
    let mut completed = 0;
    for _ in 0..512 {
        let mut frames = vec![
            json!({"candidates":[candidate("ca","")]}),
            json!({"candidates":[candidate("etc","STOP")],"modelVersion":"m","usageMetadata":{}}),
        ];
        let mut malformed = frames[1].clone();
        let paths = [
            "/candidates/0/content",
            "/candidates/0/content/parts",
            "/candidates/0/content/parts/0/text",
            "/candidates/0/finishReason",
            "/usageMetadata",
            "/modelVersion",
            "/candidates",
        ];
        let path = paths[pick(paths.len())];
        let (parent, key) = path.rsplit_once('/').unwrap();
        let fields = malformed
            .pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap();
        if pick(3) == 0 {
            fields.remove(key);
        } else {
            fields.insert(key.into(), values[pick(values.len())].clone());
        }
        let at = pick(3);
        frames.insert(at, malformed.clone());
        frames.insert(pick(4), malformed);
        let mut r = Reply::new(Chat, "seed");
        let mut events = vec![];
        for mut frame in frames {
            if pick(2) == 1 {
                frame = json!({"response":frame});
            }
            let _ = Reply::new(Chat, "whole").whole(frame.to_string().as_bytes());
            feed(&mut r, &mut events, &frame);
        }
        r.read(None, &mut events).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Complete))
                .count(),
            1
        );
        assert!(events.len() < 32);
        completed += 1;
    }
    assert_eq!(completed, 512);
}

#[test]
fn vertex_fits_ultra_after_removing_picker_level() {
    for (model, levels, key, want) in [
        (
            "gemini-3-pro",
            vec!["low", "high", "ultra"],
            "thinkingLevel",
            json!("high"),
        ),
        (
            "gemini-2.5-flash",
            vec!["low", "ultra"],
            "thinkingBudget",
            json!(4096),
        ),
        (
            "gemini-3-pro",
            vec!["max", "ultra"],
            "thinkingLevel",
            json!("max"),
        ),
        ("gemini-3-pro", vec!["ultra"], "thinkingLevel", json!("max")),
    ] {
        let b = vx(thinking("ultra", Some(true), None), model, &levels);
        assert_eq!(b["generationConfig"]["thinkingConfig"][key], want);
    }
}
#[test]
fn image_budget_uses_low_for_off_names() {
    for a in [Account::Gemini, ag(None)] {
        for e in ["none", "minimal"] {
            let cfg = |m| {
                envelope(thinking(e,Some(true),None),a,m)["request"]["generationConfig"]["thinkingConfig"].clone()
            };
            assert_eq!(cfg("gemini-2.5-flash-image")["thinkingBudget"], 4096);
            assert_eq!(cfg("gemini-3-flash-image")["thinkingLevel"], "high");
        }
    }
}
#[test]
fn tier_only_overrides_level_models() {
    for m in [
        "claude-sonnet-thinking",
        "gemini-2.5-pro",
        "gemini-pro-agent",
        "models/gemini-3-pro",
    ] {
        let cfg = &envelope(thinking("high", None, None), ag(Some("low")), m)["request"]["generationConfig"];
        if m.contains("claude") || m.contains("2.5") {
            assert_eq!(cfg["thinkingConfig"]["thinkingBudget"], 24000);
        } else {
            assert_eq!(cfg["thinkingConfig"]["thinkingLevel"], "low");
        }
        if m.contains("claude") {
            assert_eq!(cfg["maxOutputTokens"], 56000);
        }
    }
}
#[test]
fn merged_schema_uses_escaped_ancestor_segments() {
    for key in ["allOf", "anyOf", "oneOf"] {
        let v = json!({"type":"object",(key):[{"required":["node"]}],"properties":{"node":{"type":"object","properties":{"child":{"$ref":"#/properties/node"}}},"nodes":{"$ref":"#/properties/node"},"a~/":{"type":"array","items":{"$ref":"#/properties/a~0~1"}}}});
        let p = &parameters(&v)["properties"];
        assert_eq!(p["node"]["properties"]["child"], json!({"type":"object"}));
        assert_eq!(p["nodes"], p["node"]);
        assert_eq!(p["a~/"]["items"], json!({"type":"array"}));
    }
}
#[test]
fn repeated_references_use_the_targets_own_ancestors() {
    let v = json!({"$defs":{"tree":{"type":"object","properties":{"child":{"$ref":"#/$defs/tree"},"name":{"type":"string"}}}},"properties":{
        "child":{"$ref":"#/$defs/tree/properties/child"},
        "first":{"$ref":"#/$defs/tree"},
        "second":{"$ref":"#/$defs/tree"}
    }});
    let p = &parameters(&v)["properties"];
    assert_eq!(p["child"], json!({"type":"object"}));
    assert_eq!(p["first"]["properties"]["name"]["type"], "string");
    assert_eq!(p["second"], p["first"]);
}

fn calls() -> Request {
    parse(
        json!({"contents":[{"role":"model","parts":[{"functionCall":{"id":"a!","name":"first"}},{"functionCall":{"id":"b!","name":"second"}}]},{"role":"user","parts":[{"functionResponse":{"id":"a!","response":{"output":"A"}}},{"text":"note"}]},{"role":"user","parts":[{"functionResponse":{"id":"b!","response":{"output":"B"}}}]}]}),
    )
}
#[test]
fn interleaved_results_merge_after_adapting_each_tool() {
    let body = envelope(calls(), ag(None), "claude");
    let t = &body["request"]["contents"];
    assert_eq!(t.as_array().unwrap().len(), 3);
    let p = &t[2]["parts"];
    assert_eq!(p[0]["functionResponse"]["id"], "a_");
    assert_eq!(p[1], json!({"text":"note"}));
    assert_eq!(p[2]["functionResponse"]["id"], "b_");
    assert_eq!(p[2]["functionResponse"]["response"], json!({"result":"B"}));
}
#[test]
fn result_media_preserves_files_and_omits_audio_for_claude() {
    let mut q = calls();
    let Content::Result { parts, .. } = &mut q.turns[1].parts[0].content else {
        panic!()
    };
    for (mime, data, id) in [
        ("audio/mp3", "", "gs://sound"),
        ("audio/wav", "cQ==", ""),
        ("application/pdf", "cA==", ""),
        ("text/plain", "", "gs://doc"),
        ("image/png", "aQ==", ""),
    ] {
        parts.push(
            Content::File {
                media_type: mime.into(),
                data: data.into(),
                file_id: id.into(),
            }
            .into(),
        );
    }
    let b = envelope(q, ag(None), "claude");
    let p = b["request"]["contents"][2]["parts"].as_array().unwrap();
    assert_eq!(p[1]["text"], "Image returned by tool first (call a_):");
    assert_eq!(p[2]["inlineData"]["data"], "aQ==");
    assert!(p.iter().any(|v| v["inlineData"]["data"] == "cA=="));
    assert!(p.iter().any(|v| v["fileData"]["fileUri"] == "gs://doc"));
    assert!(
        !p.iter()
            .any(|v| v["fileData"]["fileUri"] == "gs://sound" || v["inlineData"]["data"] == "cQ==")
    );
}

#[test]
fn a_result_image_given_by_url_is_labelled_for_claude() {
    let mut q = calls();
    let Content::Result { parts, .. } = &mut q.turns[1].parts[0].content else {
        panic!()
    };
    parts.push(
        Content::Image {
            url: "https://image.invalid/a.png".into(),
            detail: String::new(),
        }
        .into(),
    );
    let b = envelope(q, ag(None), "claude");
    let p = b["request"]["contents"][2]["parts"].as_array().unwrap();
    let at = p
        .iter()
        .position(|v| v["fileData"]["fileUri"] == "https://image.invalid/a.png")
        .unwrap();
    assert_eq!(p[at - 1]["text"], "Image returned by tool first (call a_):");
}
