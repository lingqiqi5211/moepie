//! Which account, host and parent a conversation belongs to, and what survives
//! a clock rollback, a failed write or a restart.
use super::*;
use moepie_core::routes::groups::{Group, RuleRequest};
use moepie_gateway::{
    affinity::{Affinity, Policy, RuleInput, cold_after, stands_in},
    session::SessionKey,
};
use moepie_protocol::ir::{self, Role, Usage};
use serde_json::{json, value::to_raw_value};
use std::{fs, time::Duration};
use tokio::time::sleep;

const MINUTE: i64 = 60_000;
const NEW_TURN: Turn = Turn {
    number: 1,
    within: false,
};

fn tokens(n: u64) -> Usage {
    Usage {
        input: Some(n),
        ..Default::default()
    }
}
fn at(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap()
}
/// A route on one key that speaks only `only`.
fn keyed(
    [chat, responses, anthropic]: [&str; 3],
    preset: Option<&str>,
    only: Option<Protocol>,
) -> Candidate {
    let mut c = route("a");
    let p = Arc::make_mut(&mut c.provider);
    let url = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    p.preset = preset.map(str::to_owned);
    p.endpoints.chat = url(chat);
    p.endpoints.responses = url(responses);
    p.endpoints.anthropic = url(anthropic);
    p.keys[0].protocol = only;
    c.credential = Credential::Key(p.keys[0].clone());
    c
}
fn prompt_key(c: &Candidate) -> bool {
    session("s")
        .prompt_cache_key(c, &Request::default())
        .is_some()
}

#[test]
fn a_key_is_judged_by_the_endpoint_it_uses() {
    let relay = "https://relay.invalid/v1";
    let deepseek = "https://api.deepseek.com/anthropic";
    let hour = 60 * MINUTE;
    for (only, cold) in [
        (None, 5 * MINUTE),
        (Some(Protocol::Chat), 5 * MINUTE),
        (Some(Protocol::Messages), hour),
    ] {
        let c = keyed([relay, "", deepseek], None, only);
        assert_eq!(cold_after(&c), cold);
        let t = Affinity::default();
        let k = session("s").key("", "a");
        t.remember(k, &c, completion(1, &tokens(4096), false, 0));
        let d = t.decide(k, Policy::default(), &[c], (5 * MINUTE + 1, Mode::Advance));
        assert_eq!(d.why, if cold == hour { "cache" } else { "cold" });
    }
    // Only OpenAI's own API gets the field from a preset.
    let openai = "https://api.openai.com/v1";
    for (only, yes) in [
        (None, false),
        (Some(Protocol::Chat), false),
        (Some(Protocol::Responses), true),
    ] {
        let c = keyed([relay, openai, ""], Some("openai"), only);
        assert_eq!(prompt_key(&c), yes);
    }
    // Bedrock never gets it, though the same provider's relay does.
    let bedrock = "https://bedrock-runtime.us-east-1.amazonaws.com";
    for (only, yes) in [(Protocol::Chat, true), (Protocol::Messages, false)] {
        let c = keyed([relay, "", bedrock], None, Some(only));
        assert_eq!(prompt_key(&c), yes);
    }
}

#[test]
fn an_address_nothing_can_be_sent_to_is_passed_over() {
    for bad in [
        "api.example.invalid/v1",
        "https://",
        "ftp://relay.invalid",
        " ",
    ] {
        let c = keyed([bad, "https://api.deepseek.com/v1", ""], None, None);
        assert_eq!(cold_after(&c), 60 * MINUTE, "{bad:?}");
        let c = keyed([bad, "https://api.openai.com/v1", ""], Some("openai"), None);
        assert!(prompt_key(&c), "{bad:?}");
        assert!(!prompt_key(&keyed([bad, "", ""], None, None)), "{bad:?}");
    }
}

#[test]
fn a_decision_url_cannot_stand_in_for_a_plugin_or_a_filtered_endpoint() {
    let relay = "https://relay.invalid/v1";
    let decide = "https://api.deepseek.com/v1";
    for (chat, only, expected) in [
        ("plugin://example", None, (false, 5 * MINUTE)),
        (relay, Some(Protocol::Responses), (false, 5 * MINUTE)),
        ("ftp://invalid", None, (false, 5 * MINUTE)),
        ("", None, (true, 60 * MINUTE)),
        ("", Some(Protocol::Responses), (false, 5 * MINUTE)),
        (relay, None, (true, 5 * MINUTE)),
    ] {
        let mut c = keyed([chat, "", ""], None, only);
        Arc::make_mut(&mut c.provider).decide = Some(decide.into());
        assert_eq!((prompt_key(&c), cold_after(&c)), expected, "{chat:?}");
    }
}

