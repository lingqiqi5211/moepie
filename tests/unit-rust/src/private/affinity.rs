use super::*;
use crate::{plan::AppliedRule, session::Session};
use moepie_core::{
    providers::ProviderSettings,
    routes::{Planning, Scheduler, groups::Policy as MemberPolicy},
};

#[test]
fn completion_between_preview_and_commit_survives() {
    interleaved(150_000, 4096);
}

fn interleaved(tokens: u64, write: u64) {
    let table = Affinity::default();
    let session = Session::identify(&Default::default(), b"{}", &Default::default());
    let key = session.rule_key("caller", "team");
    let group: Group = serde_json::from_str(r#"{"effort":"auto"}"#).unwrap();
    let contexts = HashMap::new();
    let query = RuleRequest {
        thinking: true,
        tokens: 1000,
        ..Default::default()
    };
    let decide = |number, mode, pick| {
        table.decide_rule(
            key,
            Turn {
                number,
                within: false,
            },
            RuleInput {
                now: Timestamp::from_millisecond(number as i64).unwrap(),
                group: &group,
                query: &query,
                contexts: &contexts,
                pick,
            },
            mode,
        )
    };
    let route = Candidate {
        row: Scheduler::default().row(
            &Default::default(),
            &Default::default(),
            "",
            &Planning {
                now: Timestamp::UNIX_EPOCH,
                rests: &Default::default(),
                prices: None,
                defaults: &Default::default(),
                mode: routes::Mode::Peek,
            },
        ),
        provider: Arc::new(ProviderSettings::new("a")),
        credential: Credential::Account {
            agent: "codex".into(),
            id: "one".into(),
            user: String::new(),
        },
        policy: MemberPolicy {
            first_token: 0,
            patience: 0,
            sink: false,
        },
        fallback: false,
        place: 1,
    };
    let first = decide(1, routes::Mode::Advance, "low");
    assert_eq!(first.effort, "low");
    let mut second = AppliedRule {
        path: vec!["team".into()],
        key: Some(key),
        decision: decide(2, routes::Mode::Peek, "high"),
    };
    table.rule_answered(
        key,
        &route,
        &Usage {
            input: Some(tokens),
            cache_write_1h: Some(write),
            ..Default::default()
        },
        3,
    );
    table.commit(
        session.key("caller", "group/team"),
        &mut Decision::default(),
        std::slice::from_mut(&mut second),
    );
    let t = table.lock();
    let state = t.rules.get(key, 4).unwrap();
    assert_eq!((state.turn, state.effort.as_str()), (2, "high"));
    assert_eq!(
        (state.input, state.answered, state.cold),
        (i64::try_from(tokens).unwrap(), Some(3), HOUR)
    );
    assert_eq!((state.hour.at, state.hour.tokens), (3, write));
}

#[test]
#[ignore = "requires PLAN_OUT.review from the 53919f2f82 overlay"]
fn reference_53919_completions() {
    let path = std::env::var("MOEPIE_PLAN_REFERENCE").unwrap();
    let body = std::fs::read_to_string(format!("{path}.review")).unwrap();
    assert_eq!(body.lines().count(), 8);
    for line in body.lines() {
        let x: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(x["Input"], x["Tokens"]);
        assert_eq!(x["Hour"], x["Write"]);
        assert_eq!(x["Answered"], 3);
        // Go's whole-record assignment loses the concurrent cold interval.
        assert_eq!(x["Cold"], 0);
        interleaved(x["Tokens"].as_u64().unwrap(), x["Write"].as_u64().unwrap());
    }
}
