//! One isolated upstream per case. Withhold its headers until the client
//! has actually read the comments. Buffered output cannot pass this check.
use super::{Cases, Gateway, Target, Upstream, Value, catalog, json, protocols::Protocol, reply};
use Protocol::{Anthropic, Chat, Gemini, Responses};
use futures_util::{FutureExt, future::join_all};
use reqwest::{RequestBuilder, Response};
use std::{panic::AssertUnwindSafe, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};

const WAIT: Duration = Duration::from_secs(8);
const COMMENT: &[u8] = b": keepalive\n";

#[derive(Clone, Copy, Debug)]
enum Scenario {
    Headers(Protocol),
    Buffered(Protocol),
    Queued,
    Fallback,
    Failed,
    Early,
}
use Scenario::*;

impl Scenario {
    fn protocol(self) -> Protocol {
        match self {
            Headers(p) | Buffered(p) => p,
            _ => Chat,
        }
    }
    fn routed(self) -> bool {
        matches!(self, Queued | Fallback)
    }
}

struct Case {
    scenario: Scenario,
    model: String,
    up: Upstream,
}

pub(crate) async fn waiting(target: &Target, cases: &mut Cases) {
    let mut normal = vec![];
    let mut routed = vec![];
    let mut tests = vec![];
    for scenario in [
        Headers(Chat),
        Headers(Responses),
        Headers(Anthropic),
        Headers(Gemini),
        Buffered(Chat),
        Buffered(Responses),
        Buffered(Anthropic),
        Buffered(Gemini),
        Queued,
        Fallback,
        Failed,
        Early,
    ] {
        let up = Upstream::start().await;
        let id = format!("wait{}", tests.len());
        let source = scenario.protocol().model().split_once('/').unwrap().0;
        let mut provider = catalog(&up.url)
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == source)
            .unwrap()
            .clone();
        provider["id"] = json!(id);
        provider["name"] = json!(id);
        provider["key"] = json!(id);
        match scenario {
            Queued => provider["maxConcurrency"] = json!(1),
            Fallback => {
                provider["fallback"] = json!(["spare/m2"]);
                routed.push(json!({"id":"spare","name":"Spare","models":["m2"],
                    "key":"backup", "chat":format!("{}/v1", up.url)}));
            }
            _ => {}
        }
        if scenario.routed() {
            routed.push(provider);
        } else {
            normal.push(provider);
        }
        tests.push(Case {
            scenario,
            model: format!("{id}/m1"),
            up,
        });
    }
    let configured = target.routed(Value::Array(routed)).await;
    let cli = target.launch(Value::Array(normal), None, false).await;
    let start = Instant::now();
    let checks = tests.into_iter().map(|test| {
        let gateway = if test.scenario.routed() {
            &configured
        } else {
            &cli
        };
        async move {
            let name = format!("waiting {:?}", test.scenario);
            let check = timeout(Duration::from_secs(24), test.run(gateway));
            (name, AssertUnwindSafe(check).catch_unwind().await)
        }
    });
    let mut failed = vec![];
    for (name, outcome) in join_all(checks).await {
        match outcome {
            Ok(Ok(())) => cases.record(name),
            Ok(Err(_)) => failed.push(format!("{name} timed out")),
            Err(_) => failed.push(name),
        }
    }
    eprintln!("waiting scenarios in {:.2?}", start.elapsed());
    assert!(failed.is_empty(), "failed waiting checks: {failed:?}");
}

// Keep the reference's same-provider retries and patience window out of
// the timing check. A second provider remains eligible immediately.
fn refusal(code: u16, message: &str) -> axum::response::Response {
    let mut error = reply(
        code,
        "application/json",
        json!({"error":{"message":message}}).to_string(),
    );
    error
        .headers_mut()
        .insert("retry-after", "120".parse().unwrap());
    error
}

impl Case {
    fn request(&self, g: &Gateway, stream: bool) -> RequestBuilder {
        let p = self.scenario.protocol();
        g.post(
            &p.path(&self.model, stream),
            &p.input(&self.model, stream).to_string(),
        )
        .timeout(Duration::from_secs(23))
    }

    async fn run(mut self, g: &Gateway) {
        match self.scenario {
            Headers(Gemini) | Buffered(_) => self.silent(g).await,
            Early => self.early(g).await,
            Queued => self.queue(g).await,
            _ => self.delayed(g).await,
        }
        self.up.stop().await;
    }