#[test]
fn a_title_and_a_subagent_have_separate_parents() {
    let title = r#"{"thread_source":"thread_title","forked_from_thread_id":"main"}"#;
    let codex = r#"{"thread_source":"subagent","parent_thread_id":"main"}"#;
    let (own, main) = (("x-opencode-session-id", "child"), "main");
    let parent = ("x-opencode-parent-session-id", main);
    let short = ("x-parent-session-id", "other");
    let affinity = ("x-opencode-session", main);
    let helper = ("x-openai-subagent", "guardian");
    let thread = ("x-codex-parent-thread-id", main);
    let meta = |s| ("x-codex-turn-metadata", s);
    let agent = ("x-claude-code-agent-id", "a");
    let mut wrong = Vec::new();
    for (name, extra, title, subagent) in [
        ("title helper", vec![meta(title)], main, ""),
        ("other helper", vec![helper, thread], "", ""),
        ("codex subagent", vec![meta(codex)], "", main),
        ("claude names its own", vec![meta(codex), agent], "", ""),
        (
            "opencode child",
            vec![own, parent, short, affinity],
            "",
            main,
        ),
        (
            "opencode short name",
            vec![own, short, affinity],
            "",
            "other",
        ),
        ("opencode root", vec![own, affinity], "", ""),
        ("parent without a child", vec![parent, short], "", ""),
        (
            "its own parent",
            vec![own, ("x-opencode-parent-session-id", "child")],
            "",
            "",
        ),
    ] {
        let mut h = headers(&[("session_id", "aux")]);
        h.extend(headers(&extra));
        let s = Session::identify(&h, b"{}", &Request::default());
        let read = |p: Option<String>| p.unwrap_or_default();
        let got = (read(s.title_parent), read(s.subagent_parent));
        if (&*got.0, &*got.1) != (title, subagent) {
            wrong.push((name, got));
        }
    }
    assert_eq!(wrong, []);
}

#[test]
fn a_provider_without_an_address_gets_no_prompt_key() {
    let mut c = keyed(["", "", ""], None, None);
    assert!(!prompt_key(&c));
    c.credential = Credential::None;
    assert!(!prompt_key(&c));
    let mut c = keyed(["https://relay.invalid/v1", "", ""], None, None);
    assert!(prompt_key(&c));
    c.credential = Credential::None;
    assert!(prompt_key(&c));
    Arc::make_mut(&mut c.provider).account_only = true;
    assert!(!prompt_key(&c));
}

#[test]
fn writes_after_a_clock_rollback_keep_each_other() {
    let t = Affinity::default();
    let s = session("s");
    let key = |i: usize| s.key("", &i.to_string());
    let c = route("a");
    let write = |i, now| t.remember(key(i), &c, completion(i, &tokens(1), false, now));
    for i in 0..4096 {
        write(i, 1_000_000);
    }
    for i in 0..3 {
        write(4096 + i, 940_000 + i as i64);
    }
    for i in 4096..4099 {
        assert_eq!(t.get(key(i), 940_002).map(|a| a.turn), Some(i));
    }
    let left = (0..5).map(|i| t.get(key(i), 940_002).is_some());
    assert_eq!(left.collect::<Vec<_>>(), [false, false, false, true, true]);
}

