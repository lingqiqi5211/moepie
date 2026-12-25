use moepie_core::{catalog::nearest_effort, providers::vertex::Vertex};
use moepie_protocol::{
    Protocol::*,
    ir::*,
    quirks::{
        antigravity::{hint, parameters},
        code_assist::{self, Account, Reply},
        vertex,
    },
    reply::Error,
    request, signature,
};
use serde_json::{Value, json};

#[path = "code_assist/history.rs"]
mod history_cases;
#[path = "code_assist/parameters.rs"]
mod parameters_cases;
#[path = "code_assist/replies.rs"]
mod reply_cases;
#[path = "code_assist/review.rs"]
mod review;

fn parse(v: Value) -> Request {
    request::for_upstream(Gemini, Gemini, v.to_string().as_bytes()).unwrap()
}
fn ag(tier: Option<&str>) -> Account<'_> {
    Account::Antigravity {
        tier,
        prompt_as_written: false,
    }
}
fn envelope(req: Request, account: Account<'_>, model: &str) -> Value {
    serde_json::from_slice(&code_assist::build(req, account, model, "wire")).unwrap()
}
fn vx(req: Request, model: &str, levels: &[&str]) -> Value {
    let levels: Vec<_> = levels.iter().map(|s| s.to_string()).collect();
    serde_json::from_slice(&vertex::build(req, model, &levels, nearest_effort)).unwrap()
}
fn thinking(e: &str, on: Option<bool>, max_tokens: Option<u64>) -> Request {
    Request {
        effort: (!e.is_empty()).then(|| e.to_owned()),
        thinking: on,
        max_tokens,
        ..Default::default()
    }
}

#[test]
fn account_envelopes() {
    let v = json!({"systemInstruction":"hello","contents":[{"role":"model","parts":[{"functionCall":{"name":"9.x","id":"a.中:/_-2","args":{"some_key":true}},"thoughtSignature":"s"}]},{"role":"user","parts":[{"functionResponse":{"id":"a.中:/_-2","response":{"error":"bad"}}}]}],"tools":[{"functionDeclarations":[{"name":"9.x","parametersJsonSchema":{"type":"object","title":"omit"}}]}],"generationConfig":{"maxOutputTokens":99,"topK":22,"temperature":0.5}});
    for (account, model, id, key, mode, sig) in [
        (
            Account::Gemini,
            "gemini-3",
            "a.中:/_-2",
            "error",
            "AUTO",
            "s",
        ),
        (ag(None), "gemini-3", "a_____-2", "result", "AUTO", "s"),
        (
            ag(None),
            "claude-sonnet",
            "a_____-2",
            "result",
            "VALIDATED",
            signature::SKIP,
        ),
    ] {
        let body = envelope(parse(v.clone()), account, model);
        assert_eq!(body["model"], "wire");
        let r = &body["request"];
        assert_eq!(
            r["systemInstruction"],
            json!({"role":"user","parts":[{"text":"hello"}]})
        );
        let call = &r["contents"][1]["parts"][0];
        assert_eq!(
            call["functionCall"],
            json!({"name":"_x_9.x","id":id,"args":{"some_key":true}})
        );
        assert_eq!(call["thoughtSignature"], sig);
        assert_eq!(
            r["contents"][2]["parts"][0]["functionResponse"],
            json!({"name":"_x_9.x","id":id,"response":{(key):"bad"}})
        );
        assert_eq!(r["toolConfig"]["functionCallingConfig"]["mode"], mode);
        let d = &r["tools"][0]["functionDeclarations"][0];
        assert_eq!(d["name"], "_x_9.x");
        if key == "result" {
            assert_eq!(d["parameters"], json!({"type":"object"}));
            assert!(d.get("parametersJsonSchema").is_none());
        } else {
            assert_eq!(d["parametersJsonSchema"]["title"], "omit");
        }
        assert_eq!(r["generationConfig"]["temperature"], 0.5);
        assert!(r["generationConfig"].get("topK").is_none());
        assert_eq!(
            r["generationConfig"]["maxOutputTokens"].as_u64(),
            (key == "error" || mode == "VALIDATED").then_some(99)
        );
    }
}

