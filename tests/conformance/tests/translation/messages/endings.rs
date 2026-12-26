use super::*;
use std::{io, time::Duration};
use tokio::time::timeout;

fn failure(s: &str, path: &str) {
    let marker = match path {
        MSG => "event: error",
        CHAT => "\"error\":{",
        _ => "event: response.failed",
    };
    let end = s
        .find(marker)
        .unwrap_or_else(|| panic!("missing {marker}: {s}"));
    assert!(s[..end].contains("early🪶"), "{s}");
    for terminal in ["[DONE]", "event: response.completed", "event: message_stop"] {
        assert!(!s.contains(terminal), "{s}");
    }
    assert!(s.ends_with("\n\n"));
    data(s);
}

fn reset_tail(mode: &str) -> &'static str {
    match mode {
        "delta" => {
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"retained"}}"#
        }
        "reason" => WHY,
        "bare reason" => WHY.trim_end(),
        "bare stop" => STOP.trim_end(),
        "bare done" => "data: [DONE]",
        "reason and done" => {
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\ndata: [DONE]\n\n"
        }
        "cut" => "data: {\"type\":",
        _ => "",
    }
}

async fn reset(g: &Gateway, up: &mut Upstream, cases: &mut Cases, path: &str, model: &str) {
    let head = match model {
        "ch/m" => super::super::C_HEAD,
        "rs/m" => super::super::R_HEAD,
        _ => HEAD,
    }
    .replace("先到", "early");
    for mode in [
        "cancel",
        "cut",
        "delta",
        "reason",
        "bare reason",
        "bare stop",
        "bare done",
        "reason and done",
        "complete",
    ] {
        if mode == "reason and done" && path == MSG {
            continue;
        }
        if model != "msg/m" && !matches!(mode, "cancel" | "cut" | "complete") {
            continue;
        }
        let (reply, tx) = stream();
        let tail = reset_tail(mode);
        let bytes = format!("{head}{tail}").into_bytes();
        let offset = bytes.iter().position(|b| !b.is_ascii()).unwrap() + 1;
        for part in [&bytes[..2], &bytes[2..offset], &bytes[offset..]] {
            tx.try_send(Ok(part.to_vec())).unwrap();
        }
        let (first, mut res) = up
            .exchange(g.post(path, &body(path, model, true).to_string()), reply)
            .await;
        assert_eq!(res.status(), 200);
        let mut got = Vec::new();
        let wait = Duration::from_secs(4);
        timeout(wait, async {
            while !String::from_utf8_lossy(&got).contains("early🪶") {
                got.extend(res.chunk().await.unwrap().expect("missing first delta"));
                assert!(got.len() < 32768);
            }
        })
        .await
        .expect("first text waited for EOF");
        if mode == "cancel" {
            drop(res);
            timeout(wait, tx.closed())
                .await
                .expect("upstream survived cancellation");
        } else if mode == "complete" {
            let end = match model {
                "ch/m" => super::super::C_END,
                "rs/m" => super::super::R_END,
                _ => STOP,
            };
            tx.send(Ok(end.as_bytes().to_vec())).await.unwrap();
            let text = timeout(wait, res.text()).await.unwrap().unwrap();
            let marker = match path {
                MSG => "message_stop",
                CHAT => "[DONE]",
                _ => "response.completed",
            };
            assert!(text.contains(marker), "{text}");
        } else {
            tx.send(Err(io::Error::other("reset"))).await.unwrap();
            drop(tx);
            timeout(wait, async {
                // This is the first translated cut. The refusal disables further
                // prefill attempts for msg/m, including subsequent Responses calls.
                if model == "msg/m" && path == CHAT && mode == "cut" {
                    super::super::continuation(up, &first.body, "early🪶", None).await;
                }
                got.extend(res.bytes().await.unwrap());
            })
            .await
            .expect("gateway stalled after Messages reset");
            let s = String::from_utf8(got).unwrap();
            failure(&s, path);
            assert!(s.contains("connection lost mid-reply"), "{s}");
            assert_eq!(s.contains("retained"), mode == "delta");
            if path == MSG {
                assert_eq!(s.contains("end_turn"), mode == "reason");
            }
        }
        up.assert_idle();
        cases.record(format!(
            "Messages first delta then {mode} {path} via {model}"
        ));
    }
}

