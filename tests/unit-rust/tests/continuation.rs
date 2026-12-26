//! Real loopback transport. The Azure host is only a capability hint for a
//! native provider. Both selected endpoints point to the local mock.
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use moepie_core::providers::GatewayConfig;
use serde_json::{Value, json};
use std::{future::IntoFuture, net::SocketAddr, time::Duration};
use tokio::net::TcpListener;

#[test]
fn continuation_writes_the_same_bounded_json_and_stops_at_the_first_error() {
    use moepie_protocol::continuation::Input;
    let q = Input::parse(br#"{"type":"response.create","generate":true,"previous_response_id":"old","input":[1,2],"a\"b":1.00}"#).unwrap();
    let items = [q.fresh().unwrap()];
    let expected = br#"{"input":[1,2],"a\"b":1.00}"#;
    let mut bytes = Vec::new();
    q.write_socket(&items, |chunk| {
        bytes.extend_from_slice(chunk);
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(bytes, expected);
    assert_eq!(q.expand(&items, true, bytes.len()).unwrap(), expected);
    assert!(q.expand(&items, true, bytes.len() - 1).is_none());
    assert_eq!(q.delta("prev",2,1).unwrap(),br#"{"input":[2],"previous_response_id":"prev","a\"b":1.00,"generate":true,"type":"response.create"}"#);
    let mut writes = 0;
    let result = q.write_socket(&items, |_| {
        writes += 1;
        Err("full")
    });
    assert_eq!((writes, result), (1, Err("full")));
    // Escaped field names must stream too, without materializing a quoted
    // string proportional to the size of a client-provided key.
    let result = q.write_socket(&items, |part| {
        if part == br#"\""# {
            return Err("escape");
        }
        Ok(())
    });
    assert_eq!(result, Err("escape"));
}

#[test]
fn null_response_fields_are_empty_but_wrong_types_are_invalid() {
    use moepie_protocol::continuation::Event;
    let e:Event=serde_json::from_str(r#"{"type":"response.completed","output_index":null,"response":{"id":null,"status":null,"object":null}}"#).unwrap();
    let r = e.response.unwrap();
    assert!(r.id.is_empty() && r.status.is_empty() && r.object.is_empty());
    assert_eq!(e.output_index, 0);
    assert!(serde_json::from_str::<Event>(r#"{"response":{"id":1}}"#).is_err());
}

struct Conversation<'a> {
    client: &'a reqwest::Client,
    base: &'a str,
    calls: tokio::sync::mpsc::Receiver<Value>,
}

async fn answer(r: reqwest::Response) -> Value {
    r.error_for_status().unwrap().json::<Value>().await.unwrap()
}

impl Conversation<'_> {
    async fn request(
        &self,
        tag: &str,
        provider: &str,
        prev: &str,
        store: bool,
    ) -> reqwest::Result<reqwest::Response> {
        let mut q = json!({"model":format!("{provider}/m"),"input":format!("question-{tag}"),"instructions":format!("only-{tag}"),"tag":tag,"store":store});
        if !prev.is_empty() {
            q["previous_response_id"] = prev.into();
        }
        let path = if tag == "one" {
            "/responses"
        } else {
            "/v1/responses"
        };
        self.client
            .post(format!("{}{path}", self.base))
            .json(&q)
            .send()
            .await
    }

    async fn native_handles(&mut self) {
        for (tag, prev) in [("one", ""), ("two", "one")] {
            let v = answer(self.request(tag, "native", prev, true).await.unwrap()).await;
            assert_eq!(v["id"], tag);
            let q = self.calls.recv().await.unwrap();
            if prev.is_empty() {
                assert_eq!(q["input"], "question-one");
            } else {
                assert_eq!(q["previous_response_id"], prev);
                assert_eq!(q["input"].as_array().unwrap().len(), 1);
                assert_eq!(q["input"][0]["content"], "question-two");
            }
        }
        assert_eq!(
            self.request("unrelated", "native", "two", true)
                .await
                .unwrap()
                .status(),
            400
        );
        assert_eq!(self.calls.recv().await.unwrap()["tag"], "unrelated");
        answer(self.request("three", "native", "two", true).await.unwrap()).await;
        assert_eq!(
            self.calls.recv().await.unwrap()["previous_response_id"],
            "two"
        );
        let q = self.calls.recv().await.unwrap();
        assert!(q.get("previous_response_id").is_none());
        assert_eq!(q["input"].as_array().unwrap().len(), 5);
        assert_eq!(q["input"][1]["content"][0]["text"], "answer-one");
        assert_eq!(q["input"][3]["content"][0]["text"], "answer-two");
        for (provider, store) in [("other", true), ("native", false)] {
            answer(
                self.request("branch", provider, "three", store)
                    .await
                    .unwrap(),
            )
            .await;
            let q = self.calls.recv().await.unwrap();
            assert!(q.get("previous_response_id").is_none());
            assert_eq!(q["input"].as_array().unwrap().len(), 7);
        }
    }

    async fn translated_history(&mut self) {
        let v = answer(self.request("four", "chat", "three", true).await.unwrap()).await;
        let q = self.calls.recv().await.unwrap().to_string();
        for s in [
            "question-one",
            "answer-two",
            "answer-three",
            "question-four",
            "only-four",
        ] {
            assert!(q.contains(s), "{q}");
        }
        assert!(!q.contains("only-one"));
        let id = v["id"].as_str().unwrap();
        answer(self.request("off", "other", id, false).await.unwrap()).await;
        let q = self.calls.recv().await.unwrap();
        assert_eq!(q["input"].as_array().unwrap().len(), 9);
        assert!(q.to_string().contains("answer-chat"));
        let r = self.request("missing", "chat", "off", true).await.unwrap();
        assert_eq!(r.status(), 400);
        assert_eq!(
            r.json::<Value>().await.unwrap()["error"]["code"],
            "previous_response_not_found"
        );
        let mut previous = String::new();
        for n in 1..=3 {
            let tag = format!("chat-{n}");
            let v = answer(self.request(&tag, "chat", &previous, true).await.unwrap()).await;
            previous = v["id"].as_str().unwrap().to_owned();
            let q = self.calls.recv().await.unwrap();
            let messages = q["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 2 * n);
            assert_eq!(messages[0]["content"], format!("only-{tag}"));
            for i in 1..=n {
                assert_eq!(messages[2 * i - 1]["content"], format!("question-chat-{i}"));
                if i < n {
                    assert_eq!(messages[2 * i]["content"], "answer-chat");
                }
            }
        }
    }

    async fn image_history(&mut self) {
        let image = format!("data:image/png;base64,{}", "A".repeat(256 << 10));
        let original = json!({"model":"native/m", "tag":"image", "input":[{"role":"user", "content":[{"type":"input_image", "image_url":image}]}]});
        let first = self
            .client
            .post(format!("{}/responses", self.base))
            .json(&original)
            .send()
            .await
            .unwrap();
        assert_eq!(answer(first).await["id"], "image");
        assert_eq!(self.calls.recv().await.unwrap()["input"], original["input"]);
        answer(
            self.request("suffix", "native", "image", true)
                .await
                .unwrap(),
        )
        .await;
        let q = self.calls.recv().await.unwrap();
        assert_eq!(q["previous_response_id"], "image");
        assert_eq!(q["input"].as_array().unwrap().len(), 1);
        assert_eq!(q["input"][0]["content"], "question-suffix");
        answer(self.request("whole", "other", "image", true).await.unwrap()).await;
        let q = self.calls.recv().await.unwrap();
        assert_eq!(q["input"][0], original["input"][0]);
        assert!(self.calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn responses_restore_before_translation_and_retry_only_refused_handles() {
    let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", up.local_addr().unwrap());
    let config = json!({"providers":[
        {"id":"native","models":["m"],"responses":endpoint,"chat":"https://fixture.openai.azure.com/v1"},
        {"id":"other","models":["m"],"responses":endpoint},
        {"id":"chat","models":["m"],"chat":endpoint}
    ]});
    let gateway =
        moepie_gateway::router(GatewayConfig::parse(config.to_string().as_bytes()).unwrap())
            .unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let (tx, calls) = tokio::sync::mpsc::channel::<Value>(16);
    let chat = tx.clone();
    let mock=Router::new().route("/v1/responses",post(move |Json(q):Json<Value>|{
        let tx=tx.clone();async move{
            tx.send(q.clone()).await.unwrap();
            if q["previous_response_id"]=="two" {
                let message=if q["tag"]=="unrelated" {"invalid options"}else{"PreviousResponseNotFound"};
                return (StatusCode::BAD_REQUEST,Json(json!({"error":{"message":message}}))).into_response();
            }
            Json(json!({"object":"response","id":q["tag"],"status":"completed","model":"m","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":format!("answer-{}",q["tag"].as_str().unwrap())}]}]})).into_response()
        }
    })).route("/v1/chat/completions",post(move |Json(q):Json<Value>|{
        let tx=chat.clone();async move{
            tx.send(q).await.unwrap();
            ([("content-type","text/event-stream")],"data: {\"choices\":[{\"delta\":{\"content\":\"answer-chat\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
        }
    }));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let run = async {
        let mut conversation = Conversation {
            client: &client,
            base: &base,
            calls,
        };
        conversation.native_handles().await;
        conversation.translated_history().await;
        conversation.image_history().await;
    };
    tokio::select! {
        _=axum::serve(up,mock).into_future()=>panic!("mock stopped"),
        _=axum::serve(server,gateway.into_make_service_with_connect_info::<SocketAddr>()).into_future()=>panic!("gateway stopped"),
        result=tokio::time::timeout(Duration::from_secs(10),run)=>result.expect("continuation stalled"),
    }
}
