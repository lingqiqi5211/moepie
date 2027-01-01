use super::*;
use moepie_core::{
    clock::TimeZone,
    gateway_settings::{GatewayFile, GatewaySettings},
    usage::{CSV_HEADER, Record},
};
use std::time::Duration;

fn sample(age: u64, account: &str) -> Record {
    Record {
        provider: "relay".into(),
        model: "alpha".into(),
        agent: "local".into(),
        provider_key_id: "k-test".into(),
        provider_key_name: "work".into(),
        caller_key_id: "c-test".into(),
        caller_key_name: "lab".into(),
        provider_account: account.into(),
        input: 90,
        output: 10,
        cost: Some(2.),
        cache_read: 9,
        cache_write: 2,
        reasoning: 3,
        status: 200,
        ms: 1100,
        ttft_ms: 100,
        ..Record::start(
            now().checked_sub(Duration::from_secs(age)).unwrap(),
            &TimeZone::UTC,
        )
    }
}
fn record(s: &TestSandbox, rows: impl IntoIterator<Item = Record>) {
    let ledger = SqliteLedger::open(&s.path("v2")).unwrap();
    for row in rows {
        ledger.try_append(row.recorded().unwrap()).unwrap();
    }
    ledger.flush().unwrap();
    ledger.close().unwrap();
}

#[test]
fn text_labels_use_one_line_while_csv_only_protects_formula_cells() {
    let s = fixture();
    let name = "Blue\x1b\u{9b}\x7fDesk\n\t  2";
    let mut r = sample(0, name);
    r.requested = "=1".into();
    r.served = "＋SUM(1)".into();
    r.error = "first;=2\r\n\t=3".into();
    record(&s, [r]);
    let report = invoke(&s, "usage all");
    let sheet = invoke(&s, "usage --csv all");
    assert!(report.contains("relay / BlueDesk 2\t"));
    assert!(sheet.contains(",'=1,relay,") && sheet.contains(",'＋SUM(1),"));
    assert!(sheet.contains(&format!(",\"{name}\",")));
    assert!(sheet.contains(",\"first;'=2\n\t'=3\","));
    assert_eq!(invoke(&s, "usage all"), report);
}