async fn errors(g: &Gateway, up: &mut Upstream, cases: &mut Cases, path: &str) {
    let ask = |streaming| g.post(path, &body(path, "msg/m", streaming).to_string());
    for (kind, s) in [
        ("eof", HEAD.to_string()),
        (
            "error",
            format!(
                "{HEAD}event: error\ndata: {{\"type\":\"error\",\"error\":{{\"message\":\"no key-msg-test sk-secret01234567890\"}}}}\n\n{STOP}"
            ),
        ),
        (
            "huge",
            format!(
                "{HEAD}data: {{\"error\":{{\"message\":\"key-msg-test {} sk-secret01234567890\"}}}}\n\n{STOP}",
                "z".repeat(95000)
            ),
        ),
    ] {
        for streaming in [true, false] {
            if path == MSG && !streaming {
                continue;
            }
            let (_, res) = up
                .exchange(ask(streaming), reply(200, SSE, s.clone()))
                .await;
            let code = res.status();
            let text = res.text().await.unwrap();
            assert!(
                !text.contains("key-msg-test") && !text.contains("sk-secret") && text.len() < 8192
            );
            if streaming {
                assert_eq!(code, 200);
                failure(&text, path);
            } else {
                assert_eq!(code, 502, "{text}");
                assert!(!text.contains("early"));
            }
            up.assert_idle();
            cases.record(format!(
                "Messages terminal {kind} {path} stream={streaming}"
            ));
        }
    }
    for last in ["data: [DONE]", "data:[DONE]\n\n", "data: [DONE]\n\n"] {
        let (_, res) = up
            .exchange(ask(true), reply(200, SSE, format!("{HEAD}{last}")))
            .await;
        assert_eq!(res.status(), 200);
        let s = res.text().await.unwrap();
        if path == MSG {
            assert!(s.contains("[DONE]") && !s.contains("event: error"), "{s}");
        } else {
            failure(&s, path);
        }
        up.assert_idle();
        cases.record(format!("Messages sentinel {path} {last:?}"));
    }
    if path == MSG {
        for streaming in [true, false] {
            let (_, res) = up
                .exchange(
                    ask(streaming),
                    reply(200, SSE, format!("{HEAD}{STOP}data: [DONE]\n\n")),
                )
                .await;
            assert_eq!(res.headers()["content-type"], SSE);
            let s = res.text().await.unwrap();
            assert!(s.contains("message_stop") && !s.contains("event: error"));
            cases.record(format!("Messages SSE after stop stream={streaming}"));
        }
    }
    for (kind, last) in [("reason", WHY), ("stop", STOP)] {
        let answer = format!(
            "{HEAD}data: {{\"type\":\"future\",\"error\":{{}}}}\n\ndata: junk\n\n{}",
            last.trim_end()
        );
        let (_, r) = up.exchange(ask(true), reply(200, JSON, answer)).await;
        assert_eq!(r.headers()["content-type"], SSE);
        let text = r.text().await.unwrap();
        if path == MSG && kind == "reason" {
            assert!(text.contains("ended before it was complete"));
        } else {
            assert!(
                text.contains("early🪶") && !text.contains("ended before"),
                "{text}"
            );
            assert!(text.contains(match path {
                MSG => "message_stop",
                CHAT => "[DONE]",
                _ => "response.completed",
            }));
        }
        cases.record(format!(
            "Messages unseparated {kind} at clean EOF with wrong MIME {path}"
        ));
    }
}

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for path in [MSG, CHAT, RESPONSES] {
        reset(g, up, cases, path, "msg/m").await;
        errors(g, up, cases, path).await;
    }
    for (model, head) in [
        ("ch/m", super::super::C_HEAD),
        ("rs/m", super::super::R_HEAD),
    ] {
        reset(g, up, cases, MSG, model).await;
        for streaming in [true, false] {
            let answer = format!(
                "{}data: {{\"error\":{{\"message\":\"failed after text\"}}}}\n\n",
                head.replace("先到", "early")
            );
            let (_, res) = up
                .exchange(
                    g.post(MSG, &body(MSG, model, streaming).to_string()),
                    reply(200, SSE, answer),
                )
                .await;
            let status = res.status();
            let s = res.text().await.unwrap();
            if streaming {
                assert_eq!(status, 200);
                failure(&s, MSG);
            } else {
                assert_eq!(status, 502);
                let v: Value = serde_json::from_str(&s).unwrap();
                assert_eq!(v["type"], "error");
                assert!(!s.contains("early"));
            }
            up.assert_idle();
            cases.record(format!(
                "Messages client upstream error {model} stream={streaming}"
            ));
        }
    }
}
