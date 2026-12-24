use super::{CHAT, Cases, Gateway, Upstream, Value, json, reply};
use axum::response::Response;

macro_rules! wire {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../../fixtures/gateway-0.1.17/protocols/",
            $name
        ))
        .as_slice()
    };
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) enum Protocol {
    Chat,
    Responses,
    Anthropic,
    Gemini,
}
use Protocol::*;
const ALL: [Protocol; 4] = [Chat, Responses, Anthropic, Gemini];

impl Protocol {
    pub(super) fn model(self) -> &'static str {
        match self {
            Chat => "chat/m1",
            Responses => "responses/m1",
            Anthropic => "anthropic/m1",
            Gemini => "gen/m1",
        }
    }

    pub(super) fn path(self, model: &str, stream: bool) -> String {
        match self {
            Chat => CHAT.into(),
            Responses => "/v1/responses".into(),
            Anthropic => "/v1/messages".into(),
            Gemini if stream => format!("/v1beta/models/{model}:streamGenerateContent?alt=sse"),
            Gemini => format!("/v1beta/models/{model}:generateContent"),
        }
    }

    pub(super) fn input(self, model: &str, stream: bool) -> Value {
        let mut body = match self {
            Chat | Anthropic => {
                json!({"model":model, "messages":[{"role":"user","content":"Say hi"}]})
            }
            Responses => json!({"model":model,"input":"Say hi"}),
            Gemini => return json!({"contents":[{"role":"user","parts":[{"text":"Say hi"}]}]}),
        };
        if self == Anthropic {
            body["max_tokens"] = json!(72);
        }
        if stream {
            body["stream"] = json!(true);
        }
        body
    }

    pub(super) fn mock(self, stream: bool) -> Response {
        let data = match (self, stream) {
            (Chat, false) => wire!("up-chat.json"),
            (Chat, true) => wire!("up-chat.sse"),
            (Responses, false) => wire!("up-responses.json"),
            (Responses, true) => wire!("up-responses.sse"),
            (Anthropic, false) => wire!("up-anthropic.json"),
            (Anthropic, true) => wire!("up-anthropic.sse"),
            (Gemini, true) => wire!("up-gemini.sse"),
            (Gemini, false) => unreachable!("the reference always streams Gemini upstream"),
        };
        reply(
            200,
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
            data,
        )
    }

    fn native(self, stream: bool) -> Option<&'static [u8]> {
        Some(match (self, stream) {
            (Chat, false) => wire!("client-chat.json"),
            (Chat, true) => wire!("client-chat.sse"),
            (Responses, false) => wire!("client-responses.json"),
            (Responses, true) => wire!("client-responses.sse"),
            (Anthropic, false) => wire!("client-anthropic.json"),
            (Anthropic, true) => wire!("client-anthropic.sse"),
            (Gemini, true) => wire!("client-gemini.sse"),
            (Gemini, false) => return None,
        })
    }

    fn check_request(self, source: Protocol, request: &Value, stream: bool) {
        if self != Gemini {
            assert_eq!(request["model"], "m1");
            assert_eq!(request["stream"].as_bool().unwrap_or(false), stream);
        }
        let pointer = match self {
            Chat => "/messages/0/content",
            Responses if source == Responses => "/input",
            Responses => "/input/0/content/0/text",
            Anthropic if source == Anthropic => "/messages/0/content",
            Anthropic => "/messages/0/content/0/text",
            Gemini => "/contents/0/parts/0/text",
        };
        assert_eq!(
            request.pointer(pointer),
            Some(&json!("Say hi")),
            "{source:?} -> {self:?}: {request}"
        );
        if source == Anthropic {
            let max = match self {
                Chat | Anthropic => "/max_tokens",
                Responses => "/max_output_tokens",
                Gemini => "/generationConfig/maxOutputTokens",
            };
            assert_eq!(request.pointer(max), Some(&json!(72)));
        }
        match self {
            Chat if source != Chat => assert_eq!(request["stream_options"]["include_usage"], true),
            Anthropic if source == Anthropic => assert_eq!(request["thinking"]["type"], "disabled"),
            Anthropic => assert_eq!(
                request["messages"][0]["content"][0]["cache_control"]["type"],
                "ephemeral"
            ),
            Responses if source != Responses => assert_eq!(request["store"], false),
            _ => {}
        }
    }

    fn check_json(self, data: &[u8], model: &str) {
        let v: Value = serde_json::from_slice(data).unwrap();
        let (text, finish, reason) = match self {
            Chat => (
                "/choices/0/message/content",
                "/choices/0/finish_reason",
                "stop",
            ),
            Responses => ("/output/0/content/0/text", "/status", "completed"),
            Anthropic => ("/content/0/text", "/stop_reason", "end_turn"),
            Gemini => (
                "/candidates/0/content/parts/0/text",
                "/candidates/0/finishReason",
                "STOP",
            ),
        };
        assert_eq!(
            v[if self == Gemini {
                "modelVersion"
            } else {
                "model"
            }],
            model
        );
        assert_eq!(v.pointer(text), Some(&json!("hello!")));
        assert_eq!(v.pointer(finish), Some(&json!(reason)));
    }

    fn check_stream(self, data: &[u8], model: &str) {
        let text = std::str::from_utf8(data).unwrap();
        let chunks: Vec<_> = text
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .collect();
        let events: Vec<Value> = chunks
            .iter()
            .filter(|s| **s != "[DONE]")
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        let last = events.last().unwrap();
        let (model_field, delta) = match self {
            Chat => {
                assert_eq!(chunks.last(), Some(&"[DONE]"));
                assert!(
                    events
                        .iter()
                        .any(|v| v["choices"][0]["finish_reason"] == "stop")
                );
                ("/model", "/choices/0/delta/content")
            }
            Responses => {
                assert_eq!(events[0]["type"], "response.created");
                assert_eq!(last["type"], "response.completed");
                ("/response/model", "/delta")
            }
            Anthropic => {
                assert_eq!(events[0]["type"], "message_start");
                assert_eq!(last["type"], "message_stop");
                ("/message/model", "/delta/text")
            }
            Gemini => {
                assert_eq!(last["candidates"][0]["finishReason"], "STOP");
                ("/modelVersion", "/candidates/0/content/parts/0/text")
            }
        };
        assert!(
            events
                .iter()
                .any(|v| v.pointer(model_field) == Some(&json!(model)))
        );
        let value: String = events
            .iter()
            .filter_map(|v| v.pointer(delta)?.as_str())
            .collect();
        assert_eq!(value, "hello!");
    }
}

