use std::fs;

use jiff::{Timestamp, civil::date, tz::TimeZone};
use moepie_core::usage::{
    Attempt, Decode, Dimension, Filter, Ledger, Page, Record, SqliteLedger, Totals, Unit, UpParts,
    viewer_zone,
};
use moepie_unit_tests::TestSandbox;

fn call() -> Record {
    Record {
        time: "2026-09-01T00:00:00Z".into(),
        provider: "p".into(),
        model: "sent".into(),
        status: 200,
        ..Record::default()
    }
}

fn book(home: &TestSandbox, rows: impl IntoIterator<Item = Record>) -> SqliteLedger {
    let db: SqliteLedger = Ledger::open(home.home()).unwrap();
    for row in rows {
        Ledger::try_append(&db, row.recorded().unwrap()).unwrap();
    }
    Ledger::flush(&db).unwrap();
    db
}

fn page(limit: u16) -> Page {
    Page {
        limit,
        cursor: None,
    }
}
fn ts(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[test]
fn cursor_is_stable_across_ties_and_backdated_inserts() {
    let home = TestSandbox::new();
    let db = book(
        &home,
        ["00.000000001", "01", "01", "01", "00", "00.000000002"].map(|s| Record {
            time: format!("2026-09-01T00:00:{s}Z"),
            ..call()
        }),
    );
    let f = Filter::default();
    let mut p = page(2);
    let mut ids = vec![];
    for i in 0..3 {
        let rows = db.requests(&f, &p).unwrap();
        assert_eq!(rows.items.len(), 2);
        ids.extend(rows.items.iter().map(|row| row.id));
        assert_eq!(rows.next_cursor.is_some(), i < 2);
        p.cursor = rows.next_cursor;
        if i == 0 {
            db.try_append(call().recorded().unwrap()).unwrap();
            db.flush().unwrap();
        }
    }
    assert_eq!(ids, [4, 3, 2, 6, 1, 5]);
    assert_eq!(db.requests(&f, &Page::default()).unwrap().items.len(), 7);
    assert!(db.requests(&f, &page(0)).is_err());
    p.cursor = Some("[500,0,0,2]".into());
    assert!(db.requests(&f, &p).is_err());
    p.cursor = Some("malformed".into());
    assert!(db.requests(&f, &p).is_err());
}

#[test]
fn all_exact_filters_intersect_and_detail_alone_loads_attempts() {
    let home = TestSandbox::new();
    let attempt = Attempt {
        id: "a1".into(),
        provider_id: "p".into(),
        model: "sent".into(),
        started_at: call().time,
        status: Some(502),
        elapsed_ms: 30,
    };
    let original = Record {
        provider: "p' OR 1=1 --".into(),
        account_id: "account-ref".into(),
        app: "local-app".into(),
        agent: "agent".into(),
        provider_account: "label".into(),
        caller_key_id: "caller".into(),
        provider_key_id: "vendor".into(),
        session: "session".into(),
        served: "answered".into(),
        route_id: 42,
        source: "reported".into(),
        attempts: vec![attempt],
        tries: 2,
        ttft_ms: 100,
        ms: 300,
        output: 40,
        response_id: "response".into(),
        request_id: "id".into(),
        tier_asked: "fast".into(),
        tier_sent: "priority".into(),
        tier_served: "default".into(),
        effort: "high".into(),
        native_session: "native".into(),
        session_provider: "creator".into(),
        session_account: "acct".into(),
        session_official_login: true,
        socket: true,
        stop: "end_turn".into(),
        subagent: "child".into(),
        parent_agent: "parent".into(),
        archive: "ref".into(),
        ..call()
    };
    let mut records = vec![original.clone()];
    for field in 0..12 {
        let mut r = original.clone();
        match field {
            0 => r.provider.clear(),
            1 => r.account_id.clear(),
            2 => r.provider_account.clear(),
            3 => r.model.clear(),
            4 => r.app.clear(),
            5 => r.agent.clear(),
            6 => r.caller_key_id.clear(),
            7 => r.provider_key_id.clear(),
            8 => r.session.clear(),
            9 => r.served.clear(),
            10 => r.route_id = 0,
            _ => r.source.clear(),
        }
        records.push(r);
    }
    let db = book(&home, records);
    let f = Filter {
        provider: Some(original.provider.clone()),
        account_id: Some("account-ref".into()),
        provider_account: Some("label".into()),
        model: Some("sent".into()),
        app: Some("local-app".into()),
        agent: Some("agent".into()),
        caller_key_id: Some("caller".into()),
        provider_key_id: Some("vendor".into()),
        session: Some("session".into()),
        served: Some("answered".into()),
        route_id: Some(42),
        source: Some("reported".into()),
        ..Filter::default()
    };
    let rows = db.requests(&f, &page(500)).unwrap();
    assert_eq!(rows.items.len(), 1);
    assert!(rows.items[0].record.attempts.is_empty());
    assert_eq!(
        rows.items[0].decode,
        Some(Decode {
            tokens: 40,
            ms: 200
        })
    );
    assert_eq!(db.totals(&f).unwrap().requests, 1);
    assert_eq!(
        db.request(rows.items[0].id).unwrap().unwrap().record,
        original
    );
    assert!(db.request(500).unwrap().is_none());
    let file = fs::read_to_string(home.path("usage.jsonl")).unwrap();
    for internal in ["attempts", "account-ref", "local-app"] {
        assert!(!file.contains(internal));
    }
}

#[test]
fn totals_keep_attempt_traffic_credits_and_priced_zero_separate() {
    let home = TestSandbox::new();
    let failure = Record {
        status: 502,
        err_type: "reply_loop".into(),
        tries: 3,
        input: 5,
        output: 50,
        ms: 2000,
        ttft_ms: 1000,
        ..call()
    };
    let db = book(
        &home,
        [
            Record {
                handed_on: true,
                credits: Some(1.5),
                up_bytes: 1000,
                down_bytes: 4,
                ..failure.clone()
            },
            failure,
            Record {
                error: "failed while streaming".into(),
                status: 200,
                tries: 2,
                ..call()
            },
            Record {
                tries: 2,
                cost: Some(0.0),
                credits: Some(0.0),
                input: 1,
                output: 12,
                up_bytes: 2000,
                down_bytes: 12,
                image_files_saved: -4,
                up_parts: Some(UpParts {
                    system: 400,
                    tools: 300,
                    images: 200,
                }),
                ..call()
            },
            Record {
                up_parts: Some(UpParts {
                    system: 20,
                    ..Default::default()
                }),
                ..call()
            },
            Record {
                source: "probe".into(),
                input: 500,
                cost: Some(100.),
                ..call()
            },
            Record {
                source: "mcp".into(),
                output: 100,
                ..call()
            },
            Record {
                source: "search".into(),
                status: 429,
                ..call()
            },
        ],
    );
    let expected = Totals {
        requests: 4,
        errors: 2,
        loops: 1,
        retried: 1,
        input: 11,
        output: 112,
        up_bytes: 3000,
        down_bytes: 16,
        image_files_saved: -4,
        up_calls: 2,
        up_measured: 2000,
        up_system: 400,
        up_tools: 300,
        up_images: 200,
        credits: Some(1.5),
        credited: 2,
        cost_usd: Some(0.),
        unpriced: 2,
        ..Totals::default()
    };
    let f = Filter::default();
    assert_eq!(db.requests(&f, &page(10)).unwrap().items.len(), 8);
    assert_eq!(db.totals(&f).unwrap(), expected);
    let grouped = db.groups(&f, Dimension::Model, &page(5)).unwrap();
    assert_eq!(grouped.groups[0].totals, expected);
    assert_eq!(grouped.totals, expected);
    let empty = Filter {
        provider: Some("missing".into()),
        ..f
    };
    assert_eq!(db.totals(&empty).unwrap(), Totals::default());
}

#[test]
fn rejected_calls_and_auxiliary_rows_are_listed_but_never_counted() {
    let home = TestSandbox::new();
    let list = Record {
        source: "probe".into(),
        kind: "model_list".into(),
        ..call()
    };
    let db = book(
        &home,
        [
            Record { input: 5, ..call() },
            Record {
                rejected: true,
                input: 88,
                ..call()
            },
            Record {
                provider: String::new(),
                status: 400,
                input: 90,
                ..call()
            },
            Record {
                status: 304,
                ..list.clone()
            },
            list.clone(),
            Record {
                status: 503,
                ..list.clone()
            },
            Record {
                error: "interrupted".into(),
                ..list.clone()
            },
            Record {
                status: 0,
                ..list.clone()
            },
            Record {
                kind: "provider_test".into(),
                ..list
            },
        ],
    );
    let path = db.database_path().to_owned();
    drop(db);
    let f = Filter::default();
    for pass in 0..2 {
        if pass == 1 {
            // v3 only excluded probe/MCP/search. Exercise both backfilled bits.
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch(
                    "UPDATE calls SET flags=(SELECT flags FROM calls WHERE id=1) WHERE id IN (2,3);
                 UPDATE calls SET flags=(SELECT flags FROM calls WHERE id=9) WHERE id IN (4,5);
                 DROP TABLE usage_holds; DROP INDEX by_issuer; ALTER TABLE calls DROP COLUMN issuer;
                 DROP INDEX reported_ids; DROP TABLE usage_export; DROP TABLE usage_clears; PRAGMA user_version=3;",
                )
                .unwrap();
        }
        let db = SqliteLedger::open(home.home()).unwrap();
        let rows = db.requests(&f, &page(50)).unwrap();
        assert_eq!(
            rows.items.iter().map(|r| r.id).collect::<Vec<_>>(),
            [9, 8, 7, 6, 3, 2, 1]
        );
        assert!(rows.items[4].record.is_rejected());
        let t = db.totals(&f).unwrap();
        assert_eq!((t.requests, t.input, t.errors), (1, 5, 0));
        assert_eq!(
            db.groups(&f, Dimension::Provider, &page(1)).unwrap().groups[0].totals,
            t
        );
    }
    assert_eq!(
        fs::read_to_string(home.path("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        9
    );
}

#[test]
fn provider_scopes_do_not_merge_accounts_models_or_upstream_keys() {
    let home = TestSandbox::new();
    let db = book(
        &home,
        [("a", "desk", 10), ("b", "desk", 20), ("b", "server", 30)].map(
            |(provider, key, input)| Record {
                provider: provider.into(),
                caller_key_id: key.into(),
                provider_key_id: "primary".into(),
                provider_account: "shared".into(),
                input,
                route_id: if input > 10 { 456 } else { 123 },
                ..call()
            },
        ),
    );
    let f = Filter::default();
    for dim in [
        Dimension::ProviderAccount,
        Dimension::ModelAtProvider,
        Dimension::ProviderKey,
    ] {
        let mut p = page(1);
        for (provider, tokens) in [("a", 10), ("b", 50)] {
            let report = db.groups(&f, dim, &p).unwrap();
            assert_eq!(report.totals.input, 60);
            assert_eq!(report.groups[0].provider.as_deref(), Some(provider));
            assert_eq!(report.groups[0].totals.input, tokens);
            p.cursor = report.next_cursor;
            if provider == "a" && dim == Dimension::ModelAtProvider {
                assert!(db.groups(&f, Dimension::Model, &p).is_err());
            }
        }
        assert!(p.cursor.is_none());
    }
    let callers = db.groups(&f, Dimension::CallerKey, &page(50)).unwrap();
    assert_eq!(callers.groups.len(), 2);
    assert!(
        callers
            .groups
            .iter()
            .all(|g| g.totals.input == 30 && g.provider.is_none())
    );
    assert_eq!(
        db.groups(&f, Dimension::Model, &page(5))
            .unwrap()
            .groups
            .len(),
        1
    );
    let selected = Filter {
        route_id: Some(456),
        caller_key_id: Some("desk".into()),
        ..f
    };
    assert_eq!(db.totals(&selected).unwrap().input, 20);
}

#[test]
fn unknown_cache_excludes_only_uncounted_prompts() {
    let home = TestSandbox::new();
    let db = book(
        &home,
        [
            Record {
                provider: "kiro".into(),
                input: 148000,
                ..call()
            },
            Record {
                provider: "kiro-plugin".into(),
                input: 90000,
                ..call()
            },
            Record {
                cache_unknown: true,
                input: 1500,
                ..call()
            },
            Record {
                provider: "kiro".into(),
                input: 500,
                cache_read: 9000,
                cache_write: 500,
                cache_write_1h: 125,
                ..call()
            },
            Record {
                provider: "known".into(),
                input: 1000,
                ..call()
            },
        ],
    );
    let totals = db.totals(&Filter::default()).unwrap();
    assert_eq!(
        (totals.cache_unknown, totals.cache_unknown_calls),
        (239500, 3)
    );
    assert_eq!((totals.cache_write, totals.cache_write_1h), (500, 125));
    assert_eq!(totals.hit_rate(), Some(9000. / 11000.));
    let for_provider = |p: &str| {
        db.totals(&Filter {
            provider: Some(p.into()),
            ..Default::default()
        })
        .unwrap()
        .hit_rate()
    };
    assert_eq!(for_provider("kiro"), Some(0.9));
    assert_eq!(for_provider("kiro-plugin"), None);
    assert_eq!(for_provider("known"), Some(0.0));
    assert!(db.request(1).unwrap().unwrap().record.cache_unknown);
    assert!(!db.request(4).unwrap().unwrap().record.cache_unknown);
    assert!(!db.request(5).unwrap().unwrap().record.cache_unknown);
}

#[test]
fn successful_streams_sum_windows_instead_of_averaging_rates() {
    let home = TestSandbox::new();
    let r = Record {
        output: 2200,
        reasoning: 2000,
        ms: 15500,
        ttft_ms: 14000,
        first_text_ms: 14000,
        ..call()
    };
    let db = book(
        &home,
        [
            r.clone(),
            r.clone(),
            Record { status: 500, ..r },
            Record {
                output: 1300,
                reasoning: 1000,
                ms: 9000,
                ttft_ms: 6000,
                first_text_ms: 6000,
                ..call()
            },
            Record {
                output: 8264,
                ms: 24360,
                ttft_ms: 24359,
                ..call()
            },
            Record {
                output: 999,
                ms: 1000,
                ..call()
            },
        ],
    );
    let f = Filter::calendar(ts("2026-09-01T12:00:00Z"), 1, &TimeZone::UTC).unwrap();
    let t = db.totals(&f).unwrap();
    assert_eq!(
        (t.requests, t.timed, t.decode_n, t.reasoning),
        (6, 4, 3, 7000)
    );
    assert_eq!(t.mean_ttft_ms(), (28000 + 6000 + 24359) / 4);
    assert_eq!((t.decode_out, t.decode_ms), (700, 6000));
    assert_eq!(t.speed(), 700. / 6.);
    assert_eq!(
        db.series(&f, Unit::Hour, &TimeZone::UTC).unwrap()[0].totals,
        t
    );
    assert_eq!(
        db.groups(&f, Dimension::Provider, &page(2)).unwrap().groups[0].totals,
        t
    );
}

#[test]
fn group_pages_preserve_nulls_all_dimensions_and_session_owners() {
    let home = TestSandbox::new();
    let full = Record {
        app: "app".into(),
        agent: "a".into(),
        account_id: "id".into(),
        host: "relay as old as acct".into(),
        caller_key_id: "c".into(),
        provider_key_id: "k".into(),
        session: "s".into(),
        served: "actual".into(),
        upstream: "up".into(),
        source: "reported".into(),
        input: 10,
        ..call()
    };
    let db = book(
        &home,
        [
            full.clone(),
            Record {
                agent: "b".into(),
                ..full
            },
            Record {
                provider: String::new(),
                model: String::new(),
                ..call()
            },
        ],
    );
    let f = Filter::default();
    use Dimension::*;
    for (dimension, want) in [
        (Provider, "p"),
        (App, "app"),
        (AccountId, "id"),
        (ProviderAccount, "acct"),
        (Model, "sent"),
        (Served, "actual"),
        (CallerKey, "c"),
        (ProviderKey, "k"),
        (Upstream, "up"),
        (Source, "reported"),
    ] {
        let r = db.groups(&f, dimension, &page(10)).unwrap();
        assert_eq!(r.groups.len(), 2);
        assert_eq!(r.groups[0].value, None);
        assert_eq!(r.groups[1].value.as_deref(), Some(want));
        assert_eq!(r.groups[1].totals.input, 20);
    }
    let agents = db.groups(&f, Agent, &page(10)).unwrap();
    assert_eq!(agents.groups.len(), 3);
    let mut p = page(1);
    for want in [None, Some("a"), Some("b")] {
        let report = db.groups(&f, Session, &p).unwrap();
        assert_eq!(report.totals.requests, 3);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].session_agent.as_deref(), want);
        assert_eq!(report.groups[0].value.as_deref(), want.map(|_| "s"));
        p.cursor = report.next_cursor;
        if want.is_none() {
            assert!(db.groups(&f, App, &p).is_err());
            db.try_append(
                Record {
                    session: "s".into(),
                    agent: "a".into(),
                    ..call()
                }
                .recorded()
                .unwrap(),
            )
            .unwrap();
            db.flush().unwrap();
        }
    }
    assert!(p.cursor.is_none());
}

#[test]
fn viewer_days_include_both_dates_and_clip_the_first_and_last_buckets() {
    let home = TestSandbox::new();
    let zone = viewer_zone("Asia/Shanghai");
    for name in ["", "Local", "never/exists"] {
        assert_eq!(viewer_zone(name), TimeZone::system());
    }
    let f = Filter::days(date(2026, 9, 2), date(2026, 9, 1), &zone).unwrap();
    assert_eq!(f.from, Some(ts("2026-08-31T16:00:00Z")));
    assert_eq!(f.to, Some(ts("2026-09-02T16:00:00Z")));
    let db = book(
        &home,
        [
            "2026-08-31T15:59:59.999999999Z",
            "2026-08-31T16:00:00Z",
            "2026-09-01T16:00:00.000000001Z",
            "2026-09-02T15:59:59.999999999Z",
            "2026-09-02T16:00:00Z",
        ]
        .map(|t| Record {
            time: t.into(),
            ..call()
        }),
    );
    let days = db.series(&f, Unit::Day, &zone).unwrap();
    assert_eq!(
        days.iter().map(|p| p.totals.requests).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(db.totals(&f).unwrap().requests, 3);
    let clipped = Filter {
        from: Some(ts("2026-08-31T16:00:00.000000001Z")),
        to: Some(ts("2026-09-02T15:59:59.999999999Z")),
        ..Default::default()
    };
    let hours = db.series(&clipped, Unit::Hour, &zone).unwrap();
    assert_eq!(hours.len(), 48);
    assert_eq!(hours[0].start, f.from.unwrap());
    assert_eq!(hours[24].totals.requests, 1);
    assert_eq!(hours.iter().map(|p| p.totals.requests).sum::<i64>(), 1);
    assert_eq!(db.requests(&clipped, &page(10)).unwrap().items[0].id, 3);
    let month = Filter::calendar(ts("2026-09-29T20:00:00Z"), 30, &zone).unwrap();
    assert_eq!(month.from, f.from);
    assert_eq!(db.series(&month, Unit::Day, &zone).unwrap().len(), 30);
    assert!(db.series(&Filter::default(), Unit::Hour, &zone).is_err());
}

#[test]
fn daylight_saving_days_have_23_or_25_distinct_hours() {
    let home = TestSandbox::new();
    let zone = TimeZone::get("America/New_York").unwrap();
    let db = book(
        &home,
        ["2026-11-01T01:15:00-04:00", "2026-11-01T01:15:00-05:00"].map(|time| Record {
            time: time.into(),
            ..call()
        }),
    );
    let spring = Filter::calendar(ts("2026-03-08T12:00:00Z"), 1, &zone).unwrap();
    let fall = Filter::calendar(ts("2026-11-01T12:00:00Z"), 1, &zone).unwrap();
    assert_eq!(db.series(&spring, Unit::Hour, &zone).unwrap().len(), 23);
    let points = db.series(&fall, Unit::Hour, &zone).unwrap();
    assert_eq!(points.len(), 25);
    for hour in [1, 2] {
        assert_eq!(zone.to_datetime(points[hour].start).hour(), 1);
        assert_eq!(points[hour].totals.requests, 1);
    }
    assert_eq!(
        db.series(&fall, Unit::Day, &zone).unwrap()[0]
            .totals
            .requests,
        2
    );
}
