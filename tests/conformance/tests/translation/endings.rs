//! Contract checks shared with the pinned 0.1.17 executable.
use super::{
    C_END, C_HEAD, CHAT, Cases, End, Gateway, R_END, R_HEAD, RESPONSES, Target, Upstream,
    exercise_stream, launch, request,
};
use axum::{body::Body, response::Response};
use serde_json::{Value, json};

const SSE: &str = "text/event-stream";
pub(super) const C_ERROR: &str =
    "data: {\"error\":{\"message\":\"quota is gone\",\"code\":\"insufficient_quota\"}}\n\n";
pub(super) const R_ERROR: &str = "event: response.failed\ndata: {\"type\":\"response.failed\",\"sequence_number\":4,\"response\":{\"id\":\"resp_before\",\"object\":\"response\",\"created_at\":1234,\"model\":\"m\",\"output\":[],\"status\":\"failed\",\"error\":{\"code\":\"insufficient_quota\",\"message\":\"quota is gone\"}}}\n\n";

pub(super) fn failure(text: &str, path: &str, model: &str, reason: &str, cut: bool) {
    assert!(text.contains("先到🪶"), "{text}");
    assert!(
        !text.contains("response.completed") && !text.contains("\"finish_reason\":\"stop\""),
        "{text}"
    );
    let done = cut && path == CHAT && model.starts_with("chat/");
    assert_eq!(text.contains("[DONE]"), done, "{text}");
    if done {
        assert!(text.ends_with("data: [DONE]\n\n"));
    }
    let normalized = text.replace("\r\n", "\n");
    let events: Vec<Value> = normalized
        .split("\n\n")
        .filter_map(|record| {
            let data = record
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .collect::<Vec<_>>()
                .join("\n");
            if data.is_empty() || data.trim() == "[DONE]" {
                return None;
            }
            Some(
                serde_json::from_str(&data).unwrap_or_else(|_| panic!("bad SSE record {record:?}")),
            )
        })
        .collect();
    let last = events.last().unwrap();
    let error = if path == CHAT {
        &last["error"]
    } else {
        assert_eq!(last["type"], "response.failed", "{text}");
        let response = &last["response"];
        let start = &events[0]["response"];
        assert_eq!(response["id"], start["id"]);
        assert!(!response["id"].as_str().unwrap().is_empty());
        assert_eq!(response["model"], model);
        assert_eq!(response["object"], "response");
        assert!(response["output"].is_array());
        if model.starts_with("chat/") {
            assert_eq!(response["output"][0]["content"][0]["text"], "先到🪶");
        }
        assert_eq!(response["created_at"], start["created_at"]);
        assert!(response["created_at"].as_u64().unwrap() > 0);
        assert_eq!(response["status"], "failed");
        let previous = &events[events.len() - 2];
        assert_eq!(
            last["sequence_number"],
            previous["sequence_number"].as_u64().unwrap() + 1
        );
        &response["error"]
    };
    assert!(
        error["message"].as_str().unwrap().contains(reason),
        "{text}"
    );
}

pub(super) struct Route<'a> {
    path: &'a str,
    model: &'a str,
    streaming: bool,
}
impl<'a> Route<'a> {
    pub(super) fn new(path: &'a str, model: &'a str, streaming: bool) -> Self {
        Self {
            path,
            model,
            streaming,
        }
    }
}

pub(super) async fn send(
    g: &Gateway,
    up: &mut Upstream,
    route: Route<'_>,
    mime: Option<&str>,
    data: String,
) -> reqwest::Response {
    let Route {
        path,
        model,
        streaming,
    } = route;
    let mut reply = Response::builder();
    if let Some(mime) = mime {
        reply = reply.header("content-type", mime);
    }
    let (_, response) = up
        .exchange(
            g.post(path, &request(path, model, streaming)),
            reply.body(Body::from(data)).unwrap(),
        )
        .await;
    response
}

async fn initial_rejections(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    for (status, detail) in [
        (
            400,
            json!({"type":"invalid_request_error","code":"context_length_exceeded","param":"input","message":"Your input exceeds the context window of this model."}),
        ),
        (402, json!({"message":"Insufficient balance"})),
        (
            429,
            json!({"type":"usage_limit_reached","message":"The usage limit has been reached"}),
        ),
        (429, json!({"message":"额度已用完"})),
    ] {
        let fresh = launch(target, up).await;
        let data = json!({"type":"error", "error":detail});
        let r = send(
            &fresh,
            up,
            Route::new(CHAT, "resp/m", false),
            Some(SSE),
            format!("data: {data}\n\n"),
        )
        .await;
        assert_eq!(r.status(), status, "{detail}");
        let result = r.json::<Value>().await.unwrap();
        let message = detail["message"].as_str().unwrap();
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message)
        );
        if status == 400 {
            assert_eq!(result["error"]["code"], detail["code"]);
            assert_eq!(result["error"]["param"], detail["param"]);
        }
        cases.record(format!("initial SSE rejection {status} {message}"));
    }
}