    async fn delayed(&mut self, g: &Gateway) {
        let p = self.scenario.protocol();
        let start = Instant::now();
        let client = tokio::spawn(self.request(g, true).send());
        let (call, send) = self.up.pending().await;
        let release = Instant::now() + WAIT;
        assert_eq!(call.uri.to_string(), p.path("m1", true));
        let repeat = matches!(self.scenario, Headers(_));
        let response = comments(client, start, repeat).await;
        if repeat {
            // The reference checks timers once a second. Do not race its
            // second tick by answering unconditionally at exactly 8 seconds.
            sleep_until(release).await;
            send.send(p.mock(true)).unwrap();
        } else {
            send.send(refusal(500, "Internal server error")).unwrap();
            if matches!(self.scenario, Fallback) {
                assert_eq!(
                    call.headers["authorization"],
                    format!("Bearer {}", self.model.split_once('/').unwrap().0)
                );
                let backup = self.up.answer(Chat.mock(true)).await;
                assert_eq!(backup.headers["authorization"], "Bearer backup");
                assert_eq!(
                    serde_json::from_slice::<Value>(&backup.body).unwrap()["model"],
                    "m2"
                );
            }
        }
        let body = response.bytes().await.unwrap();
        if matches!(self.scenario, Failed) {
            let text = std::str::from_utf8(&body).unwrap();
            let mut events = text
                .lines()
                .filter_map(|s| s.strip_prefix("data: "))
                .map(|s| serde_json::from_str::<Value>(s).unwrap());
            let event = events.next_back().expect("missing in-band error");
            // Chat may open the assistant turn before reporting the error.
            for opening in events {
                let choice = &opening["choices"][0];
                assert_eq!(choice["delta"]["role"], "assistant");
                assert_eq!(choice["delta"]["content"], "");
                assert!(choice["finish_reason"].is_null());
            }
            assert_eq!(event["error"]["type"], "api_error", "{text}");
            assert!(
                event["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Internal server error"),
                "{text}"
            );
            assert!(!text.contains("[DONE]") && event.get("choices").is_none());
        } else {
            p.check_stream(&body, &self.model);
        }
    }

    async fn queue(&mut self, g: &Gateway) {
        let first = tokio::spawn(self.request(g, false).send());
        let (call, release) = self.up.pending().await;
        let start = Instant::now();
        let second = tokio::spawn(self.request(g, true).send());
        let response = comments(second, start, true).await;
        sleep_until(start + WAIT).await;
        self.up.assert_idle();
        release.send(Chat.mock(false)).unwrap();
        let next = self.up.answer(Chat.mock(true)).await;
        assert_eq!(call.headers["authorization"], next.headers["authorization"]);
        assert_eq!(
            serde_json::from_slice::<Value>(&next.body).unwrap()["stream"],
            true
        );
        let held = first.await.unwrap().unwrap();
        assert_eq!(held.status(), 200);
        Chat.check_json(&held.bytes().await.unwrap(), &self.model);
        Chat.check_stream(&response.bytes().await.unwrap(), &self.model);
    }

    async fn early(&mut self, g: &Gateway) {
        let error = refusal(429, "slow down");
        let (_, r) = self.up.exchange(self.request(g, true), error).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()["retry-after"], "120");
        let body = r.json::<Value>().await.unwrap();
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("slow down")
        );
    }

    // Observe the first byte, including partial headers. HTTP/1.0 lets the
    // connection close delimit the final body without decoding chunks.
    async fn silent(&mut self, g: &Gateway) {
        let p = self.scenario.protocol();
        let stream = matches!(self.scenario, Headers(_));
        let path = p.path(&self.model, stream);
        let body = p.input(&self.model, stream).to_string();
        let host = g.address();
        let mut socket = TcpStream::connect(host).await.unwrap();
        let wire = format!(
            "POST {path} HTTP/1.0\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(wire.as_bytes()).await.unwrap();
        let (_, send) = self.up.pending().await;
        let mut peek = [0];
        tokio::select! {
            biased;
            n = socket.peek(&mut peek) => panic!("{:?} sent early bytes or closed: {n:?}",self.scenario),
            _ = sleep(WAIT) => (),
        }
        send.send(p.mock(p == Gemini)).unwrap();
        let mut raw = Vec::new();
        socket.take(1 << 20).read_to_end(&mut raw).await.unwrap();
        let (head, body) = std::str::from_utf8(&raw)
            .unwrap()
            .split_once("\r\n\r\n")
            .unwrap();
        assert_eq!(head.split_whitespace().nth(1), Some("200"), "{head}");
        assert!(!body.contains(": keepalive"));
        if stream {
            p.check_stream(body.as_bytes(), &self.model);
        } else {
            p.check_json(body.as_bytes(), &self.model);
        }
    }
}

async fn comments(
    client: tokio::task::JoinHandle<reqwest::Result<Response>>,
    start: Instant,
    repeat: bool,
) -> Response {
    let deadline = start + Duration::from_secs(7);
    let mut response = timeout_at(deadline, client)
        .await
        .expect("no headers before upstream release")
        .unwrap()
        .unwrap();
    let headers = start.elapsed();
    assert!(
        headers >= Duration::from_secs(2),
        "headers too early: {headers:?}"
    );
    assert_eq!(response.status(), 200);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    timeout_at(deadline, comment(&mut response))
        .await
        .expect("no first comment before release");
    let first = Instant::now();
    if repeat {
        timeout(Duration::from_secs(10), comment(&mut response))
            .await
            .expect("missing second comment");
        let gap = first.elapsed();
        assert!(gap >= Duration::from_secs(3), "comments too close: {gap:?}");
        eprintln!(
            "headers {headers:.2?}, first {:.2?}, gap {gap:.2?}",
            first - start
        );
    }
    response
}

async fn comment(response: &mut Response) {
    let mut left = COMMENT;
    while !left.is_empty() {
        let bytes = response
            .chunk()
            .await
            .unwrap()
            .expect("stream ended before keepalive");
        left = left
            .strip_prefix(bytes.as_ref())
            .unwrap_or_else(|| panic!("expected only keepalive, got {bytes:?}"));
    }
}