#[test]
fn budget_aliases() {
    for effort in ["extra_high", "ultra"] {
        let b = envelope(thinking(effort, None, None), ag(None), "claude-thinking");
        assert_eq!(
            b["request"]["generationConfig"],
            json!({"maxOutputTokens":64000,"thinkingConfig":{"includeThoughts":true,"thinkingBudget":32000}})
        );
    }
    for effort in ["minimal", "none", "light"] {
        let b = envelope(thinking(effort, None, None), ag(None), "claude-thinking");
        assert_eq!(
            b["request"]["generationConfig"],
            json!({"maxOutputTokens":36096,"thinkingConfig":{"includeThoughts":true,"thinkingBudget":4096}})
        );
    }
}

#[test]
fn account_levels() {
    for (model, effort, tier, level) in [
        ("gemini-3.5-flash", "minimal", None, "low"),
        ("gemini-3.1-flash-image", "minimal", None, "high"),
        ("gemini-3-pro", "none", None, "low"),
        ("gemini-3-pro", "medium", None, "high"),
        ("gemini-3-flash", "medium", None, "medium"),
        ("gemini-4-pro", "medium", None, "medium"),
        ("gemini-3-flash", "high", Some("minimal"), "minimal"),
        ("gemini-3-pro", "high", Some("minimal"), "low"),
        ("gemini-3-pro", "high", Some("low"), "low"),
        ("gemini-pro-agent", "low", None, "low"),
    ] {
        let body = envelope(thinking(effort, None, None), ag(tier), model);
        assert_eq!(
            body["request"]["generationConfig"]["thinkingConfig"],
            json!({"includeThoughts":true,"thinkingLevel":level})
        );
    }
    for (max, budget, limit) in [
        (None, Some(10000), 42000),
        (Some(1024), None, 1024),
        (Some(1025), Some(1024), 1025),
        (Some(10000), Some(9999), 10000),
        (Some(10002), Some(10000), 10002),
    ] {
        let b = envelope(thinking("", None, max), ag(None), "Claude-thinking");
        let gc = &b["request"]["generationConfig"];
        assert_eq!(gc["maxOutputTokens"], limit);
        assert_eq!(gc["thinkingConfig"]["thinkingBudget"].as_u64(), budget);
    }
    for m in ["claude-sonnet", "gpt-oss"] {
        assert!(
            envelope(thinking("high", Some(true), None), ag(None), m)["request"]
                .get("generationConfig")
                .is_none()
        );
    }
    assert!(
        envelope(Request::default(), ag(Some("minimal")), "gemini-3-flash")["request"]
            .get("generationConfig")
            .is_none()
    );
    assert_eq!(
        envelope(
            thinking("low", Some(false), None),
            Account::Gemini,
            "gemini-2.5-pro"
        )["request"]["generationConfig"]["thinkingConfig"],
        json!({"thinkingBudget":128})
    );
}

#[test]
fn vertex_budgets() {
    for (model, e, on, levels, want) in [
        (
            "gemini-2.5-flash-lite",
            "",
            true,
            vec![],
            json!({"includeThoughts":true}),
        ),
        ("gemini-1.5", "high", true, vec![], Value::Null),
        ("gemini-2.0", "low", false, vec![], Value::Null),
        (
            "gemini-2.5-pro",
            "",
            false,
            vec![],
            json!({"thinkingBudget":128}),
        ),
        (
            "Gemini-2.5-flash-lite",
            "none",
            false,
            vec![],
            json!({"thinkingBudget":0}),
        ),
        (
            "gemini-2.5-flash",
            "xhigh",
            true,
            vec!["xhigh"],
            json!({"includeThoughts":true,"thinkingBudget":24576}),
        ),
        (
            "gemini-2.5-pro",
            "xhigh",
            true,
            vec!["xhigh"],
            json!({"includeThoughts":true,"thinkingBudget":32000}),
        ),
        (
            "gemini-2.5-pro",
            "xhigh",
            true,
            vec![],
            json!({"includeThoughts":true,"thinkingBudget":24000}),
        ),
        (
            "gemini-2.5-flash",
            "low",
            true,
            vec![],
            json!({"includeThoughts":true,"thinkingBudget":4096}),
        ),
    ] {
        assert_eq!(
            vx(thinking(e, Some(on), None), model, &levels)["generationConfig"]["thinkingConfig"],
            want,
            "{model} {e}"
        );
    }
}

