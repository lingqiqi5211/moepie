use jiff::SignedDuration;
use moepie_core::routes::{
    Turn, decide_rule,
    groups::{Group, Rule, RuleRequest},
};
use moepie_gateway::classify::*;
use moepie_protocol::{Protocol, request};
use moepie_unit_tests::ManualClock;
use serde_json::json;
use std::{borrow::Cow, cell::Cell, future::pending, sync::Arc, time::Duration};
#[path = "classify/budget.rs"]
mod budget;

fn setup() -> (Classifier, Arc<ManualClock>, Question) {
    let time = Arc::new(ManualClock::at("2026-12-25T00:00:00Z"));
    let q = Question {
        model: "p/router".into(),
        text: "go on".into(),
        intents: vec!["build".into(), "read".into()],
        ..Default::default()
    };
    (Classifier::new(time.clone()), time, q)
}
fn never() -> std::future::Ready<Result<Verdict, Failure>> {
    panic!("unexpected classifier call")
}
fn cli<'a>(group: &'a str, question: &'a Question) -> Inquiry<'a> {
    Inquiry {
        agent: "cli",
        group,
        question,
    }
}
fn fresh_budget() -> Budget {
    Budget::new(Duration::from_secs(30))
}
#[tokio::test]
async fn thinking_without_a_level_requests_auto_effort() {
    let (c, _, _) = setup();
    let group = Group {
        routing: "order".into(),
        effort: "auto".into(),
        classifier: "p/router".into(),
        ..Default::default()
    };
    let query = RuleRequest {
        thinking: true,
        ..Default::default()
    };
    let question = |off| Question::for_group(&group, &query, Before::default(), "fix".into(), off);
    assert!(!question(true).effort);
    let q = question(false);
    let decision = c
        .classify(cli("g", &q), &mut fresh_budget(), || async {
            q.parse("", "3")
        })
        .await;
    assert_eq!(decision.verdict.effort, "high");
}

#[test]
fn followup_prompt_only_mentions_available_context() {
    let group = Group {
        rules: vec![Rule {
            target: "p/m".into(),
            intent: "build".into(),
            ..Default::default()
        }],
        classifier: "c".into(),
        ..Default::default()
    };
    for (intent, expected) in [("build", "build"), ("removed", "")] {
        let prior = Before {
            intent: intent.into(),
            user: "fix this".into(),
            ..Default::default()
        };
        let q = Question::for_group(
            &group,
            &RuleRequest::default(),
            prior,
            "go on".into(),
            false,
        );
        assert_eq!(q.previous.intent, expected);
        let prompt = q.body(Task::Intent, "");
        let text = prompt["messages"][1]["content"].as_str().unwrap();
        assert!(text.contains("<previous_user_message>\nfix this\n</previous_user_message>"));
        assert!(!text.contains("previous_assistant_reply"));
        assert_eq!(text.contains("was of kind 1"), intent == "build");
    }
}

