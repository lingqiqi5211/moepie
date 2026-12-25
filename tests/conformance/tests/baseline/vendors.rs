//! Host-dependent branches in the pinned 0.1.17 gateway. The upstream also
//! serves as a non-forwarding HTTP proxy for the two GLM host names.
use super::{
    CHAT, Cases, Gateway, Target, Upstream, Value,
    content::events,
    json, object,
    protocols::Protocol::{Chat, Responses},
    reply,
};

pub(super) async fn exercise(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    // The reference checks the host, not a preset name. Both the explicit
    // provider proxy and the sandbox proxy fallback point to loopback.
    let providers = json!([
        {"id":"z","name":"GLM","key":"fixture-z","models":["m1"],"chat":"http://open.bigmodel.cn/api/paas/v4","proxy":up.url},
        {"id":"za","name":"Zai","key":"fixture-za","models":["m1"],"responses":"http://api.z.ai/api/v1","proxy":up.url},
        {"id":"plan","name":"Plan","key":"primary","models":["m1"],"chat":format!("{}/v1",up.url),"fallback":["spare/m2"],"contexts":{"m1":272000}},
        {"id":"spare","name":"Spare","key":"backup","models":["m2"],"chat":format!("{}/v1",up.url)},
        {"id":"responses","name":"Responses","key":"fixture-r","models":["m1"],"responses":format!("{}/v1",up.url)},
        {"id":"native","name":"Native","key":"fixture-n","models":["m1"],"responses":format!("{}/v1",up.url),"nativeCompaction":true}
    ]);
    let g = target.launch(providers, None, false).await;
    codex(&g, up, cases).await;
    routing(&g, up, cases).await;
    up.assert_idle();
}

pub(super) async fn coding(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let scheme = if target.legacy { "http" } else { "https" };
    let mut providers = json!([
        {"id":"z","name":"GLM","key":"fixture-z","models":["m1"],"chat":format!("{scheme}://open.bigmodel.cn/api/paas/v4")},
        {"id":"za","name":"Zai","key":"fixture-za","models":["m1"],"responses":format!("{scheme}://api.z.ai/api/v1")},
        {"id":"responses","name":"Responses","key":"fixture-r","models":["m1"],"responses":format!("{}/v1",up.url)}
    ]);
    if target.legacy {
        providers[1]["proxy"] = json!(up.url);
    }
    let g = target.vendor(providers, &up.url).await;
    glm(&g, up, cases).await;
    let ask = || g.post(CHAT, &Chat.input("z/m1", false).to_string());
    let problem = reply(
        429,
        "application/json",
        r#"{"error":{"code":"1113","message":"no credit"}}"#,
    );
    let (calls, r) = up.sequence(ask(), [problem, Chat.mock(false)]).await;
    const CODING: &str = "http://open.bigmodel.cn/api/coding/paas/v4/chat/completions";
    assert_eq!(
        calls[0].uri,
        "http://open.bigmodel.cn/api/paas/v4/chat/completions"
    );
    assert_eq!(calls[1].uri, CODING);
    assert_eq!(calls[0].body, calls[1].body);
    assert_eq!(calls[1].headers["authorization"], "Bearer fixture-z");
    assert_eq!(r.json::<Value>().await.unwrap()["model"], "z/m1");
    cases.record("Zhipu 1113 retries the same request on Coding Plan".into());
    let (call, r) = up.exchange(ask(), Chat.mock(false)).await;
    assert_eq!(call.uri, CODING);
    assert_eq!(r.status(), 200);
    cases.record("Zhipu remembers the working plan".into());

    up.assert_idle();
}

async fn glm(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let envelope = r#"{"code":1000,"msg":"bad credential","success":false}"#;
    let request = g.post(
        "/v1/responses",
        &Responses.input("za/m1", false).to_string(),
    );
    let (call, r) = up
        .exchange(request, reply(200, "application/json", envelope))
        .await;
    assert_eq!(call.uri, "http://api.z.ai/api/v1/responses");
    assert_eq!(r.status(), 401);
    let v = r.json::<Value>().await.unwrap();
    assert_eq!(v["error"]["code"], "1000");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("bad credential")
    );
    cases.record("Z.ai error envelope becomes a 401".into());
    let request = g.post(
        "/v1/responses",
        &Responses.input("responses/m1", false).to_string(),
    );
    let (_, r) = up
        .exchange(request, reply(200, "application/json", envelope))
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), envelope);
    cases.record("unrelated Responses relay retains the same JSON".into());
}