#[test]
fn vertex_levels() {
    for (model, e, on, levels, want) in [
        (
            "gemini-3",
            "high",
            false,
            vec![],
            json!({"includeThoughts":false,"thinkingLevel":"low"}),
        ),
        (
            "gemini-3",
            "",
            false,
            vec!["minimal", "high"],
            json!({"includeThoughts":false,"thinkingLevel":"minimal"}),
        ),
        (
            "gemini-3",
            "medium",
            true,
            vec!["low", "high"],
            json!({"includeThoughts":true,"thinkingLevel":"high"}),
        ),
        (
            "gemini-3",
            "medium",
            true,
            vec![],
            json!({"includeThoughts":true,"thinkingLevel":"medium"}),
        ),
        (
            "gemini-3",
            "",
            true,
            vec![],
            json!({"includeThoughts":true}),
        ),
    ] {
        assert_eq!(
            vx(thinking(e, Some(on), None), model, &levels)["generationConfig"]["thinkingConfig"],
            want,
            "{model} {e}"
        );
    }
    assert!(
        vx(Request::default(), "gemini-3", &[])
            .get("generationConfig")
            .is_none()
    );
}

#[test]
fn native_and_other_targets() {
    let raw=br#"{"model":"alias","generation_config":{"top_k":17,"thinking_config":{"thinking_level":"minimal"}}}"#;
    let native: Value =
        serde_json::from_slice(&moepie_protocol::gemini::native(raw).unwrap()).unwrap();
    assert_eq!(
        native,
        json!({"generationConfig":{"topK":17,"thinkingConfig":{"thinkingLevel":"minimal"}}})
    );
    let v = vx(
        parse(json!({"systemInstruction":"look","generationConfig":{"topK":17}})),
        "gemini-3",
        &[],
    );
    assert_eq!(v["systemInstruction"], json!({"parts":[{"text":"look"}]}));
    assert_eq!(v["generationConfig"], json!({"topK":17}));
    assert!(v.get("model").is_none());
    assert_eq!(Vertex::protocol("claude-sonnet"), Messages);
    assert_eq!(Vertex::protocol("openai/gpt-oss"), Chat);
    assert_eq!(Vertex::protocol("gemini-3"), Gemini);
}

#[test]
fn signature_refusal() {
    let mut req = parse(
        json!({"contents":[{"role":"model","parts":[{"text":"hi","thoughtSignature":"t"},{"functionCall":{"name":"a"},"thoughtSignature":"s"},{"functionCall":{"name":"b"},"thoughtSignature":"z"},{"functionCall":{"name":"c"}}]}]}),
    );
    let refusal = "Error: INVALID thought signature.";
    assert!(!vertex::strip_refused(&mut req, 429, refusal));
    assert!(!vertex::strip_refused(&mut req, 400, "invalid signature"));
    assert_eq!(req.turns[0].parts[1].signature.as_ref().unwrap().data, "s");
    assert!(vertex::strip_refused(&mut req, 400, refusal));
    assert!(!vertex::strip_refused(&mut req, 400, refusal));
    let v = vx(req, "gemini-3", &[]);
    let parts = v["contents"][1]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["thoughtSignature"], "t");
    for p in &parts[1..] {
        assert_eq!(p["thoughtSignature"], signature::SKIP);
    }
}