#[tokio::test]
async fn rules_receive_intent_only_when_it_matters() {
    let (c, _, _) = setup();
    let mut group = Group {
        classifier: "c".into(),
        rules: vec![Rule {
            target: "p/m".into(),
            intent: "build".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut query = RuleRequest::default();
    let q = Question::for_group(&group, &query, Before::default(), "code".into(), false);
    assert_eq!(
        c.classify(
            Inquiry {
                agent: ROUTER_AGENT,
                ..cli("g", &q)
            },
            &mut fresh_budget(),
            never
        )
        .await
        .verdict,
        Verdict::default()
    );
    query.intent = c
        .classify(cli("g", &q), &mut fresh_budget(), || async {
            q.parse("1", "")
        })
        .await
        .verdict
        .intent;
    assert_eq!(
        decide_rule(&group, &query, Turn::Start, 0, &Default::default()).targets,
        ["p/m"]
    );
    group.rules.insert(
        0,
        Rule {
            target: "p/first".into(),
            effort: "on".into(),
            ..Default::default()
        },
    );
    group.effort = "auto".into();
    query.effort = "high".into();
    let q = Question::for_group(&group, &query, Before::default(), "code".into(), true);
    assert!(q.intents.is_empty() && !q.effort);
    assert_eq!(
        c.classify(cli("g", &q), &mut fresh_budget(), never)
            .await
            .verdict,
        Verdict::default()
    );
}
#[tokio::test]
async fn concurrent_answers_and_failures_are_shared() {
    for success in [true, false] {
        let (c, _, q) = setup();
        let calls = Cell::new(0);
        let ask = || async {
            calls.set(calls.get() + 1);
            tokio::task::yield_now().await;
            if success {
                q.parse("2", "")
            } else {
                Err(Failure::Transport)
            }
        };
        let (mut first, mut second) = (fresh_budget(), fresh_budget());
        let (a, b) = tokio::join!(
            biased;
            c.classify(cli("g", &q), &mut first, ask),
            c.classify(cli("g2", &q), &mut second, ask)
        );
        assert_eq!(calls.get(), 1);
        assert!(!a.cached);
        assert_eq!(b.cached, success);
        assert_eq!(a.verdict, b.verdict);
        assert_eq!(a.failure, b.failure);
        if success {
            assert_eq!(a.verdict.intent, "read");
        } else {
            assert_eq!(a.failure, Some(Failure::Transport));
        }
    }
}
#[tokio::test]
async fn distinct_questions_can_start_while_the_first_is_pending() {
    let (c, _, first) = setup();
    let mut second = first.clone();
    second.text = "new question".into();
    let mut waiting_budget = fresh_budget();
    let waiting = c.classify(cli("g", &first), &mut waiting_budget, pending);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    let mut answer_budget = fresh_budget();
    let answer = c.classify(cli("g", &second), &mut answer_budget, || async {
        second.parse("2", "")
    });
    tokio::pin!(answer);
    let std::task::Poll::Ready(answer) = futures_util::poll!(&mut answer) else {
        panic!("distinct question waited on the first one");
    };
    assert_eq!(answer.verdict.intent, "read");
    assert!(!answer.cached);
}

#[tokio::test]
async fn cancellation_and_panic_release_waiters() {
    for panic in [true, false] {
        let (c, _, q) = setup();
        let c = Arc::new(c);
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let leader = tokio::spawn({
            let c = c.clone();
            let q = q.clone();
            async move {
                c.classify(cli("g", &q), &mut fresh_budget(), || async move {
                    ready.send(()).unwrap();
                    gate.await.unwrap();
                    panic!("classifier aborted");
                })
                .await
            }
        });
        started.await.unwrap();
        let mut follower_budget = fresh_budget();
        let follower = c.classify(cli("other", &q), &mut follower_budget, || async {
            q.parse("2", "")
        });
        tokio::pin!(follower);
        assert!(futures_util::poll!(&mut follower).is_pending());
        if panic {
            release.send(()).unwrap();
        } else {
            leader.abort();
        }
        assert_eq!(leader.await.unwrap_err().is_panic(), panic);
        let answer = tokio::time::timeout(Duration::from_secs(5), follower)
            .await
            .unwrap();
        assert_eq!(answer.failure, None);
        assert_eq!(answer.verdict.intent, "read");
        assert!(!answer.cached);
        assert_eq!(c.group_failure(&q.scope, "other", &q.model), None);
        let hit = c.classify(cli("g", &q), &mut fresh_budget(), never).await;
        assert_eq!(hit.verdict.intent, "read");
        assert!(hit.cached);
    }
}
#[tokio::test]
async fn cache_key_and_expiry() {
    let (c, time, mut q) = setup();
    let first = c
        .classify(cli("g", &q), &mut fresh_budget(), || async {
            time.advance(SignedDuration::from_secs(3));
            q.parse("2", "")
        })
        .await;
    assert!(!first.cached);
    time.advance(SignedDuration::from_secs(599));
    q.intents[0] = "BUILD".into();
    assert!(
        c.classify(cli("g", &q), &mut fresh_budget(), never)
            .await
            .cached
    );
    for mut other in [q.clone(), q.clone()].into_iter().enumerate() {
        if other.0 == 0 {
            other.1.previous.reply = "other".into();
        } else {
            other.1.scope = "restricted".into();
        }
        assert!(
            !c.classify(cli("g", &other.1), &mut fresh_budget(), || async {
                q.parse("1", "")
            })
            .await
            .cached
        );
    }
    time.advance(SignedDuration::from_secs(1));
    assert_eq!(
        c.classify(cli("g", &q), &mut fresh_budget(), || async {
            q.parse("1", "")
        })
        .await
        .verdict
        .intent,
        "BUILD"
    );
}
#[tokio::test]
async fn model_rest_group_failure_and_previous_fallback() {
    let (c, time, mut q) = setup();
    q.previous.intent = "build".into();
    let answer = c
        .classify(cli("g", &q), &mut fresh_budget(), || async {
            Err(Failure::Timeout)
        })
        .await;
    assert_eq!(answer.verdict.intent, "build");
    let problem = c.failure(&q.scope, &q.model).unwrap();
    assert_eq!(problem.failure, Failure::Timeout);
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), Some(problem));
    assert_eq!(c.group_failure(&q.scope, "other", &q.model), None);
    assert_eq!(c.group_failure(&q.scope, "g", "replacement"), None);
    q.text = "other question".into();
    time.advance(SignedDuration::from_secs(29));
    assert_eq!(
        c.classify(cli("g", &q), &mut fresh_budget(), never)
            .await
            .failure,
        Some(Failure::Resting)
    );
    time.advance(SignedDuration::from_secs(1));
    for failure in [Failure::InvalidAnswer, Failure::Spent] {
        assert_eq!(
            c.classify(cli("other", &q), &mut fresh_budget(), || async {
                Err(failure)
            })
            .await
            .failure,
            Some(failure)
        );
    }
    assert_eq!(
        c.classify(cli("other", &q), &mut fresh_budget(), || async {
            q.parse("0", "")
        })
        .await
        .verdict
        .intent,
        ""
    );
    assert_eq!(c.failure(&q.scope, &q.model), None);
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), Some(problem));
    assert!(
        c.classify(cli("g", &q), &mut fresh_budget(), never)
            .await
            .cached
    );
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), None);
}
#[tokio::test]
async fn failures_and_cooldown_are_scoped() {
    let (c, _, mut q) = setup();
    q.scope = "guest".into();
    let guest = c
        .classify(cli("g", &q), &mut fresh_budget(), || async {
            Err(Failure::Transport)
        })
        .await;
    assert_eq!(guest.failure, Some(Failure::Transport));
    q.scope.clear();
    let owner = c
        .classify(cli("g", &q), &mut fresh_budget(), || async {
            q.parse("1", "")
        })
        .await;
    assert_eq!(owner.verdict.intent, "build");
    assert_eq!(c.failure(&q.scope, &q.model), None);
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), None);
    q.scope = "guest".into();
    assert_eq!(
        c.classify(cli("g", &q), &mut fresh_budget(), never)
            .await
            .failure,
        Some(Failure::Resting)
    );
    let problem = c.failure(&q.scope, &q.model).unwrap();
    assert_eq!(problem.failure, Failure::Transport);
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), Some(problem));
}

