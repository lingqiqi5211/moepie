//! Loopback tests with an independently driven Gemini endpoint. All keys
//! and signature bytes here are synthetic.
use super::*;
mod endings;
mod interactions;
mod requests;
mod signatures;

const MSG: &str = "/v1/messages";
const GEN: &str = "/v1beta/models/gen/m:generateContent";
const SSE: &str = "text/event-stream";
const Q: &str = r#"{"contents":[{"role":"user","parts":[{"text":"问好ab"}]}]}"#;
const HEAD: &str = "data: {\"responseId\":\"abc\",\"modelVersion\":\"m\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"先到🪶\"}]}}]}\r\n\r\n";
const STOP: &str = "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n";
const PATHS: [&str; 4] = [CHAT, RESPONSES, MSG, GEN];

fn sse(body: impl Into<Body>) -> Response {
    Response::builder()
        .header("content-type", SSE)
        .body(body.into())
        .unwrap()
}
fn ask(g: &Gateway, path: &str, model: &str, stream: bool) -> reqwest::RequestBuilder {
    if path == GEN {
        let method = if stream {
            "streamGenerateContent"
        } else {
            "generateContent"
        };
        g.post(&format!("/v1beta/models/{model}:{method}"), Q)
    } else if path == MSG {
        g.post(path,&json!({"model":model,"stream":stream,"max_tokens":1024,"messages":[{"role":"user","content":"ping"}]}).to_string())
    } else {
        g.post(path, &request(path, model, stream))
    }
}
fn frames(s: &str) -> Vec<Value> {
    s.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter(|d| d.trim() != "[DONE]")
        .map(|d| serde_json::from_str(d).unwrap())
        .collect()
}
async fn launch(target: &Target, up: &Upstream) -> Gateway {
    let base = format!("{}/v1", up.url);
    target.launch(json!([
        {"id":"gen","name":"TestGem","key":"test-gem-key","gemini":up.url,"models":["m","vendor/tag:abc","gemini-3-pro"]},
        {"id":"both","name":"Both","key":"test-both","chat":base,"gemini":format!("{}/v1beta",up.url),"models":["m"]},
        {"id":"ch","name":"Chat","key":"test-chat","chat":base,"models":["m"]},
        {"id":"rs","name":"Resp","key":"test-resp","responses":base,"models":["m"]},
        {"id":"msg","name":"Msg","key":"test-msg","anthropic":up.url,"models":["m"]}
    ]),None,false).await
}

async fn count_and_discover(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for wrapped in [false, true] {
        let body = if wrapped {
            format!(r#"{{"generateContentRequest":{Q}}}"#)
        } else {
            Q.into()
        };
        let v = object(
            g.post("/v1beta/models/unknown:countTokens", &body),
            200,
            "local count",
        )
        .await;
        assert_eq!(v, json!({"totalTokens":2}));
        up.assert_idle();
        cases.record(format!(
            "Gemini UTF-8 count without model wrapped={wrapped}"
        ));
    }
    let list = object(g.get("/v1beta/models"), 200, "Gemini list").await;
    let gem = list["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "models/gen/m")
        .unwrap();
    assert_eq!(
        gem["supportedGenerationMethods"],
        json!(["generateContent", "streamGenerateContent", "countTokens"])
    );
    assert_eq!(gem["displayName"], "m");
    assert!(!list.to_string().contains("test-gem-key"));
    let info = object(g.get("/v1/models/both/m"), 200, "mixed endpoint").await;
    assert_eq!(info["native_endpoints"], json!([CHAT]));
    cases.record("Gemini generation methods and mixed catalog".into());
}

pub(super) async fn shared(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = launch(target, up).await;
    count_and_discover(&g, up, cases).await;
    let query = ask(&g, GEN, "gen/vendor/tag:abc", true)
        .bearer_auth("test-caller")
        .header("x-goog-api-key", "test-caller");
    let (sent, res) = up.exchange(query, sse(format!("{HEAD}{STOP}"))).await;
    assert_eq!(
        sent.uri,
        "/v1beta/models/vendor%2Ftag:abc:streamGenerateContent?alt=sse"
    );
    assert_eq!(sent.headers["x-goog-api-key"], "test-gem-key");
    assert!(!sent.headers.contains_key("authorization"));
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with(SSE)
    );
    assert_eq!(
        frames(&res.text().await.unwrap())[0]["modelVersion"],
        "gen/vendor/tag:abc"
    );
    cases.record("Gemini slash and tag without alt uses SSE and provider key".into());
    for (stream, image) in [(true, false), (false, false), (false, true)] {
        let mut q: Value = serde_json::from_str(Q).unwrap();
        let conf = json!({"aspectRatio":"4:3","imageSize":"1K"});
        if image {
            q["generationConfig"]["imageConfig"] = conf.clone();
        }
        let method = if stream {
            "streamGenerateContent"
        } else {
            "generateContent"
        };
        let req = g.post(&format!("/v1beta/models/both/m:{method}"), &q.to_string());
        let answer = if stream || image {
            format!("{HEAD}{STOP}")
        } else {
            format!("{C_HEAD}{C_END}")
        };
        let (sent, res) = up.exchange(req, sse(answer)).await;
        assert_eq!(
            sent.uri,
            if stream || image {
                "/v1beta/models/m:streamGenerateContent?alt=sse"
            } else {
                CHAT
            }
        );
        if image {
            let body: Value = serde_json::from_slice(&sent.body).unwrap();
            assert_eq!(body["generationConfig"]["imageConfig"], conf);
        }
        assert_eq!(res.status(), 200);
        assert!(res.text().await.unwrap().contains("先到🪶"));
        cases.record(format!(
            "Gemini selection stream={stream} imageConfig={image}"
        ));
    }
    signatures::replay(&g, up, cases).await;
    let (_, r) = up.exchange(ask(&g, GEN, "gen/m", true), sse(HEAD)).await;
    assert_eq!(r.status(), 200);
    let s = r.text().await.unwrap();
    assert!(!s.contains("event:") && s.contains("先到🪶"));
    let errors = frames(&s);
    assert_eq!(
        errors.last().unwrap()["error"],
        json!({"code":502,"status":"UNAVAILABLE","message":"TestGem: the reply ended before it was complete"})
    );
    cases.record("Gemini relay cut before finishReason".into());
    requests::shared(&g, up, cases).await;
    interactions::shared(&g, up, cases).await;
    interactions::typed_fields(&g, up, cases).await;
}

pub(super) async fn local(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = launch(target, up).await;
    signatures::storage(&g, up, cases).await;
    endings::exercise(&g, up, cases).await;
    requests::local(&g, up, cases).await;
    interactions::live(&g, up, cases).await;
    up.assert_idle();
}