async fn routing(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let ask = || g.post(CHAT, &Chat.input("plan/m1", false).to_string());
    for (session, status, problem, next) in [
        (
            "region",
            400,
            json!({"code":400,"message":"User location is not supported for the API use.","status":"FAILED_PRECONDITION"}),
            "primary",
        ),
        (
            "quota",
            429,
            json!({"message":"agy bridge: Antigravity quota reached: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h18m40s."}),
            "backup",
        ),
    ] {
        let failure = reply(
            status,
            "application/json",
            json!({"error":problem}).to_string(),
        );
        let (calls, r) = up
            .sequence(
                ask().header("x-magpie-session", session),
                [failure, Chat.mock(false)],
            )
            .await;
        assert_eq!(calls[0].headers["authorization"], "Bearer primary");
        assert_eq!(calls[1].headers["authorization"], "Bearer backup");
        assert_eq!(r.status(), 200);
        assert_eq!(r.json::<Value>().await.unwrap()["model"], "plan/m1");
        let route = object(
            g.get(&format!("/v1/magpie/route?session={session}")),
            200,
            session,
        )
        .await;
        let first = &route["route"]["tries"][0];
        assert_eq!(first["status"], status);
        assert_eq!(first["fail"], if status == 400 { "other" } else { "quota" });
        let (call, r) = up.exchange(ask(), Chat.mock(false)).await;
        assert_eq!(r.status(), 200);
        assert_eq!(call.headers["authorization"], format!("Bearer {next}"));
        cases.record(format!("Antigravity {session} fallback and next provider"));
    }
}

async fn codex(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let list = object(
        g.get("/v1/codex/models?client_version=0.164.0"),
        200,
        "Codex catalog",
    )
    .await;
    let entry = list["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["slug"] == "plan/m1")
        .unwrap();
    assert_eq!(entry["context_window"], 272_000);
    cases.record("Codex qualified model advertises its 272K window".into());
    for (model, dest, pointer) in [
        ("responses/m1", Responses, "/reasoning/effort"),
        ("plan/m1", Chat, "/reasoning_effort"),
    ] {
        let input = json!({"model":model,"stream":true,"reasoning":{"effort":"medium"},"input":[
            {"type":"message","role":"user","content":"again"},
            {"type":"configuration_update","reasoning":{"effort":"xhigh"}}
        ]});
        let (call, r) = up
            .exchange(g.post("/v1/responses", &input.to_string()), dest.mock(true))
            .await;
        assert_eq!(r.status(), 200);
        assert!(r.text().await.unwrap().contains("response.completed"));
        let sent: Value = serde_json::from_slice(&call.body).unwrap();
        assert_eq!(sent.pointer(pointer), Some(&json!("xhigh")));
        assert!(!sent.to_string().contains("configuration_update"));
        cases.record(format!("Codex mid-session effort -> {dest:?}"));
    }
    for native in [false, true] {
        let model = if native { "native/m1" } else { "responses/m1" };
        let input = json!({"model":model,"stream":true,"tools":[{"type":"web_search"}],"input":[
            {"type":"message","role":"user","content":[{"type":"input_text","text":"fix the bug"}]},
            {"type":"compaction_trigger"}
        ]});
        let mock = if native {
            let item = json!({"type":"compaction","encrypted_content":"sealed-by-fixture"});
            let frames = [
                json!({"type":"response.created","response":{"id":"resp_1","status":"in_progress","output":[]}}),
                json!({"type":"response.output_item.done","output_index":0,"item":item}),
                json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[item]}}),
            ];
            reply(
                200,
                "text/event-stream",
                frames
                    .iter()
                    .map(|v| format!("data: {v}\n\n"))
                    .collect::<String>(),
            )
        } else {
            Responses.mock(true)
        };
        let (call, r) = up
            .exchange(
                g.post("/backend-api/codex/responses", &input.to_string()),
                mock,
            )
            .await;
        assert_eq!(r.status(), 200);
        let sent: Value = serde_json::from_slice(&call.body).unwrap();
        if native {
            assert_eq!(sent["input"][1]["type"], "compaction_trigger");
        } else {
            assert_eq!(sent["tools"], json!([]));
            assert!(!sent.to_string().contains("compaction_trigger"));
            assert!(sent.to_string().contains("CONTEXT CHECKPOINT COMPACTION"));
        }
        let frames = events(&r.text().await.unwrap());
        let item = &frames
            .iter()
            .find(|v| v["type"] == "response.output_item.done")
            .unwrap()["item"];
        assert_eq!(item["type"], "compaction");
        assert_eq!(
            item["encrypted_content"],
            if native {
                "sealed-by-fixture"
            } else {
                "magpie1:aGVsbG8h"
            }
        );
        cases.record(format!("Codex compaction trigger, native={native}"));
    }
}