async fn interruptions(
    target: &Target,
    up: &mut Upstream,
    cases: &mut Cases,
    path: &str,
    model: &str,
) {
    let chat = model.starts_with("chat/");
    // Failures may rest a provider in the reference gateway. Give each
    // interruption a fresh process, independent of routing or cooldowns.
    let ends = if (path == CHAT) == chat {
        // Native 0.1.17 waits for upstream HTTP EOF even after the marker.
        &[End::Eof, End::Disconnect, End::Cancel][..]
    } else {
        &[End::Complete, End::Eof, End::Disconnect, End::Cancel][..]
    };
    for &end in ends {
        let fresh = launch(target, up).await;
        exercise_stream(&fresh, up, path, model, end).await;
        cases.record(format!("{path} via {model} first delta then {end:?}"));
    }
    if chat && path == CHAT {
        let fresh = launch(target, up).await;
        exercise_stream(&fresh, up, path, model, End::CutAfterJson).await;
        cases.record("native Chat reset preserves unterminated whole JSON".into());
    }
}

async fn translated_events(
    g: &Gateway,
    up: &mut Upstream,
    cases: &mut Cases,
    path: &str,
    model: &str,
) {
    let chat = model.starts_with("chat/");
    let (head, tail) = if chat {
        (C_HEAD, C_END)
    } else {
        (R_HEAD, R_END)
    };
    let terminal = if path == CHAT {
        "[DONE]"
    } else {
        "response.completed"
    };
    for mime in [None, Some("application/json"), Some("text/plain")] {
        let r = send(
            g,
            up,
            Route::new(path, model, true),
            mime,
            format!("{head}{tail}"),
        )
        .await;
        assert_eq!(r.status(), 200);
        assert!(
            r.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with(SSE)
        );
        let text = r.text().await.unwrap();
        assert!(text.contains("先到🪶") && text.contains(terminal), "{text}");
        cases.record(format!("{path} detects SSE under {mime:?}"));
    }
    let noise = if chat {
        "data: {\"type\":\"ping\"}\n\ndata: {\"choices\":null}\n\n"
    } else {
        "data: {\"x\":1}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"lost\",\"output_index\":7,\"delta\":\"bad\"}\n\n"
    };
    let r = send(
        g,
        up,
        Route::new(path, model, false),
        Some(SSE),
        format!("{head}data: not-json\n\n{noise}{head}{tail}"),
    )
    .await;
    assert_eq!(r.status(), 200);
    let json = r.json::<Value>().await.unwrap();
    let text = if chat {
        &json["output"][0]["content"][0]["text"]
    } else {
        &json["choices"][0]["message"]["content"]
    };
    assert_eq!(text, "先到🪶先到🪶");
    cases.record(format!("{path} skips unknown records between deltas"));
    if chat {
        let r = send(
            g,
            up,
            Route::new(path, model, false),
            Some(SSE),
            head.into(),
        )
        .await;
        assert_eq!(r.status(), 200);
        assert_eq!(
            r.json::<Value>().await.unwrap()["output"][0]["content"][0]["text"],
            "先到🪶"
        );
        cases.record("Chat EOF without finish or DONE collects JSON".into());
    }
}

pub(super) async fn exercise(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    initial_rejections(target, up, cases).await;
    for (path, model) in [
        (CHAT, "resp/m"),
        (RESPONSES, "chat/m"),
        (RESPONSES, "resp/m"),
        (CHAT, "chat/m"),
    ] {
        let chat = model.starts_with("chat/");
        let (head, tail, error) = if chat {
            (C_HEAD, C_END, C_ERROR)
        } else {
            (R_HEAD, R_END, R_ERROR)
        };
        let g = launch(target, up).await;
        let terminal = if path == CHAT {
            "[DONE]"
        } else {
            "response.completed"
        };
        let r = send(
            &g,
            up,
            Route::new(path, model, true),
            Some(SSE),
            format!("{head}{}", tail.trim_end()),
        )
        .await;
        assert_eq!(r.status(), 200);
        let text = r.text().await.unwrap();
        assert!(
            text.contains("先到🪶") && text.contains(terminal) && !text.contains("response.failed"),
            "{text}"
        );
        cases.record(format!("{path} via {model} bare final record"));
        if (path == CHAT) != chat {
            translated_events(&g, up, cases, path, model).await;
            let fresh = launch(target, up).await;
            let r = send(
                &fresh,
                up,
                Route::new(path, model, false),
                Some(SSE),
                error.into(),
            )
            .await;
            assert_eq!(r.status(), 429);
            let json = r.json::<Value>().await.unwrap();
            assert!(
                json["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("quota is gone")
            );
            cases.record(format!("{path} initial SSE quota refusal"));
        }
        interruptions(target, up, cases, path, model).await;
        // One upstream body frame: the test reads bytes through HTTP to EOF,
        // so a dropped prefix or an aborted chunked response fails here.
        let r = send(
            &g,
            up,
            Route::new(path, model, true),
            Some(SSE),
            format!("{head}{error}"),
        )
        .await;
        assert_eq!(r.status(), 200);
        failure(
            &r.text().await.unwrap(),
            path,
            model,
            "quota is gone",
            false,
        );
        up.assert_idle();
        cases.record(format!("{path} via {model} same block delta and error"));
    }
}