pub(super) async fn matrix(g: &Gateway, up: &mut Upstream, cases: &mut Cases, shared: bool) {
    for source in ALL {
        for dest in ALL {
            let implemented = source != Gemini && dest != Gemini;
            if shared != implemented {
                continue;
            }
            let model = dest.model();
            for stream in [false, true] {
                let name = format!("{source:?} -> {dest:?}, stream={stream}");
                let request = g.post(
                    &source.path(model, stream),
                    &source.input(model, stream).to_string(),
                );
                let upstream_stream = stream || source != dest || dest == Gemini;
                let (call, r) = up.exchange(request, dest.mock(upstream_stream)).await;
                assert_eq!(
                    call.uri.to_string(),
                    dest.path("m1", upstream_stream),
                    "{name}"
                );
                match dest {
                    Gemini => assert_eq!(call.headers["x-goog-api-key"], "provider-gemini"),
                    Anthropic => {
                        assert_eq!(call.headers["x-api-key"], "provider-anthropic");
                        assert_eq!(call.headers["authorization"], "Bearer provider-anthropic");
                        assert_eq!(call.headers["anthropic-version"], "2023-06-01");
                    }
                    Chat => assert_eq!(call.headers["authorization"], "Bearer provider-chat"),
                    Responses => {
                        assert_eq!(call.headers["authorization"], "Bearer provider-responses")
                    }
                }
                dest.check_request(
                    source,
                    &serde_json::from_slice(&call.body).unwrap(),
                    upstream_stream,
                );
                assert_eq!(r.status(), 200, "{name}");
                let mime = if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                };
                assert!(
                    r.headers()["content-type"]
                        .to_str()
                        .unwrap()
                        .starts_with(mime)
                );
                let bytes = r.bytes().await.unwrap();
                if source == dest
                    && let Some(golden) = source.native(stream)
                {
                    assert_eq!(bytes.as_ref(), golden, "{name}");
                }
                if stream {
                    source.check_stream(&bytes, model);
                } else {
                    source.check_json(&bytes, model);
                }
                cases.record(name);
            }
        }
    }
}

pub(super) async fn ollama(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for path in ["/api/chat", "/api/generate"] {
        let chat = path == "/api/chat";
        for stream in [false, true] {
            let mut body = if chat {
                Chat.input(Chat.model(), false)
            } else {
                json!({"model":Chat.model(),"prompt":"Say hi"})
            };
            body["stream"] = json!(stream);
            let (call, r) = up
                .exchange(g.post(path, &body.to_string()), Chat.mock(stream))
                .await;
            let sent: Value = serde_json::from_slice(&call.body).unwrap();
            assert_eq!(call.uri, CHAT);
            assert_eq!(sent["messages"][0]["content"], "Say hi");
            assert_eq!(sent["stream"], stream);
            assert_eq!(r.status(), 200);
            let rows: Vec<Value> = r
                .text()
                .await
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            assert_eq!(rows.len(), if stream { 2 } else { 1 });
            let text = if chat {
                "/message/content"
            } else {
                "/response"
            };
            assert_eq!(rows[0].pointer(text), Some(&json!("hello!")));
            assert_eq!(rows[0]["done"], !stream);
            assert_eq!(rows.last().unwrap()["done_reason"], "stop");
            cases.record(format!("Ollama {path} stream={stream}"));
        }
    }
}