#[tokio::test]
async fn scoped_failure_tables_evict_the_oldest_entry() {
    let (c, time, mut q) = setup();
    for i in 0..=4096 {
        q.scope = i.to_string();
        let failure = c
            .classify(cli("g", &q), &mut fresh_budget(), || async {
                Err(Failure::Transport)
            })
            .await
            .failure;
        assert_eq!(failure, Some(Failure::Transport), "scope {i}");
        time.advance(SignedDuration::from_millis(1));
    }
    q.scope = "0".into();
    assert_eq!(c.failure(&q.scope, &q.model), None);
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), None);
    assert_eq!(
        c.classify(cli("g", &q), &mut fresh_budget(), || async {
            q.parse("2", "")
        })
        .await
        .verdict
        .intent,
        "read"
    );
    q.scope = "1".into();
    assert_eq!(
        c.failure(&q.scope, &q.model).unwrap().failure,
        Failure::Transport
    );
    assert_eq!(
        c.group_failure(&q.scope, "g", &q.model),
        c.failure(&q.scope, &q.model)
    );
    assert_eq!(
        c.classify(cli("g", &q), &mut fresh_budget(), never)
            .await
            .failure,
        Some(Failure::Resting)
    );
}

#[tokio::test(start_paused = true)]
async fn shared_wait_respects_remaining_budget_without_cancelling_leader() {
    for elapsed in [4, 3, 0] {
        let (c, _, mut q) = setup();
        q.previous.intent = "build".into();
        let mut budget = Budget::new(Duration::from_secs(4));
        if elapsed > 0 {
            let mut outer = q.clone();
            outer.text = "outer".into();
            let first = c
                .classify(cli("outer", &outer), &mut budget, || async {
                    outer.parse("1", "")
                })
                .await;
            assert_eq!(first.verdict.intent, "build");
        }
        tokio::time::advance(Duration::from_secs(elapsed)).await;
        let (release, gate) = tokio::sync::oneshot::channel();
        let mut leader_budget = fresh_budget();
        let leader = c.classify(cli("g", &q), &mut leader_budget, || async {
            gate.await.unwrap();
            q.parse("2", "")
        });
        tokio::pin!(leader);
        assert!(futures_util::poll!(&mut leader).is_pending());
        let start = tokio::time::Instant::now();
        let waiter = c.classify(cli("inner", &q), &mut budget, never);
        let decision = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("wait exceeded budget");
        assert_eq!(start.elapsed(), Duration::from_secs(4 - elapsed));
        let expected = if elapsed == 0 {
            Failure::Timeout
        } else {
            Failure::Spent
        };
        assert_eq!(decision.failure, Some(expected));
        assert_eq!(decision.verdict.intent, "build");
        assert_eq!(c.failure(&q.scope, &q.model), None);
        let mut other_budget = fresh_budget();
        let other = c.classify(cli("other", &q), &mut other_budget, never);
        tokio::pin!(other);
        assert!(futures_util::poll!(&mut other).is_pending());
        release.send(()).unwrap();
        assert_eq!(leader.await.verdict.intent, "read");
        assert_eq!(other.await.verdict.intent, "read");
        assert!(
            c.classify(cli("inner", &q), &mut budget, never)
                .await
                .cached
        );
    }
}

