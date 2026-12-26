use super::*;
pub(super) const M_HEAD: &str = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"先到🪶\"}}\n\n";
pub(super) const M_END: &str = "data: {\"type\":\"message_stop\"}\n\n";
const WAIT: Duration = Duration::from_secs(4);
fn failure(s: &str, path: &str) {
    let rows = frames(s);
    let errors = rows
        .iter()
        .filter(|v| v["error"].is_object() || v["type"] == "response.failed")
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1, "{s}");
    let last = errors[0];
    match path {
        GEN => {
            assert!(!s.contains("event:"));
            assert!(last["error"]["code"].is_number());
            assert!(last["error"]["status"].is_string());
        }
        MSG => assert_eq!(last["type"], "error"),
        RESPONSES => assert_eq!(last["type"], "response.failed"),
        _ => assert!(last["error"]["message"].is_string()),
    }
    for marker in [
        "response.completed",
        "message_stop",
        "\"finishReason\":",
        "\"finish_reason\":\"stop\"",
    ] {
        assert!(!s.contains(marker), "{s}");
    }
    assert!(s.ends_with("\n\n"));
}

async fn live(g: &Gateway, up: &mut Upstream, cases: &mut Cases, path: &str, model: &str) {
    let (head, tail) = match model {
        "ch/m" => (C_HEAD, C_END),
        "rs/m" => (R_HEAD, R_END),
        "msg/m" => (M_HEAD, M_END),
        _ => (HEAD, STOP),
    };
    // A refusal is learned for this provider and model. Exercise success first.
    let modes: &[&str] = if model == "msg/m" {
        &["cancel", "complete", "resume", "other refusal", "reset"]
    } else {
        &["cancel", "complete", "reset"]
    };
    for &mode in modes {
        let (wire, tx) = stream();
        let p = head.find('🪶').unwrap() + 1;
        let bytes = head.as_bytes();
        for part in [&bytes[..2], &bytes[2..p], &bytes[p..]] {
            tx.try_send(Ok(part.to_vec())).unwrap();
        }
        let (first, mut res) = up.exchange(ask(g, path, model, true), wire).await;
        assert_eq!(res.status(), 200);
        let mut out = Vec::new();
        timeout(WAIT, async {
            while !String::from_utf8_lossy(&out).contains("先到🪶") {
                out.extend(res.chunk().await.unwrap().expect("missing first delta"));
                assert!(out.len() < 65536);
            }
        })
        .await
        .expect("text waited for EOF");
        if mode == "cancel" {
            drop(res);
            timeout(WAIT, tx.closed())
                .await
                .expect("provider survived cancel");
        } else {
            if mode == "complete" {
                tx.send(Ok(tail.as_bytes().to_vec())).await.unwrap();
            } else {
                tx.send(Err(io::Error::other("fixture reset")))
                    .await
                    .unwrap();
            }
            drop(tx);
            timeout(WAIT, async {
                if model == "msg/m" && mode != "complete" {
                    // The resumed stream echoes the entire prefix before adding new text.
                    let answer = match mode {
                        "resume" => Some(sse(format!("{}{M_END}", M_HEAD.replace("先到🪶", "先到🪶再见")))),
                        // TestStreamCutPrefillRefusedEndsAsBefore uses a message
                        // that does not match the reference refusal detector.
                        "other refusal" => Some(Response::builder().status(400)
                            .header("content-type", "application/json")
                            .body(Body::from(r#"{"type":"error","error":{"type":"invalid_request_error","message":"prefill is not supported for this model"}}"#))
                            .unwrap()),
                        _ => None,
                    };
                    continuation(up, &first.body, "先到🪶", answer).await;
                }
                out.extend(res.bytes().await.unwrap());
            })
            .await
            .expect("gateway stalled after first delta");
            let s = String::from_utf8(out).unwrap();
            if model == "msg/m" {
                let rows = frames(&s);
                let text: String = rows
                    .iter()
                    .flat_map(|v| {
                        v["candidates"][0]["content"]["parts"]
                            .as_array()
                            .into_iter()
                            .flatten()
                    })
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                assert_eq!(
                    text,
                    if mode == "resume" {
                        "先到🪶再见"
                    } else {
                        "先到🪶"
                    },
                    "{s}"
                );
                assert!(
                    !s.contains("does not support assistant message prefill"),
                    "{s}"
                );
                if mode == "resume" {
                    assert!(rows.iter().all(|v| v.get("error").is_none()), "{s}");
                    assert_eq!(
                        rows.iter()
                            .filter(|v| v["candidates"][0]["finishReason"] == "STOP")
                            .count(),
                        1,
                        "{s}"
                    );
                }
            }
            if mode == "other refusal" {
                failure(&s, path);
                assert!(s.contains("prefill is not supported for this model"), "{s}");
                assert!(!s.contains("connection lost mid-reply"), "{s}");
            } else if mode == "reset" {
                failure(&s, path);
                assert!(s.contains("connection lost mid-reply"), "{s}");
            } else {
                let marker = match path {
                    CHAT => "[DONE]",
                    MSG => "message_stop",
                    RESPONSES => "response.completed",
                    _ => "\"finishReason\":\"STOP\"",
                };
                assert!(s.contains(marker), "{s}");
            }
        }
        up.assert_idle();
        cases.record(format!("Gemini first bytes {path} via {model} then {mode}"));
    }
}

async fn errors(g: &Gateway, up: &mut Upstream, cases: &mut Cases, path: &str) {
    let busy = "data: {\"error\":{\"message\":\"busy test-gem-key\",\"code\":429}}\n\n";
    for (label, wire) in [
        ("eof", HEAD.into()),
        ("sentinel", format!("{HEAD}data: [DONE]\n\n")),
        ("error", format!("{HEAD}{busy}{STOP}")),
        (
            "wrapped",
            format!(
                "{HEAD}data: {{\"response\":{{\"error\":{{\"message\":\"busy\"}}}}}}\n\n{STOP}"
            ),
        ),
    ] {
        for stream in [true, false] {
            let (_, r) = up
                .exchange(ask(g, path, "gen/m", stream), sse(wire.clone()))
                .await;
            let code = r.status();
            let s = r.text().await.unwrap();
            assert!(!s.contains("test-gem-key"));
            if stream {
                assert_eq!(code, 200);
                assert!(s.contains("先到🪶"), "{s}");
                failure(&s, path);
                if label == "error" && path == GEN {
                    assert!(s.contains("RESOURCE_EXHAUSTED"));
                }
            } else {
                assert_eq!(code, 502, "{s}");
                assert!(!s.contains("先到🪶"));
            }
            assert!(
                s.contains(if label == "error" || label == "wrapped" {
                    "busy"
                } else {
                    "ended before it was complete"
                }),
                "{s}"
            );
            cases.record(format!("Gemini upstream {label} {path} stream={stream}"));
        }
    }
}

async fn empty(g: &Gateway, up: &mut Upstream, cases: &mut Cases, path: &str) {
    let thought = json!({"text":"thinking","thought":true});
    for (label, v) in [
        ("usage", json!({"usageMetadata":{"promptTokenCount":5}})),
        (
            "empty",
            json!({"candidates":[{"finishReason":"STOP","content":{"parts":[]}}]}),
        ),
        (
            "thinking",
            json!({"candidates":[{"finishReason":"STOP","content":{"parts":[thought]}}],"usageMetadata":{"thoughtsTokenCount":9}}),
        ),
        (
            "blocked",
            json!({"promptFeedback":{"blockReason":"SAFETY"}}),
        ),
        (
            "limit",
            json!({"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[thought]}}]}),
        ),
    ] {
        for stream in [true, false] {
            let (_, r) = up
                .exchange(ask(g, path, "gen/m", stream), sse(format!("data: {v}\n\n")))
                .await;
            let code = r.status();
            let s = r.text().await.unwrap();
            if path == GEN && stream && label == "blocked" {
                assert_eq!(code, 400);
                assert!(s.contains("INVALID_ARGUMENT"));
            } else if path == GEN && stream || label == "limit" {
                assert_eq!(code, 200, "{s}");
                assert!(!s.contains("an empty reply"));
                if path == GEN && stream {
                    assert_eq!(frames(&s), vec![v.clone()]);
                }
            } else {
                assert_eq!(code, if stream { 200 } else { 502 }, "{s}");
                assert!(s.contains("an empty reply"), "{s}");
                if stream {
                    failure(&s, path);
                }
            }
            cases.record(format!("Gemini {label} {path} stream={stream}"));
        }
    }
}

async fn reset_after_finish(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let (wire, tx) = stream();
    tx.try_send(Ok(format!("{HEAD}{STOP}").into_bytes()))
        .unwrap();
    let (_, mut res) = up.exchange(ask(g, GEN, "gen/m", true), wire).await;
    assert_eq!(res.status(), 200);
    let mut bytes = Vec::new();
    timeout(WAIT, async {
        while !String::from_utf8_lossy(&bytes).contains(STOP) {
            bytes.extend(res.chunk().await.unwrap().expect("missing finishReason"));
            assert!(bytes.len() < 65536);
        }
    })
    .await
    .expect("finishReason waited for EOF");
    tx.send(Err(io::Error::other("reset after STOP")))
        .await
        .unwrap();
    drop(tx);
    bytes.extend(timeout(WAIT, res.bytes()).await.unwrap().unwrap());
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("先到🪶") && text.ends_with(STOP), "{text}");
    assert_eq!(frames(&text).len(), 2);
    assert!(!text.contains("error"));
    cases.record("Gemini native reset after a complete STOP".into());
}

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    reset_after_finish(g, up, cases).await;
    for path in PATHS {
        live(g, up, cases, path, "gen/m").await;
        errors(g, up, cases, path).await;
        empty(g, up, cases, path).await;
    }
    for model in ["ch/m", "rs/m", "msg/m"] {
        live(g, up, cases, GEN, model).await;
    }
}
