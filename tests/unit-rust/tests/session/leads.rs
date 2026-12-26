use super::*;
use moepie_gateway::{
    affinity::{Affinity, Policy as AffinityPolicy},
    session::SessionKey,
};
use moepie_protocol::ir::Usage;
use serde_json::json;

fn request(words: &str, kind: &str, agent: &str) -> Session {
    let body = json!({"input":words,"client_metadata":{"thread_source":kind}}).to_string();
    let h = headers(&[("session_id", "main"), ("x-claude-code-agent-id", agent)]);
    let req = parse(Protocol::Responses, body.as_bytes()).unwrap();
    Session::identify(&h, body.as_bytes(), &req)
}
fn opening(t: &Affinity, key: SessionKey, routing: &str, at: i64) -> Option<usize> {
    let policy = AffinityPolicy {
        mode: "session",
        routing,
        ..Default::default()
    };
    t.decide(key, policy, &[route("a"), route("b")], (at, Mode::Advance))
        .promote
}
fn remember(t: &Affinity, key: SessionKey, id: &str, at: i64) {
    t.remember(key, &route(id), completion(1, &Usage::default(), false, at));
}

#[test]
fn helpers_never_replace_the_lead() {
    for ruled in [true, false] {
        let key = |s: Session| s.routing_key("caller", "group/team", ruled);
        let t = Affinity::default();
        let lead = key(request("build", "user", ""));
        remember(&t, lead, "b", 1000);
        for kind in ["thread_title", "summary", "memgen"] {
            remember(&t, key(request("build", kind, "")), "a", 1010);
            remember(&t, key(request("summarize", kind, "")), "a", 1011);
            assert_eq!(
                opening(&t, key(request("task", "", "worker")), "", 1020),
                Some(1),
                "{kind}, ruled={ruled}"
            );
            assert_eq!(t.get(lead, 1020).unwrap().key, "b");
        }
    }
}

#[tokio::test]
async fn ruled_lead_survives_out_of_order_writes_restart_and_forget() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let t = Affinity::open(path.clone(), 0).await;
    let key = |words, agent| request(words, "", agent).routing_key("caller", "group/team", true);
    let child = key("task", "worker");
    let lead = key("build", "");
    remember(&t, lead, "b", 2_000_000);
    remember(&t, key("older", ""), "a", 1);
    remember(&t, key("sibling", "worker2"), "a", 2_000_001);
    remember(
        &t,
        request("other", "", "").routing_key("other", "group/team", true),
        "a",
        2_000_002,
    );
    t.flush().await.unwrap();
    for table in [t, Affinity::open(path, 2_000_003).await] {
        assert_eq!(opening(&table, child, "", 2_000_003), Some(1));
        assert_eq!(opening(&table, child, "", 3_800_001), None);
        table.forget(lead, &route("b"));
        assert_eq!(opening(&table, child, "", 2_000_003), None);
    }
}

#[test]
fn ruled_openings_and_answers_spread_across_words() {
    for routing in ["", "rotate"] {
        let t = Affinity::default();
        let a = request("build", "", "").routing_key("caller", "group/team", true);
        let b = session("another").routing_key("caller", "group/team", true);
        assert_eq!(opening(&t, a, routing, 0), None);
        assert_eq!(opening(&t, b, routing, 1), Some(1));
        t.opened(b);
        remember(&t, a, "a", 2);
        assert_eq!(opening(&t, b, routing, 3), Some(1));
        assert_eq!(
            opening(
                &t,
                session("third").routing_key("other", "group/team", true),
                routing,
                4
            ),
            None
        );
    }
}

#[tokio::test]
async fn v1_without_lead_scope_still_finds_the_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let lead = session("main").key("caller", "g");
    let raw = serde_json::to_value(lead).unwrap();
    let old = json!({"scope":raw["scope"], "conversation":raw["conversation"], "lead":null});
    let answer = json!({"key":"b","model":"m","effort":"","turn":3,"at":10,"read":0,"written":7,"stood_in":false,"hour":{"tokens":0,"at":10}});
    let saved = json!({"version":1,"answers":[[old,answer]],"rules":[]});
    std::fs::write(&path, saved.to_string()).unwrap();
    let t = Affinity::open(path, 11).await;
    assert_eq!(t.get(lead, 11).unwrap().turn, 3);
    assert_eq!(
        opening(&t, request("task", "", "worker").key("caller", "g"), "", 12),
        Some(1)
    );
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn unmarked_requests_prefer_a_recent_exact_opening() {
    let t = Affinity::default();
    let key = |words, agent| request(words, "", agent).routing_key("c", "g", true);
    remember(&t, key("build", ""), "b", 100);
    remember(&t, key("other", ""), "a", 200);
    assert_eq!(opening(&t, key("build", "worker"), "", 210), Some(1));
    assert_eq!(opening(&t, key("other", "worker"), "", 210), None);
    remember(&t, key("other", ""), "b", 1_900_000);
    remember(&t, key("build", ""), "a", 300);
    assert_eq!(opening(&t, key("build", "worker"), "", 1_900_100), Some(1));
}

#[test]
fn eviction_removes_the_ruled_index_entry() {
    let t = Affinity::default();
    let key = |words, agent| request(words, "", agent).routing_key("c", "g", true);
    remember(&t, key("recent", ""), "a", 5000);
    remember(&t, key("other", ""), "b", 1);
    for i in 0..4095 {
        remember(
            &t,
            session(&i.to_string()).routing_key("c", "g", true),
            "b",
            2,
        );
    }
    assert_eq!(opening(&t, key("child", "worker"), "", 5001), Some(1));
}