#[test]
fn alias_chains_resolve_once_and_cycles_leave_the_original_spelling() {
    use moepie_core::{
        catalog::Preferences,
        usage::{Aliases, UsageNames},
    };
    let mut prefs: Preferences = serde_json::from_str(r#"{"usageAliases":null}"#).unwrap();
    assert_eq!(
        serde_json::to_value(&prefs).unwrap()["usageAliases"],
        serde_json::json!({})
    );
    for name in ["", "-option", "...", &"x".repeat(81)] {
        assert!(prefs.set_usage_alias(name, Some("x")).is_err());
        assert!(prefs.set_usage_alias("x", Some(name)).is_err());
    }
    prefs.set_usage_alias("vendor/X-1.2", Some("old")).unwrap();
    prefs.set_usage_alias("x_1p2", Some("next")).unwrap();
    assert_eq!(prefs.usage_aliases.len(), 1);
    prefs.set_usage_alias("next", Some("last")).unwrap();
    assert!(prefs.set_usage_alias("last", Some("LAST")).is_err());
    assert!(prefs.set_usage_alias("last", Some("x-1.2")).is_err());
    let a = Aliases::new(&prefs.usage_aliases);
    assert_eq!(a.checked_mapping("X 1.2").unwrap(), Some(("x_1p2", "next")));
    assert_eq!(a.alias("X 1.2"), "last");
    prefs.usage_aliases.insert("last".into(), "next".into());
    let a = Aliases::new(&prefs.usage_aliases);
    assert_eq!(a.alias("X 1.2"), "X 1.2");
    assert_eq!(a.alias("Next"), "Next");
    prefs.set_usage_alias("x-1.2", None).unwrap();
    assert!(!prefs.usage_aliases.contains_key("x_1p2"));
}

#[test]
fn swapped_compares_the_actual_wire_and_original_listed_names() {
    let s = fixture();
    let gateway = GatewayFile::open(s.home()).unwrap();
    let doc = gateway.snapshot();
    let mut settings = doc.settings.clone();
    let prefs = &mut settings.preferences;
    prefs
        .model_ids
        .insert("relay/local".into(), "original".into());
    prefs.model_wires.insert("relay/*".into(), "wire-*".into());
    prefs
        .model_wires
        .insert("relay/alpha".into(), "deployment".into());
    prefs
        .set_usage_alias("local", Some("summary-only"))
        .unwrap();
    gateway.replace(&doc.revision(), settings).unwrap();
    let pairs = [
        ("local", "original"),
        ("local", "wire-original"),
        ("alpha", "deployment"),
        ("alpha", "different"),
    ];
    record(
        &s,
        pairs.iter().enumerate().map(|(i, (model, served))| Record {
            model: model.to_string(),
            served: served.to_string(),
            ..sample(i as u64, "blue")
        }),
    );
    let csv = invoke(&s, "usage --csv all");
    let col = CSV_HEADER.iter().position(|&v| v == "swapped").unwrap();
    let mut flags = csv
        .lines()
        .skip(1)
        .map(|l| l.split(',').nth(col).unwrap())
        .collect::<Vec<_>>();
    flags.sort();
    assert_eq!(flags, ["false", "false", "false", "true"]);
    assert!(!csv.contains("summary-only"));
}
#[test]
fn usage_names_follow_renames_for_both_provider_ids_and_old_fingerprints() {
    use moepie_core::access::Edit;
    let s = fixture();
    let id = seed(&s);
    invoke(&s, "gateway-key add lab");
    let store = keys(&s);
    let listing = store.list().unwrap();
    let caller = &listing.keys[0].id;
    // The second row uses the 0.1.x fingerprint of the fixture credential.
    record(
        &s,
        [id.as_str(), "f554c0039f"].map(|key| Record {
            provider_key_id: key.into(),
            caller_key_id: caller.clone(),
            ..sample(0, "blue")
        }),
    );
    let csv = invoke(&s, "usage --csv all");
    let file = providers(&s);
    let revision = || file.snapshot().get("relay").unwrap().revision();
    file.update("relay", &revision(), |p| {
        p.key_mut(&id)?.label = Some("renamed-provider".into());
        Ok(())
    })
    .unwrap();
    store
        .edit(
            caller,
            &listing.revision,
            Edit::Rename("renamed-gateway".into()),
            now(),
        )
        .unwrap();
    let text = invoke(&s, "usage all");
    assert_eq!(
        text.matches("relay / renamed-provider\t").count(),
        2,
        "{text}"
    );
    assert!(text.contains("gateway keys\n  renamed-gateway\t"), "{text}");
    assert!(!text.contains("synthetic-provider"));
    assert_eq!(invoke(&s, "usage --csv all"), csv);
    file.delete("relay", &revision()).unwrap();
    store
        .edit(caller, &store.list().unwrap().revision, Edit::Remove, now())
        .unwrap();
    let text = invoke(&s, "usage all");
    assert_eq!(text.matches("relay / work\t").count(), 2, "{text}");
    assert!(text.contains("gateway keys\n  lab\t"));
    assert_eq!(invoke(&s, "usage --csv all"), csv);
}

#[test]
fn fingerprint_labels_are_scoped_to_the_provider_and_skip_blank_names() {
    let s = fixture();
    for (provider, label) in [("relay", Some("first")), ("other", None)] {
        let mut p = ProviderSettings::new(provider);
        p.endpoints.chat = Some("https://relay.example/v1".into());
        p.add_key("synthetic-provider", label.map(str::to_owned))
            .unwrap();
        providers(&s).insert(p).unwrap();
    }
    record(
        &s,
        ["relay", "other"].map(|provider| Record {
            provider: provider.into(),
            provider_key_id: "f554c0039f".into(),
            ..sample(0, "blue")
        }),
    );
    let text = invoke(&s, "usage all");
    assert!(
        text.contains("relay / first\t") && text.contains("other / work\t"),
        "{text}"
    );
}

#[test]
fn unavailable_settings_do_not_hide_the_other_key_names_or_the_ledger() {
    let s = fixture();
    let id = seed(&s);
    invoke(&s, "gateway-key add current");
    let caller = keys(&s).list().unwrap().keys[0].id.clone();
    record(
        &s,
        [Record {
            provider_key_id: id,
            caller_key_id: caller,
            ..sample(0, "blue")
        }],
    );
    for (path, upstream, gateway) in [
        ("gateway.json", "blue", "current"),
        (FILE_NAME, "blue", "lab"),
        ("providers.json", "work", "current"),
    ] {
        let path = s.path("v2").join(path);
        let original = fs::read(&path).unwrap();
        fs::write(&path, "broken").unwrap();
        let text = invoke(&s, "usage all");
        assert!(text.contains(&format!("relay / {upstream}\t")), "{text}");
        assert!(
            text.contains(&format!("gateway keys\n  {gateway}\t")),
            "{text}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");
        fs::write(path, original).unwrap();
    }
}

#[test]
fn usage_falls_back_independently_to_recent_nonempty_names_then_ids() {
    let s = fixture();
    let mut newer = sample(0, "blue");
    newer.provider_key_name.clear();
    newer.caller_key_name.clear();
    let mut middle = sample(1, "blue");
    middle.provider_key_name = "recent".into();
    middle.caller_key_name.clear();
    record(&s, [sample(2, "blue"), middle, newer]);
    let text = invoke(&s, "usage all");
    assert!(
        text.contains("relay / recent\t") && text.contains("gateway keys\n  lab\t"),
        "{text}"
    );
    let text = invoke(&s, "usage --last 500ms");
    assert!(text.contains("k-test") && text.contains("c-test"), "{text}");
}
#[test]
fn usage_aliases_leave_routes_prices_exports_and_persisted_ids_intact() {
    let s = fixture();
    seed(&s);
    let mut row = sample(0, "blue");
    row.cost = None;
    row.model = "a".into();
    row.session = "example".into();
    record(&s, [row]);
    let original = invoke(&s, "usage --csv all");
    let gateway = GatewayFile::open(s.home()).unwrap();
    let doc = gateway.snapshot();
    let mut settings = doc.settings.clone();
    let prefs = &mut settings.preferences;
    prefs.set_usage_alias("a", Some("priced-label")).unwrap();
    prefs.model_prices.insert(
        "relay/priced-label".into(),
        serde_json::value::to_raw_value(
            &serde_json::json!({"input":15,"output":45,"cache_read":1,"cache_write":2}),
        )
        .unwrap(),
    );
    assert_eq!(prefs.upstream("relay", "a"), "a");
    gateway.replace(&doc.revision(), settings).unwrap();
    let report = invoke(&s, "usage all");
    assert!(report.contains("relay/priced-label"), "{report}");
    assert!(report.contains("no price (1 call unpriced)"), "{report}");
    assert_eq!(invoke(&s, "usage --csv all"), original);
    let raw = SqliteLedger::reporting(&s.path("v2"), Default::default())
        .summary(&Default::default())
        .unwrap();
    assert_eq!(raw.models[0].value.as_deref(), Some("a"));
}

#[test]
fn alias_clear_hides_the_summary_but_keeps_provider_and_key_spend() {
    let s = fixture();
    seed(&s);
    invoke(&s, "model alias alpha merged");
    invoke(&s, "gateway-key add lab");
    let id = keys(&s).list().unwrap().keys[0].id.clone();
    let mut call = sample(0, "blue");
    call.caller_key_id = id.clone();
    call.cache_write = 0;
    record(&s, [call]);
    assert!(invoke(&s, "usage all").contains("relay/merged"));
    let db = SqliteLedger::open(&s.path("v2")).unwrap();
    db.clear_usage("relay", "merged", now()).unwrap();
    db.close().unwrap();
    assert!(invoke(&s, "usage all").starts_with("no calls all time"));
    let budget = invoke(&s, "provider budget relay day 10");
    assert!(
        budget.contains("$2.00 of $10.00 today · $8.00 left"),
        "{budget}"
    );
    let limit = invoke(&s, &format!("gateway-key limit {id} day --tokens 150"));
    assert!(limit.contains("100 used of 150, 50 left"), "{limit}");
}

#[test]
fn usage_aliases_merge_router_picks_after_detecting_the_original_router() {
    let s = fixture();
    record(
        &s,
        ["alpha", "beta"].map(|served| Record {
            model: "auto".into(),
            served: served.into(),
            ..sample(0, "blue")
        }),
    );
    let csv = invoke(&s, "usage --csv all");
    invoke(&s, "model alias auto route");
    invoke(&s, "model alias alpha beta");
    invoke(&s, "model alias beta merged");
    let report = invoke(&s, "usage all");
    let row = report
        .lines()
        .find(|line| line.contains("relay/route → merged"))
        .unwrap_or_else(|| panic!("{report}"));
    assert!(row.contains("2 calls"), "{report}");
    assert_eq!(invoke(&s, "usage --csv all"), csv);
}

#[test]
fn currency_process() {
    let Some(role) = moepie_unit_tests::role() else {
        return;
    };
    let args: &[&str] = match role.as_str() {
        "usage-human" => &["usage", "all"],
        "usage-export" => &["usage", "--csv", "all"],
        _ => return,
    };
    let root = std::env::current_dir().unwrap();
    assert!(root.join("v2").is_dir());
    let report = run(&root, args).unwrap();
    assert!(!report.contains("7.2"));
    if role == "usage-human" {
        assert!(report.contains("≈¥14.40"));
    } else {
        assert!(report.contains(",2.000000,"));
    }
}

#[tokio::test]
async fn only_cny_text_reports_warn_about_the_fixed_rate_on_stderr() {
    let s = fixture();
    record(&s, [sample(0, "blue")]);
    fs::write(s.path("settings.json"), r#"{"currency":"cny"}"#).unwrap();
    for (role, count) in [("usage-human", 1), ("usage-export", 0)] {
        let output = s
            .command(std::env::current_exe().unwrap())
            .args(["usage_commands::currency_process", "--exact"])
            .env("MOEPIE_TEST_ROLE", role)
            .output(Duration::from_secs(20))
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr)
                .matches("fixed rate of 7.2")
                .count(),
            count
        );
    }
}

