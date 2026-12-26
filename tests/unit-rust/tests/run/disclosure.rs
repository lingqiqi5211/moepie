use super::*;
use moepie_core::access::{FILE_NAME, KeyStore, NewKey};

const CHAT_ERROR: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"}}]}\n\n",
    "data: {\"error\":{\"message\":\"private upstream detail\",\"type\":\"private_kind\"}}\n\n"
);

#[tokio::test]
async fn scoped_stream_errors_hide_provider_details_after_visible_text() {
    let clients = [
        (
            CHAT,
            json!({"model":"b/m","messages":[{"role":"user","content":"hi"}],"stream":true}),
            CHAT_ERROR,
        ),
        (
            "/v1/messages",
            json!({"model":"b/m","max_tokens":80,"messages":[{"role":"user","content":"hi"}],"stream":true}),
            concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"m\"}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
                "event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"private upstream detail\",\"type\":\"private_kind\"}}\n\n"
            ),
        ),
        (
            "/v1/responses",
            json!({"model":"b/m","input":"hi","stream":true}),
            concat!(
                "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"m\"}}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
                "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"message\":\"private upstream detail\",\"code\":\"private_kind\"}}}\n\n"
            ),
        ),
        (
            "/v1beta/models/b/m:streamGenerateContent?alt=sse",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
            concat!(
                "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hello\"}]}}]}\n\n",
                "data: {\"error\":{\"message\":\"private upstream detail\",\"code\":503}}\n\n"
            ),
        ),
    ];
    for (path, body, native) in clients {
        for restricted in [true, false] {
            for translated in [false, true] {
                if path == CHAT && translated {
                    continue;
                }
                let stream = if translated { CHAT_ERROR } else { native };
                let mut r = Rig::configured(
                    &[(200, stream)],
                    |p| {
                        if !translated && path != CHAT {
                            let e = &mut p[1].endpoints;
                            let url = e.chat.take();
                            match path {
                                "/v1/messages" => e.anthropic = url,
                                "/v1/responses" => e.responses = url,
                                _ => e.gemini = url,
                            }
                        }
                    },
                    false,
                )
                .await;
                let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
                let key = keys.add("stream", NewKey::Generated).unwrap();
                let mut who = keys.check(key.secret(), SystemClock.now()).unwrap();
                if restricted {
                    who.models = vec!["b/m".into()];
                }
                let (url, task) = listen(moepie_gateway::routes(
                    r.gateway.authenticated(Arc::new(who)),
                ))
                .await;
                r.tasks.push(task);
                r.url = url;
                let response = r.post(path, body.clone()).await;
                assert_eq!(response.status(), 200, "{path} {:?}", r.keys());
                let text = response.text().await.unwrap();
                assert!(text.contains("hello"), "{path} {text}");
                let event = text
                    .lines()
                    .filter_map(|s| s.strip_prefix("data: "))
                    .filter_map(|s| serde_json::from_str::<Value>(s).ok())
                    .find(|v| !v["error"].is_null() || !v["response"]["error"].is_null())
                    .unwrap_or_else(|| panic!("{path} {text}"));
                let error = if path == "/v1/responses" {
                    &event["response"]["error"]
                } else {
                    &event["error"]
                };
                let want = if restricted {
                    "provider rejected the request"
                } else {
                    "private upstream detail"
                };
                assert_eq!(error["message"], want, "{path} {translated} {text}");
                if restricted {
                    assert!(!text.contains("private"), "{path} {text}");
                }
                assert_eq!(r.keys(), ["b1"]);
            }
        }
    }
}
