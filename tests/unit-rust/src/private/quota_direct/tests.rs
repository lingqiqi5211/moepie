use super::*;

fn at(minutes: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
}

fn card(provider: &str, user: &str, used: f64) -> Card {
    Card {
        provider: provider.into(),
        user: user.into(),
        windows: vec![Window {
            name: "5 hours".into(),
            used,
            ..Window::default()
        }],
        ..Card::default()
    }
}

fn log(agent: &str, model: &str) -> Record {
    Record {
        agent: agent.into(),
        model: model.into(),
        source: "log".into(),
        input: 80,
        output: 8,
        status: 200,
        ..Record::default()
    }
}

fn scan<'a, 'h>(
    seats: &'a [Account<'a>],
    history: impl Fn(&Card, &Window) -> &'h [Point],
    events: Vec<Event>,
) -> Direct<'a> {
    Direct {
        attribution: Attribution::new(seats, history, events, at(180)),
        gateway: Gateway::default(),
        logs: Vec::new(),
    }
}

fn reading(minutes: i64, left: f64) -> Point {
    Point {
        at: at(minutes),
        left,
        start: None,
        resets_at: None,
        limit: 0.0,
    }
}

#[test]
fn gateway_response_wins_and_equal_token_calls_survive() {
    let card = card("codex", "display", 25.0);
    let seats = [Account {
        card: &card,
        id: "seat-a",
        aliases: &[],
    }];
    let mut scan = scan(&seats, |_, _| &[], Vec::new());
    let mut routed_copy = log("codex", "gpt");
    routed_copy.response_id = "resp-b".into();
    routed_copy.native_session = "child".into();

    let mut nearby = routed_copy.clone();
    nearby.response_id = "resp-a".into();
    nearby.request_id = "req-b".into();
    scan.push_log(at(60), nearby);

    let mut request_copy = log("codex", "gpt");
    request_copy.request_id = "req-only".into();
    scan.push_log(at(45), request_copy);
    scan.push_log(at(50), routed_copy.clone());
    routed_copy.session = "different parent grouping".into();
    scan.push_log(at(50), routed_copy);

    let mut own = log("codex", "gpt");
    scan.push_log(at(59), own.clone());
    scan.push_log(at(59), own.clone());
    own.response_id = "rejected-rsp".into();
    scan.push_log(at(61), own);

    scan.remember_gateway(&Record {
        response_id: "resp-b".into(),
        request_id: "req-b".into(),
        input: 500,
        ..Record::default()
    });
    scan.remember_gateway(&Record {
        request_id: "req-only".into(),
        input: 80,
        ..Record::default()
    });
    scan.remember_gateway(&Record {
        response_id: "rejected-rsp".into(),
        input: 80,
        rejected: true,
        ..Record::default()
    });

    let mut kept = Vec::new();
    assert_eq!(
        scan.finish(|_, row| kept.push(row.response_id)),
        Some(at(59))
    );
    assert_eq!(kept, ["resp-a", "", "", "rejected-rsp"]);
}

#[test]
fn aliases_and_single_used_account_resolve_to_stable_ids() {
    let used = card("claude", "display A", 25.0);
    let idle = card("claude", "display B", 0.0);
    let seats = [
        Account {
            card: &used,
            id: "a",
            aliases: &["old-login-a"],
        },
        Account {
            card: &idle,
            id: "b",
            aliases: &["old-login-b"],
        },
    ];
    let mut scan = scan(&seats, |_, _| &[], Vec::new());
    let mut row = log("claude", "claude-sonnet");
    row.session_provider = " Anthropic ".into();
    scan.push_log(at(10), row.clone());
    row.session_account = "OLD-LOGIN-B".into();
    scan.push_log(at(11), row.clone());
    row.session_account = "unknown".into();
    scan.push_log(at(12), row);
    scan.push_log(at(13), log("claude", "gpt-5"));
    let mut relay = log("claude", "claude-sonnet");
    relay.session_provider = "relay".into();
    scan.push_log(at(14), relay);

    let mut kept = Vec::new();
    assert_eq!(
        scan.finish(|_, row| kept.push(row.account_id)),
        Some(at(10))
    );
    assert_eq!(kept, ["a", "b"]);
}

#[test]
fn agy_switch_needs_drop_evidence_or_a_confirmed_observation() {
    let a = card("antigravity", "display A", 50.0);
    let b = card("antigravity", "display B", 40.0);
    let seats = [
        Account {
            card: &a,
            id: "a",
            aliases: &["agy-a"],
        },
        Account {
            card: &b,
            id: "b",
            aliases: &["agy-b"],
        },
    ];
    let a_history = [
        reading(0, 100.0),
        reading(90, 80.0),
        reading(120, 70.0),
        reading(150, 50.0),
        reading(180, 50.0),
    ];
    let b_history = [
        reading(0, 100.0),
        reading(90, 80.0),
        reading(120, 60.0),
        reading(150, 60.0),
        reading(180, 60.0),
    ];
    let events = vec![Event {
        at: at(60),
        prev: "agy-a".into(),
        user: "agy-b".into(),
    }];
    let mut scan = scan(
        &seats,
        |card, _| {
            if card.user == "display A" {
                &a_history
            } else {
                &b_history
            }
        },
        events,
    );

    for minute in [-1, 30, 75, 105, 135, 165] {
        scan.push_log(at(minute), log("agy", "gemini"));
    }
    let mut kept = Vec::new();
    assert_eq!(
        scan.finish(|_, row| kept.push(row.account_id)),
        Some(at(30))
    );
    assert_eq!(kept, ["a", "b", "a", "b"]);
}

#[test]
fn completion_is_capped_and_a_flat_short_window_blocks_a_long_drop() {
    let mut card = card("codex", "display", 25.0);
    card.windows.push(Window {
        name: "7 days".into(),
        used: 30.0,
        ..Window::default()
    });
    let seats = [Account {
        card: &card,
        id: "a",
        aliases: &[],
    }];
    let short = [reading(0, 75.0), reading(30, 75.0), reading(180, 70.0)];
    let long = [reading(0, 95.0), reading(180, 70.0)];
    let scan = scan(
        &seats,
        |_, w| -> &[Point] { if w.name == "5 hours" { &short } else { &long } },
        Vec::new(),
    );
    let track = &scan.attribution.tracks["codex"][0];

    assert!(track.drop_at("gpt", at(15)).is_none());
    assert!(track.drop_at("gpt", completion(at(15), i64::MAX)).is_some());
    assert_eq!(completion(at(15), i64::MAX), at(45));
    assert_eq!(completion(at(15), -1), at(15));
}