#[test]
fn currency_is_read_only_and_survives_port_publication() {
    let s = fixture();
    record(&s, [sample(0, "blue")]);
    let path = s.path("settings.json");
    let report = || invoke(&s, "usage all");
    assert!(!path.exists());
    assert!(report().contains("≈$2.00"));
    assert!(!path.exists());
    for raw in [
        "broken",
        "{}",
        r#"{"currency":"usd"}"#,
        r#"{"currency":"provider"}"#,
        r#"{"Currency":"cny","currency":"cny"}"#,
        r#"{"currency":"usd","currency":"cny"}"#,
        r#"{"currency":"cny"} extra"#,
        r#"{"currency":3}"#,
        r#"{"currency":"CNY"}"#,
    ] {
        fs::write(&path, raw).unwrap();
        assert!(report().contains("≈$2.00"), "{raw}");
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
    fs::write(&path, "\u{feff}{\"CuRrEnCy\":\"cny\",\"untouched\":[123]}").unwrap();
    assert!(report().contains("≈¥14.40"));
    let gateway = GatewayFile::open(s.home()).unwrap();
    let before = gateway.snapshot();
    let mut settings = before.settings.clone();
    settings.port = 45678;
    gateway.replace(&before.revision(), settings).unwrap();
    assert_eq!(GatewaySettings::discovery(s.home()).unwrap().port, 45678);
    assert!(report().contains("≈¥14.40"));
    let csv = invoke(&s, "usage --csv all");
    assert!(csv.starts_with(&CSV_HEADER.join(",")));
    assert!(csv.contains(",2.000000,"));
    assert!(!csv.contains("7.2") && !csv.contains('¥'));
}

#[test]
fn usage_period_aliases_rolling_windows_and_account_export() {
    let s = fixture();
    for (arg, title) in [
        ("today", "today"),
        ("DAY", "today"),
        ("week", "last 7 days"),
        ("7d", "last 7 days"),
        ("month", "last 30 days"),
        ("30d", "last 30 days"),
        ("", "last 30 days"),
        ("all", "all time"),
        ("--last 1s", "last 1 minute"),
        ("--last 90m1s", "last 91 minutes"),
        ("--last=24h", "last 1 day"),
        ("--days=1.5", "last 36 hours"),
        ("--days 1 --days 2", "last 2 days"),
    ] {
        let out = invoke(&s, &format!("usage {arg}"));
        assert!(out.starts_with(&format!("no calls {title} ·")), "{out}");
    }
    for args in ["--last=", "--days=", "--days 2 --days=", "--days= --last="] {
        assert!(invoke(&s, &format!("usage {args}")).starts_with("no calls last 30 days"));
    }
    assert!(invoke(&s, "usage --last= week").starts_with("no calls last 7 days"));
    assert!(invoke(&s, "usage --days= --last 1h").starts_with("no calls last 1 hour"));
    record(
        &s,
        [
            sample(3600, "blue"),
            sample(3601, "red"),
            sample(36 * 3600, "blue"),
            sample(36 * 3600 + 1, "red"),
        ],
    );
    let out = invoke(&s, "usage --last 1h");
    for fragment in [
        "100 tokens last 1 hour · 1 call · ≈$2.00",
        "in 90  out 10  cache read 9  cache write 2  reasoning 3",
        "relay/alpha",
        "relay / work",
        "relay / blue",
        "gateway keys\n  lab",
        "100%",
        "ttft 100 ms",
    ] {
        assert!(out.contains(fragment), "{fragment} missing in {out}");
    }
    assert!(!out.contains("red"));
    assert!(invoke(&s, "usage --days=1.5").contains("300 tokens last 36 hours · 3 calls"));
    assert!(invoke(&s, "usage all").contains("400 tokens all time · 4 calls"));
    let csv = invoke(&s, "usage --account red --csv --last 2h");
    assert_eq!(csv.lines().count(), 2);
    assert!(csv.contains(",red,") && !csv.contains(",blue,"));
}

#[test]
fn mixed_pricing_retries_and_throughput_are_visible_in_the_summary() {
    let s = fixture();
    record(
        &s,
        [
            Record {
                cost: Some(120.),
                tries: 2,
                reasoning: 0,
                ttft_ms: 1500,
                ms: 2500,
                ..sample(0, "fast")
            },
            Record {
                cost: None,
                status: 503,
                model: "unpriced".into(),
                ..sample(1, "failed")
            },
            Record {
                cost: Some(0.123),
                credits: Some(1.25),
                ttft_ms: 0,
                ..sample(2, "small")
            },
        ],
    );
    let text = invoke(&s, "usage all");
    for expected in [
        "≈$120+ (1 call unpriced)",
        "1 error · 1 answered on a retry",
        "≈$0.123",
        "1.25 credits",
        "ttft 1.5 s · 10 tok/s",
        " 33%",
    ] {
        assert!(text.contains(expected), "{expected} absent in {text}");
    }
    let failed = text
        .lines()
        .find(|line| line.contains("relay / failed"))
        .unwrap();
    assert!(!failed.contains("ttft") && !failed.contains("tok/s"));
}

#[test]
fn usage_ranks_sessions_and_excludes_rejected_calls() {
    let s = fixture();
    record(
        &s,
        (1..=13).map(|i| Record {
            input: 100 * i,
            output: 0,
            session: format!("session-{i:02}"),
            rejected: i == 13,
            provider_key_name: format!("label-{i}"),
            credits: Some(0.0001),
            ..sample((13 - i) as u64, "blue")
        }),
    );
    let report = invoke(&s, "usage all");
    assert!(
        report.contains("7.8K tokens all time · 12 calls · ≈$24.00 · <0.01 credits"),
        "{report}"
    );
    assert!(report.contains("relay / label-12"));
    let (_, sessions) = report.split_once("sessions · top 10 of 12\n").unwrap();
    assert_eq!(sessions.lines().count(), 10);
    for (line, i) in sessions.lines().zip((3..=12).rev()) {
        assert!(line.contains(&format!("session-{i:02}")), "{line}");
    }
}

#[test]
fn invalid_usage_does_not_open_a_store() {
    let s = TestSandbox::new();
    fs::create_dir(s.path("v2")).unwrap();
    for bad in [
        "usage --days 0",
        "usage --last=0s",
        "usage --days 36501",
        "usage --days NaN",
        "usage --days -2",
        "usage --last 10d",
        "usage --last 1h today",
        "usage --days 1 --last 1h",
        "usage --account blue",
        "usage --csv --account",
        "usage --csv --account=blue",
        "usage month today",
        "usage yesterday",
    ] {
        let err = run(s.home(), &bad.split_whitespace().collect::<Vec<_>>()).unwrap_err();
        assert!(err.to_string().contains("Invalid"), "{bad}: {err}");
    }
    for name in ["sessions", "quota", "quotas", "account", "accounts"] {
        assert!(
            run(s.home(), &[name, "--all"])
                .unwrap_err()
                .to_string()
                .contains("not available in this release")
        );
    }
    assert_eq!(fs::read_dir(s.path("v2")).unwrap().count(), 0);
}