/// A folder in the file's place fails the replacement on every system.
#[tokio::test(start_paused = true)]
async fn a_failed_write_is_tried_again_without_a_change() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let k = session("s").key("", "m");
    let t = Affinity::open(path.clone(), 0).await;
    fs::create_dir(&path).unwrap();
    t.remember(k, &route("a"), completion(7, &tokens(1), false, 0));
    // Tried at 2, 4, 8, 16, 32, 64 and 124 seconds, then once a minute.
    sleep(Duration::from_secs(125)).await;
    fs::remove_dir(&path).unwrap();
    sleep(Duration::from_secs(58)).await;
    assert!(!path.exists());
    sleep(Duration::from_secs(2)).await;
    // Not flushed first, since that would write what the retry had not.
    let again = Affinity::open(path.clone(), 0).await;
    assert_eq!(again.get(k, 0).map(|a| a.turn), Some(7));

    // The wait starts over after a success, also when a flush failed.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    t.remember(k, &route("a"), completion(8, &tokens(1), false, 0));
    assert!(t.flush().await.is_err());
    fs::remove_dir(&path).unwrap();
    sleep(Duration::from_secs(3)).await;
    let again = Affinity::open(path, 0).await;
    assert_eq!(again.get(k, 0).map(|a| a.turn), Some(8));
}

struct Ask<'a> {
    group: &'a Group,
    pick: &'a str,
    turn: usize,
    now: i64,
}
fn ask(t: &Affinity, k: SessionKey, a: Ask<'_>, query: &RuleRequest) -> (String, String) {
    let d = t.rule(
        k,
        Turn {
            number: a.turn,
            within: false,
        },
        RuleInput {
            now: at(a.now),
            group: a.group,
            query,
            contexts: &Default::default(),
            pick: a.pick,
        },
    );
    (d.effort, d.wanted)
}

#[test]
fn a_rule_uses_the_time_of_the_request() {
    let group: Group = serde_json::from_value(json!({"rules":[
        {"use":"night","time":{"from":"01:00","to":"02:00","zone":"UTC"}},
        {"use":"day","tokens":1}
    ]}))
    .unwrap();
    let t = Affinity::default();
    let night = 90 * MINUTE;
    for (now, said, want) in [
        (night, None, "night"),
        (night, Some(at(0)), "night"),
        (0, Some(at(night)), "day"),
    ] {
        let query = RuleRequest {
            tokens: 5,
            at: said,
            ..Default::default()
        };
        let input = RuleInput {
            now: at(now),
            group: &group,
            query: &query,
            contexts: &Default::default(),
            pick: "",
        };
        let d = t.rule(session("s").rule_key("", "g"), NEW_TURN, input);
        assert_eq!(d.hit.targets, [want]);
    }
}

#[test]
fn an_account_is_spent_by_its_providers_own_choice() {
    let t = Affinity::default();
    let k = session("s").key("", "g");
    let mut cs = [route("a"), route("b")];
    cs[0].place = 1;
    cs[1].place = 2;
    t.remember(k, &cs[1], completion(1, &tokens(4096), false, 0));
    for (group, own, used, spent) in [
        ("drain", "", 99., true),
        ("order", "", 98., true),
        ("", "drain", 99., false),
        ("", "order", 100., true),
        ("my-plugin/custom", "my-plugin/custom", 98.5, true),
        ("my-plugin/custom", "my-plugin/custom", 97.5, false),
    ] {
        for c in &mut cs {
            c.row.routing = group.into();
            c.row.seat.known = true;
            c.row.seat.used = used;
            Arc::make_mut(&mut c.provider)
                .routing
                .insert("routing".into(), to_raw_value(own).unwrap());
        }
        let policy = Policy {
            mode: "session",
            ..Default::default()
        };
        let why = t.decide(k, policy, &cs, (1, Mode::Advance)).why;
        let name = format!("{group}/{own} at {used}");
        assert_eq!(why, if spent { "spent" } else { "session" }, "{name}");
        assert_eq!(stands_in(&cs[1], &cs), spent, "{name}");
    }
}