#[test]
fn ruled_lead_removal_restores_the_next_recent_answer() {
    let t = Affinity::default();
    let key = |words, agent| request(words, "", agent).routing_key("c", "g", true);
    let child = key("child", "worker");
    let first = key("build", "");
    let second = key("later", "");
    remember(&t, first, "b", 100);
    remember(&t, second, "a", 120);
    assert_eq!(opening(&t, child, "", 130), None);
    remember(&t, second, "a", 90);
    assert_eq!(opening(&t, child, "", 130), Some(1));
    remember(&t, second, "a", 150);
    t.forget(second, &route("a"));
    assert_eq!(opening(&t, child, "", 160), Some(1));
}

#[test]
#[ignore = "requires PLAN_OUT.review from the 53919f2f82 overlay"]
fn reference_53919_openings() {
    let path = std::env::var("MOEPIE_PLAN_REFERENCE").unwrap();
    let body = std::fs::read_to_string(format!("{path}.review")).unwrap();
    assert_eq!(body.lines().count(), 8);
    for line in body.lines() {
        let x: serde_json::Value = serde_json::from_str(line).unwrap();
        let scope = format!("group/{}", x["ID"].as_str().unwrap());
        let image =
            |field: &str| identify(Protocol::Chat, x[field].as_str().unwrap()).rule_key("", &scope);
        assert_eq!(x["Collision"], true);
        assert_ne!(image("ImageA"), image("ImageB"));
        let key = |words, kind, agent| request(words, kind, agent).routing_key("", &scope, true);
        let t = Affinity::default();
        let at = x["Age"].as_i64().unwrap();
        remember(&t, key("build", "", ""), "b", at);
        remember(
            &t,
            key("summary", x["Helper"].as_str().unwrap(), ""),
            "a",
            at + 1,
        );
        remember(&t, key("old", "", ""), "a", 0);
        let child = key("build", "", x["Agent"].as_str().unwrap());
        assert_eq!(x["Lead"], "b");
        assert_eq!(opening(&t, child, "", at + 2), Some(1));
        let t = Affinity::default();
        let routing = if x["Rotate"] == true { "rotate" } else { "" };
        remember(&t, key("build", "", ""), "a", at);
        let other = session("two").routing_key("", &scope, true);
        assert_eq!(x["Spread"], "a");
        assert_eq!(opening(&t, other, routing, at + 1), Some(1));
    }
}

#[test]
fn a_compaction_and_a_reserve_turn_stay_with_their_conversation() {
    let marked = |name, value, agent| {
        let h = headers(&[
            ("session_id", "main"),
            (name, value),
            ("x-claude-code-agent-id", agent),
        ]);
        let body = br#"{"input":"build"}"#;
        let req = parse(Protocol::Responses, body).unwrap();
        Session::identify(&h, body, &req)
    };
    for ruled in [true, false] {
        let key = |s: Session| s.routing_key("caller", "group/team", ruled);
        for (name, value, kind) in [
            ("x-deepseek-harness-compact", "1", "compact"),
            ("x-openai-subagent", "compact", "compact"),
            ("x-openai-codex-luna-reserve", "1", "luna_reserve"),
        ] {
            for agent in ["", "worker"] {
                let s = marked(name, value, agent);
                assert_eq!(s.kind, kind);
                let main = request("build", "", agent);
                assert_eq!(
                    s.rule_key("caller", "team"),
                    main.rule_key("caller", "team")
                );
                assert_eq!(key(s), key(main), "{name}, ruled={ruled}, agent={agent}");
            }
        }
    }
}

#[test]
fn a_helper_keeps_its_own_rule_history() {
    let key = |kind| request("build", kind, "").rule_path_key("caller", "team", &["in".into()]);
    assert_eq!(key("user"), key(""));
    for kind in ["thread_title", "summary", "memgen"] {
        assert_ne!(key(kind), key(""), "{kind}");
    }
    assert_ne!(key("thread_title"), key("summary"));
}

#[test]
fn a_wordless_opening_keeps_its_keys_once_the_user_speaks() {
    let user = |parts: serde_json::Value| json!({"role":"user","content":parts});
    let text = |t: &str| json!({"type":"text","text":t});
    let image = |id: &str| json!({"type":"image_url","image_url":{"url":format!("https://image.invalid/{id}")}});
    let keys = |native: &str, messages: &[&serde_json::Value]| {
        let body = json!({"messages":messages}).to_string();
        let h = if native.is_empty() {
            HeaderMap::new()
        } else {
            headers(&[("session_id", native)])
        };
        let req = parse(Protocol::Chat, body.as_bytes()).unwrap();
        let s = Session::identify(&h, body.as_bytes(), &req);
        (s.routing_key("c", "g", true), s.rule_key("c", "g"))
    };
    let reminder = "<system-reminder>context</system-reminder>";
    let answer = json!({"role":"assistant","content":"ok"});
    let words = user(json!("describe"));
    let bare = user(json!([image("a")]));
    let noted = user(json!([text(reminder), image("a")]));
    for native in ["", "main"] {
        for opening in [&bare, &noted] {
            let first = keys(native, &[opening]);
            assert_eq!(first, keys(native, &[opening, &answer, &words]), "{native}");
        }
        // Context sent ahead of the words is still the same opening.
        let context = user(json!(reminder));
        assert_eq!(
            keys(native, &[&context, &words]).1,
            keys(native, &[&context, &words, &answer, &bare]).1
        );
        assert_ne!(
            keys(native, &[&context, &words]).1,
            keys(native, &[&context, &user(json!("build"))]).1
        );
    }
    let other = user(json!([text(reminder), image("b")]));
    assert_ne!(keys("", &[&noted]).1, keys("", &[&other]).1);
    assert_ne!(keys("", &[&noted]).0, keys("", &[&other]).0);
}