#[tokio::test(start_paused = true)]
async fn nested_wait_has_one_deadline() {
    let mut budget = Budget::new(Duration::from_secs(4));
    assert_eq!(
        budget.run(async { Ok(Verdict::default()) }).await,
        Ok(Verdict::default())
    );
    tokio::time::advance(Duration::from_secs(3)).await;
    let before = tokio::time::Instant::now();
    assert_eq!(budget.run(pending()).await, Err(Failure::Spent));
    assert_eq!(before.elapsed(), Duration::from_secs(1));
    assert_eq!(
        budget.run(async { Ok(Verdict::default()) }).await,
        Err(Failure::Spent)
    );
    assert_eq!(
        Budget::new(Duration::from_secs(1)).run(pending()).await,
        Err(Failure::Timeout)
    );
}
#[test]
fn prior_text_only_across_protocols() {
    let chat = json!({"messages":[
        {"role":"system","content":"private-system"}, {"role":"user","content":"before"},
        {"role":"assistant","reasoning_content":"private-thought","content":"answer",
         "tool_calls":[{"id":"t","type":"function","function":{"name":"read","arguments":"private-args"}}]},
        {"role":"tool","tool_call_id":"t","content":"private-output"}, {"role":"user","content":"now"}]});
    let messages = json!({"system":"private-system","messages":[
        {"role":"user","content":"before"}, {"role":"assistant","content":[
            {"type":"thinking","thinking":"private-thought"}, {"type":"text","text":"answer"},
            {"type":"tool_use","id":"t","name":"read","input":{"file":"private-args"}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"private-output"},
            {"type":"text","text":"now"}]}]});
    let responses = json!({"instructions":"private-system","input":[
        {"role":"user","content":"before"}, {"type":"reasoning","summary":[{"type":"summary_text","text":"private-thought"}]},
        {"role":"assistant","content":"answer"},
        {"type":"function_call","call_id":"t","name":"read","arguments":"private-args"},
        {"type":"function_call_output","call_id":"t","output":"private-output"}, {"role":"user","content":"now"}]});
    let gemini = json!({"systemInstruction":{"parts":[{"text":"private-system"}]},"contents":[
        {"role":"user","parts":[{"text":"before"}]},
        {"role":"model","parts":[{"thought":true,"text":"private-thought"},{"text":"answer"},
            {"functionCall":{"name":"read","args":{"file":"private-args"}}}]},
        {"role":"user","parts":[{"functionResponse":{"name":"read","response":{"output":"private-output"}}},{"text":"now"}]}]});
    for (p, body) in [
        (Protocol::Chat, chat),
        (Protocol::Messages, messages),
        (Protocol::Responses, responses),
        (Protocol::Gemini, gemini),
    ] {
        let request = request::parse(p, body.to_string().as_bytes()).unwrap();
        let (text, prev) = context(&request, |s| Cow::Borrowed(s.trim()));
        assert_eq!(
            (text.as_str(), prev.user.as_str(), prev.reply.as_str()),
            ("now", "before", "answer"),
            "{p:?}"
        );
    }
}
#[test]
fn tool_only_reply_stops_at_previous_user() {
    let body = json!({"messages":[{"role":"user","content":"old"}, {"role":"assistant","content":"old answer"},
        {"role":"user","content":"before"},
        {"role":"assistant","content":[{"type":"tool_use","id":"t","name":"read","input":{}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"private-output"}]},
        {"role":"user","content":"now"}]});
    let req = request::parse(Protocol::Messages, body.to_string().as_bytes()).unwrap();
    let (text, prev) = context(&req, |s| Cow::Borrowed(s.trim()));
    assert_eq!(
        (text.as_str(), prev.user.as_str(), prev.reply.as_str()),
        ("now", "before", "")
    );
}