#[test]
fn reasoning_turned_off_gets_no_automatic_effort() {
    let group: Group = serde_json::from_value(json!({"effort":"auto"})).unwrap();
    for (body, want) in [
        (r#"{"messages":[],"reasoning_effort":"none"}"#, ""),
        (r#"{"messages":[],"reasoning_effort":"low"}"#, "high"),
    ] {
        let req = parse(Protocol::Chat, body.as_bytes()).unwrap();
        // The codec keeps a level for vendors that can't turn reasoning off.
        assert_eq!(req.effort.as_deref(), Some("low"));
        let query = RuleRequest {
            at: Some(at(0)),
            thinking: req.thinking == Some(true),
            effort: req.effort.unwrap(),
            ..Default::default()
        };
        let t = Affinity::default();
        let k = session("s").rule_key("", "g");
        let turn = Ask {
            group: &group,
            pick: "high",
            turn: 1,
            now: 0,
        };
        assert_eq!(ask(&t, k, turn, &query), (want.into(), String::new()));
        assert_eq!(t.previous_rule(k, 0).unwrap().1, want);
    }
}

// What agents put in as the user, shortened from 0.1.17's user_said_test.go.
const AGENTS_MD: &str =
    "# AGENTS.md instructions for /home/me/app\n\n<INSTRUCTIONS>\nRun the tests.\n</INSTRUCTIONS>";
const CONTEXT: &str = "<environment_context>\n  <cwd>/home/me/app</cwd>\n</environment_context>";
const AGENT_LIST: &str =
    "Available agent types for the Agent tool:\n- general-purpose: Researches questions.";
const PLUGIN: &str = "<plugin_reference>\nPlugins:\n- id: \"example\"\n</plugin_reference>";
const TODO: &str =
    "The TodoWrite tool hasn't been used recently. If you're working on tasks, use it.";
const NOTICE: &str = "<task-notification>\n<status>completed</status>\n</task-notification>";
const BROWSER: &str = "# In app browser:\n<in-app-browser-context source=\"ambient\">\nhttps://example.invalid/\n</in-app-browser-context>\n\n";
const REMINDER: &str =
    "<system-reminder source=\"goal\">\nKeep working toward the goal.\n</system-reminder>";

fn talk(turns: &[(Role, &[&str])]) -> Session {
    let mut req = Request::default();
    for (role, texts) in turns {
        req.turns.push(ir::Turn {
            role: *role,
            parts: texts
                .iter()
                .map(|s| ir::Content::Text(s.to_string()).into())
                .collect(),
        });
    }
    Session::identify(&HeaderMap::new(), b"", &req)
}

#[test]
fn text_put_in_by_the_agent_is_not_the_users() {
    use Role::{Assistant, User};
    let key = |s: Session| s.rule_key("", "g");
    let first = key(talk(&[(User, &["fix the bug"])]));
    let todo = format!("<system-reminder>\n{TODO}\n</system-reminder>");
    let request = format!("{BROWSER}## My request for Codex:\nfix the bug");
    let empty = format!("{BROWSER}## My request for Codex:\n");
    let plain = format!("{BROWSER}## My request:\nfix the bug");
    let injected = [
        AGENTS_MD, CONTEXT, AGENT_LIST, PLUGIN, TODO, NOTICE, REMINDER, &todo, &empty,
    ];
    for text in injected {
        // Beside the first words, or before them in a turn of its own.
        for s in [
            talk(&[(User, &[text, "fix the bug"])]),
            talk(&[(User, &["fix the bug", text])]),
            talk(&[(User, &[text]), (User, &["fix the bug"])]),
        ] {
            assert_eq!(s.turn, NEW_TURN, "{text}");
            assert_eq!(key(s), first, "{text}");
        }
        // After an answer it carries the turn on.
        let s = talk(&[
            (User, &["fix the bug"]),
            (Assistant, &["done"]),
            (User, &[text]),
        ]);
        let within = Turn {
            number: 1,
            within: true,
        };
        assert_eq!(s.turn, within, "{text}");
    }
    for text in [request.as_str(), &plain] {
        assert_eq!(key(talk(&[(User, &[text])])), first, "{text}");
    }
    let next = talk(&[
        (User, &["fix the bug"]),
        (Assistant, &["done"]),
        (User, &[&request]),
    ]);
    assert_eq!(next.turn.number, 2);
    assert_ne!(first, key(talk(&[(User, &["map the deployer"])])));

    // With nothing said yet, the first message as sent still tells them apart.
    let silent = |text: &str| talk(&[(User, &[text])]);
    assert_eq!(silent(CONTEXT).turn, Turn::default());
    assert_eq!(key(silent(CONTEXT)), key(silent(CONTEXT)));
    assert_ne!(key(silent(CONTEXT)), key(silent(AGENT_LIST)));
    assert_ne!(key(silent(&empty)), key(silent(CONTEXT)));
}

#[test]
fn an_ordered_group_keeps_a_member_through_a_change_of_key() {
    let nested = |c: &mut Candidate, id: &str| {
        c.row.member.via = vec![Arc::new(Group {
            id: id.into(),
            ..Default::default()
        })];
    };
    let mut sibling = route("a");
    sibling.row.key = "a2".into();
    let mut inside = [route("a"), route("b"), route("b")];
    nested(&mut inside[0], "one");
    nested(&mut inside[1], "one");
    nested(&mut inside[2], "two");
    let [one, same, two] = inside;
    let mut deeper = sibling.clone();
    deeper.row.member.effort = "high".into();
    for (name, first, kept, moves) in [
        ("another key", route("a"), sibling, false),
        ("another effort", route("a"), deeper, true),
        ("another provider", route("a"), route("b"), true),
        ("the same nested group", one.clone(), same, false),
        ("another nested group", one.clone(), two, true),
        ("out of a nested group", one, route("b"), true),
    ] {
        let t = Affinity::default();
        let k = session("s").key("", "g");
        t.remember(k, &kept, completion(1, &tokens(4096), false, 0));
        let cs = [first, kept];
        let why = |within| {
            let policy = Policy {
                turn: Turn { number: 2, within },
                routing: "order",
                group: true,
                ..Default::default()
            };
            t.decide(k, policy, &cs, (1, Mode::Advance)).why
        };
        assert_eq!(why(false), if moves { "order" } else { "cache" }, "{name}");
        assert_eq!(why(true), "turn", "{name}");
    }
}

#[tokio::test]
async fn automatic_effort_is_kept_across_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let group: Group = serde_json::from_value(json!({"effort":"auto"})).unwrap();
    let k = session("s").rule_key("", "g");
    let decide = |t: &Affinity, turn, now, pick| {
        let query = RuleRequest {
            at: Some(at(now)),
            tokens: 2000,
            thinking: true,
            ..Default::default()
        };
        let group = &group;
        ask(
            t,
            k,
            Ask {
                group,
                pick,
                turn,
                now,
            },
            &query,
        )
    };
    let kept = ("xhigh".to_owned(), "low".to_owned());
    let taken = |s: &str| (s.to_owned(), String::new());
    let hour = Usage {
        cache_write: Some(2000),
        cache_write_1h: Some(2000),
        ..Default::default()
    };
    for (usage, cold) in [(tokens(2000), 5 * MINUTE), (hour, 60 * MINUTE)] {
        let path = tmp.path().join(cold.to_string());
        let t = Affinity::open(path.clone(), 0).await;
        assert_eq!(decide(&t, 1, 0, "xhigh"), taken("xhigh"));
        t.rule_answered(k, &route("a"), &usage, 0);
        t.flush().await.unwrap();
        // Lower than before, but the prompt cache is still warm. Each restart
        // has its own copy since a decision changes the file.
        for (now, want) in [(cold, &kept), (cold + 1, &taken("low"))] {
            let copy = tmp.path().join(now.to_string() + "-restart");
            fs::copy(&path, &copy).unwrap();
            let t = Affinity::open(copy, now).await;
            assert_eq!(&decide(&t, 2, now, "low"), want);
        }
    }
}

#[test]
fn reading_an_hour_cache_keeps_the_effort_another_hour() {
    let t = Affinity::default();
    let group: Group = serde_json::from_value(json!({"effort":"auto"})).unwrap();
    let k = session("s").rule_key("", "g");
    let decide = |turn, now, pick| {
        let query = RuleRequest {
            at: Some(at(now)),
            tokens: 2000,
            thinking: true,
            ..Default::default()
        };
        let group = &group;
        ask(
            &t,
            k,
            Ask {
                group,
                pick,
                turn,
                now,
            },
            &query,
        )
        .0
    };
    let usage = |read, write| Usage {
        cache_read: Some(read),
        cache_write: Some(write),
        cache_write_1h: Some(write),
        ..Default::default()
    };
    let hour = 60 * MINUTE;
    decide(1, 0, "high");
    t.rule_answered(k, &route("a"), &usage(0, 2000), 0);
    assert_eq!(decide(2, hour, "high"), "high");
    t.rule_answered(k, &route("a"), &usage(2000, 0), hour);
    assert_eq!(decide(3, 2 * hour, "low"), "high");
    // A read of only part of it says that the rest is gone.
    t.rule_answered(k, &route("a"), &usage(1999, 0), 2 * hour);
    assert_eq!(decide(4, 2 * hour + 5 * MINUTE + 1, "low"), "low");
}