#[test]
fn excludes_injected_turns_and_non_text_parts() {
    let msg = json!({"messages":[{"role":"user","content":"actual request"},
        {"role":"assistant","content":"reply"},{"role":"user","content":"injected"},
        {"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.invalid/i"}}]}]});
    let req = request::parse(Protocol::Chat, msg.to_string().as_bytes()).unwrap();
    let (text, previous) = context(&req, |s| {
        Cow::Borrowed(if s == "injected" { "" } else { s })
    });
    assert_eq!(text, "actual request");
    assert_eq!((previous.user.as_str(), previous.reply.as_str()), ("", ""));
}

#[test]
fn unicode_cut_and_prompt_and_numbers() {
    let (_, _, mut q) = setup();
    let msg = json!({"messages":[{"role":"user","content":"甲".repeat(1100)},{"role":"assistant","content":"乙".repeat(1100)},{"role":"user","content":"丙".repeat(4100)}]});
    let req = request::parse(Protocol::Chat, msg.to_string().as_bytes()).unwrap();
    (q.text, q.previous) = context(&req, |s| Cow::Borrowed(s));
    assert_eq!(
        q.text,
        format!("{}\n…\n{}", "丙".repeat(3000), "丙".repeat(1000))
    );
    assert_eq!(
        q.previous.user,
        format!("{}\n…\n{}", "甲".repeat(750), "甲".repeat(250))
    );
    assert_eq!(q.previous.reply, format!("…{}", "乙".repeat(1000)));
    q.previous.intent = "read".into();
    q.previous.effort = "low".into();
    q.effort = true;
    let prompt = q.body(Task::Intent, "none");
    assert_eq!(prompt["reasoning_effort"], "none");
    assert!(
        prompt["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("was of kind 2")
    );
    let effort = q.body(Task::Effort, "");
    assert!(effort.get("reasoning_effort").is_none());
    let levels = effort["messages"][1]["content"].as_str().unwrap();
    for (i, name) in ["low", "medium", "high", "xhigh"].into_iter().enumerate() {
        let number = (i + 1).to_string();
        assert!(
            levels
                .lines()
                .any(|s| s.starts_with(&format!("{number}. {name}: ")))
        );
        assert_eq!(q.parse("0", &number).unwrap().effort, name);
    }
    assert!(
        effort["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("needed level 1")
    );
    let v = q.parse("kind 2. No 3", "4").unwrap();
    assert_eq!(
        (v.intent.as_str(), v.effort.as_str(), v.score),
        ("read", "xhigh", 3.)
    );
    for (intent, level) in [
        ("3", "1"),
        ("none", "1"),
        ("1", "0"),
        ("0", "5"),
        ("１", "1"),
    ] {
        assert_eq!(q.parse(intent, level), Err(Failure::InvalidAnswer));
    }
}
