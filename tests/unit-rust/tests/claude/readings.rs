use super::accounts::{get, host, key, put, row, setup};
use moepie_core::{
    accounts::{
        Library,
        claude::{
            Claude, Limit, Location, Purpose, Reading, View,
            usage::{self, UsageError},
        },
    },
    clock::{Clock, TimeZone},
};
use moepie_unit_tests::ManualClock;
use serde_json::json;
use std::{fs, sync::Arc};

#[test]
fn switching_uses_extra_usage_until_reset_while_gateway_keeps_numeric_windows() {
    let clock = ManualClock::at("2026-01-01T12:00:00Z");
    let now = clock.now();
    let at_reset = now + jiff::SignedDuration::from_secs(3600);
    let reading = |text| Reading {
        sampled: now,
        windows: usage::parse(text, now, &TimeZone::UTC).unwrap(),
        partial: false,
        kept: false,
    };
    fn no_cap(_: &str) -> Option<f64> {
        None
    }
    let ordinary = reading(
        "Current session: 10% used\nCurrent week: 40% used\nCurrent week (Sonnet): 100% used",
    );
    assert_eq!(ordinary.switch_room_left(65.0, now, no_cap), 25.0);
    assert!(!ordinary.switch_used_past(65.0, now));
    assert!(ordinary.switch_used_past(40.0, now));
    assert_eq!(
        ordinary.switch_room_left(65.0, now, |name| (name == "7 days").then_some(35.0)),
        -5.0
    );

    let full = reading(
        "Current session: 100% used · resets 1pm (UTC)\nCurrent week: 40% used\nYou are using your overages",
    );
    assert!(full.switch_used_past(100.0, now));
    assert_eq!(full.switch_room_left(65.0, now, no_cap), -35.0);
    assert!(!full.switch_used_past(65.0, at_reset));
    assert_eq!(full.switch_room_left(65.0, at_reset, no_cap), 25.0);
    assert_eq!(full.allowance(now).limits.len(), 2);
    assert_eq!(full.allowance(at_reset).limits.len(), 2);

    let below_quota =
        reading("Current session: 10% used\nCurrent week: 40% used\nYou are using your overages");
    assert_eq!(below_quota.allowance(now).for_model("", now).0, 40.0);
    assert!(below_quota.switch_used_past(100.0, now));
    assert_eq!(below_quota.switch_room_left(65.0, now, no_cap), -35.0);

    let overage = reading("You are using your overages");
    assert!(overage.switch_used_past(100.0, now));
    assert_eq!(overage.switch_room_left(65.0, now, no_cap), -35.0);
    assert!(overage.allowance(now).limits.is_empty());
}

#[tokio::test]
async fn switched_mid_read_drops_other_seats_result_and_keeps_original_time() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let clock = Arc::new(ManualClock::at("2026-01-01T12:00:00Z"));
    let library =
        Arc::new(Library::new(root, clock.clone(), vec![Arc::new(View::default())]).unwrap());
    let h = Claude::new(
        library,
        Location::home(root, Some(&root.join("home")), None).unwrap(),
        clock.clone(),
    )
    .unwrap();
    let select = |id: &str| {
        put(root.join("home/.credentials.json"), &row(id)["auth"]);
        put(
            root.join("home/.claude.json"),
            &json!({"oauthAccount":row(id)["profile"]}),
        );
    };
    select("a");
    let at = clock.now();
    let read = h
        .read_usage(&key("a"), &TimeZone::UTC, |run| async move {
            assert!(run.active());
            (
                run,
                Ok("Current session: 5% used · resets 2pm (UTC)".into()),
            )
        })
        .await
        .unwrap();
    assert_eq!(read.sampled, at);
    clock.advance(jiff::SignedDuration::from_secs(600));
    for _ in 0..2 {
        let kept = h
            .read_usage(&key("a"), &TimeZone::UTC, |run| async move {
                (run, Ok(String::new()))
            })
            .await
            .unwrap();
        assert_eq!(kept.sampled, at);
        assert_eq!(kept.windows[0].used, 5.);
    }
    let late = h
        .read_usage(&key("a"), &TimeZone::UTC, |run| async move {
            select("b");
            (run, Ok("Current session: 100% used".into()))
        })
        .await;
    assert!(late.is_err());
    let kept = h.kept(&key("a")).unwrap();
    assert_eq!(kept.sampled, at);
    assert_eq!(kept.windows[0].used, 5.);
    assert!(h.kept(&key("b")).is_none());
    let missing = h
        .read_usage(&key("b"), &TimeZone::UTC, |run| async move {
            (run, Err(UsageError::Temporary))
        })
        .await;
    assert!(matches!(missing, Err(UsageError::Temporary)));
}

#[tokio::test]
async fn changed_legacy_owner_does_not_replace_saved_credential() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let mut saved = row("a");
    saved["profile"]
        .as_object_mut()
        .unwrap()
        .remove("accountUuid");
    let logins = json!([saved]);
    let library = root.join("logins.json");
    put(&library, &logins);
    let credentials = root.join("home/.credentials.json");
    put(&credentials, &saved["auth"]);
    put(
        root.join("home/.claude.json"),
        &json!({"oauthAccount":saved["profile"]}),
    );
    let h = host(root, None);
    let mut replaced = saved["auth"].clone();
    replaced["claudeAiOauth"]["accessToken"] = "synthetic-other-legacy-owner".into();
    replaced["claudeAiOauth"]["expiresAt"] = 400.into();
    let a = key("a");
    let reading = h
        .read_usage(&a, &TimeZone::UTC, |run| async {
            assert!(run.active());
            put(&credentials, &replaced);
            (run, Ok("Current session: 100% used".into()))
        })
        .await;
    assert!(matches!(reading, Err(UsageError::Invalid)));
    assert_eq!(get(library), logins);
    assert_eq!(get(credentials), replaced);
    assert!(h.kept(&a).is_none());
}

#[tokio::test]
async fn isolated_legacy_reading_is_kept_after_its_verified_refresh() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let path = root.join("logins.json");
    let mut original = row("a");
    original["profile"]
        .as_object_mut()
        .unwrap()
        .remove("accountUuid");
    put(&path, &json!([original, row("b")]));
    let mut refreshed = original["auth"].clone();
    refreshed["claudeAiOauth"]["accessToken"] = "synthetic-legacy-access-rotated".into();
    refreshed["claudeAiOauth"]["expiresAt"] = 500.into();
    let a = key("a");
    let reading = h
        .read_usage(&a, &TimeZone::UTC, |run| async {
            assert!(!run.active());
            assert_eq!(
                get(run.directory().join(".credentials.json")),
                original["auth"]
            );
            put(run.directory().join(".credentials.json"), &refreshed);
            (run, Ok("Current session: 21% used".into()))
        })
        .await
        .unwrap();
    assert_eq!(reading.windows[0].used, 21.0);
    assert_eq!(get(&path)[0]["id"], "a");
    assert_eq!(get(&path)[0]["auth"], refreshed);
    assert_eq!(get(&path)[1], row("b"));
    let kept = h.kept(&a).unwrap();
    assert_eq!(kept.windows, reading.windows);
    assert_eq!(kept.sampled, reading.sampled);
    assert!(h.kept(&key("b")).is_none());
}

fn legacy_row() -> serde_json::Value {
    let mut a = row("a");
    a["profile"].as_object_mut().unwrap().remove("accountUuid");
    a
}

#[tokio::test]
async fn reply_limits_follow_the_verified_isolated_credential_refresh() {
    let (tmp, h) = setup();
    let path = tmp.path().join("logins.json");
    let a = legacy_row();
    put(&path, &json!([a, row("b")]));
    let key = key("a");
    let run = h.prepare_run(&key, Purpose::Reply).await.unwrap();
    assert!(!run.active());
    run.observe_limits(&[Limit {
        kind: "five_hour",
        used: 0.3,
        resets: None,
    }])
    .unwrap();
    let before = h.kept(&key).unwrap();
    let mut refreshed = a["auth"].clone();
    refreshed["claudeAiOauth"]["accessToken"] = "synthetic-reply-refresh".into();
    refreshed["claudeAiOauth"]["expiresAt"] = 400.into();
    put(run.directory().join(".credentials.json"), &refreshed);
    run.finish(false).await.unwrap();
    assert_eq!(get(&path)[0]["auth"], refreshed);
    let after = h.kept(&key).unwrap();
    assert_eq!(after.windows, before.windows);
    assert_eq!(after.sampled, before.sampled);
}

async fn rejects_uuid_upgrade_without_the_saved_plans_org(plan: &str) {
    let (tmp, h) = setup();
    let root = tmp.path();
    let primary = root.join("logins.json");
    let backup = root.join("logins.json.bak");
    let mut a = legacy_row();
    a["plan"] = plan.into();
    a["profile"]
        .as_object_mut()
        .unwrap()
        .remove("organizationUuid");
    a["auth"]["claudeAiOauth"]
        .as_object_mut()
        .unwrap()
        .remove("subscriptionType");
    let rows = json!([a, row("b")]);
    let primary_before = serde_json::to_vec(&rows).unwrap();
    let backup_before = serde_json::to_vec_pretty(&rows).unwrap();
    fs::write(&primary, &primary_before).unwrap();
    fs::write(&backup, &backup_before).unwrap();

    let key = key("a");
    let run = h.prepare_run(&key, Purpose::Reply).await.unwrap();
    assert!(!run.active());
    let profile = run.directory().join(".claude.json");
    let original_profile = get(&profile);
    let mut upgraded = original_profile.clone();
    upgraded["oauthAccount"]["accountUuid"] = row("a")["profile"]["accountUuid"].clone();
    put(&profile, &upgraded);
    assert_eq!(
        run.finish(false).await,
        Err(moepie_core::accounts::Error::InvalidData)
    );
    let unchanged = (
        fs::read(&primary).unwrap() == primary_before,
        fs::read(&backup).unwrap() == backup_before,
    );
    assert_eq!(
        unchanged,
        (true, true),
        "{plan}: primary and backup bytes must both remain unchanged"
    );

    put(&profile, &original_profile);
    h.switch(&key).await.unwrap();
    assert_eq!(get(root.join("home/.credentials.json")), a["auth"]);
    assert_eq!(get(&primary)[0]["profile"], a["profile"]);
    assert_eq!(get(&primary)[0]["plan"], plan);
}

#[tokio::test]
async fn legacy_team_uuid_upgrade_requires_an_organization_before_saving() {
    rejects_uuid_upgrade_without_the_saved_plans_org("team").await;
}

#[tokio::test]
async fn legacy_enterprise_uuid_upgrade_requires_an_organization_before_saving() {
    rejects_uuid_upgrade_without_the_saved_plans_org("enterprise").await;
}

#[tokio::test]
async fn isolated_uuid_upgrade_requires_the_same_credential_and_preserves_readings() {
    for (reply, rotated) in [(true, false), (false, false), (true, true)] {
        let (tmp, h) = setup();
        let path = tmp.path().join("logins.json");
        let mut a = legacy_row();
        if !reply {
            a["auth"]["claudeAiOauth"]
                .as_object_mut()
                .unwrap()
                .remove("subscriptionType");
        }
        put(&path, &json!([a, row("b")]));
        let key = key("a");
        let upgrade = |dir: &std::path::Path| {
            if rotated {
                let mut changed = a["auth"].clone();
                changed["claudeAiOauth"]["accessToken"] = "synthetic-unverified-other".into();
                changed["claudeAiOauth"]["expiresAt"] = 450.into();
                put(dir.join(".credentials.json"), &changed);
            }
            put(
                dir.join(".claude.json"),
                &json!({"oauthAccount":row("a")["profile"]}),
            );
        };
        let reading = if reply {
            let run = h.prepare_run(&key, Purpose::Reply).await.unwrap();
            assert!(!run.active());
            run.observe_limits(&[Limit {
                kind: "five_hour",
                used: 0.3,
                resets: None,
            }])
            .unwrap();
            let reading = h.kept(&key).unwrap();
            upgrade(run.directory());
            let finished = run.finish(false).await;
            if rotated {
                assert!(matches!(
                    finished,
                    Err(moepie_core::accounts::Error::Conflict)
                ));
                assert_eq!(get(&path)[0], a);
                continue;
            }
            finished.unwrap();
            reading
        } else {
            h.read_usage(&key, &TimeZone::UTC, |run| async {
                assert!(!run.active());
                upgrade(run.directory());
                (run, Ok("Current session: 30% used".into()))
            })
            .await
            .unwrap()
        };
        assert_eq!(get(&path)[0]["profile"], row("a")["profile"]);
        assert_eq!(get(&path)[0]["auth"], a["auth"]);
        assert_eq!(get(&path)[0]["plan"], a["plan"]);
        assert_eq!(get(&path)[1], row("b"));
        let kept = h.kept(&key).unwrap();
        assert_eq!(kept.windows, reading.windows);
        assert_eq!(kept.sampled, reading.sampled);
    }
}

fn refreshed_subscription(
    auth: &serde_json::Value,
    plan: &str,
    rotated: bool,
) -> serde_json::Value {
    let mut refreshed = auth.clone();
    refreshed["claudeAiOauth"]["subscriptionType"] = plan.into();
    if rotated {
        refreshed["claudeAiOauth"]["accessToken"] = "synthetic-plan-refresh".into();
        refreshed["claudeAiOauth"]["expiresAt"] = 500.into();
    }
    refreshed
}

#[tokio::test]
async fn subscription_refresh_without_an_organization_keeps_primary_and_backup() {
    use moepie_core::accounts::Error;
    let cases = [
        ("team", false),
        ("team", true),
        ("enterprise", false),
        ("enterprise", true),
    ];
    let mut actual = Vec::new();
    for (plan, rotated) in cases {
        let (tmp, h) = setup();
        let primary = tmp.path().join("logins.json");
        let backup = tmp.path().join("logins.json.bak");
        let mut a = row("a");
        a["profile"]
            .as_object_mut()
            .unwrap()
            .remove("organizationUuid");
        let rows = json!([a, row("b")]);
        let primary_before = serde_json::to_vec(&rows).unwrap();
        let backup_before = serde_json::to_vec_pretty(&rows).unwrap();
        fs::write(&primary, &primary_before).unwrap();
        fs::write(&backup, &backup_before).unwrap();

        let run = h.prepare_run(&key("a"), Purpose::Reply).await.unwrap();
        assert!(!run.active());
        assert_eq!(
            get(run.directory().join(".claude.json"))["oauthAccount"],
            a["profile"]
        );
        let refreshed = refreshed_subscription(&a["auth"], plan, rotated);
        put(run.directory().join(".credentials.json"), &refreshed);
        actual.push((
            plan,
            rotated,
            run.finish(false).await,
            fs::read(primary).unwrap() == primary_before,
            fs::read(backup).unwrap() == backup_before,
        ));
    }
    let expected =
        cases.map(|(plan, rotated)| (plan, rotated, Err(Error::InvalidData), true, true));
    assert_eq!(
        actual, expected,
        "plan, rotated, finish result, primary unchanged, backup unchanged"
    );
}

#[tokio::test]
async fn subscription_refresh_saves_valid_plan_changes() {
    for (plan, has_org, rotated) in [
        ("max", false, false),
        ("team", true, false),
        ("enterprise", true, true),
    ] {
        let (tmp, h) = setup();
        let path = tmp.path().join("logins.json");
        let mut a = row("a");
        if !has_org {
            a["profile"]
                .as_object_mut()
                .unwrap()
                .remove("organizationUuid");
        }
        put(&path, &json!([a, row("b")]));
        let run = h.prepare_run(&key("a"), Purpose::Reply).await.unwrap();
        assert!(!run.active());
        let refreshed = refreshed_subscription(&a["auth"], plan, rotated);
        put(run.directory().join(".credentials.json"), &refreshed);
        run.finish(false).await.unwrap();
        let saved = get(&path);
        assert_eq!(saved[0]["profile"], a["profile"]);
        assert_eq!(saved[0]["plan"], plan);
        assert_eq!(saved[0]["auth"], refreshed);
        assert_eq!(saved[1], row("b"));
    }
}

#[tokio::test]
async fn cleared_credential_preserves_denial_and_expires_its_cached_reading() {
    for active in [true, false] {
        let (tmp, h) = setup();
        let root = tmp.path();
        let a = key("a");
        if active {
            h.switch(&a).await.unwrap();
        }
        let reading = h
            .read_usage(&a, &TimeZone::UTC, |run| async move {
                assert_eq!(run.active(), active);
                (run, Ok("Current session: 5% used".into()))
            })
            .await
            .unwrap();
        assert_eq!(reading.windows[0].used, 5.);
        let denied = h
            .read_usage(&a, &TimeZone::UTC, |run| async move {
                put(
                    run.directory().join(".credentials.json"),
                    &json!({"claudeAiOauth":{"accessToken":"","refreshToken":""}}),
                );
                (run, Ok("Not logged in · Please run /login".into()))
            })
            .await;
        assert!(matches!(denied, Err(UsageError::Denied)), "active={active}");
        assert!(h.kept(&a).is_none());
        let saved = get(root.join("logins.json"));
        assert!(!saved[0]["lapsed"].as_str().unwrap().is_empty());
        assert_eq!(saved[0]["auth"], row("a")["auth"]);
        assert_eq!(saved[1], row("b"));
    }
}

#[tokio::test]
async fn newer_limits_win_and_denial_does_not_serve_a_cached_value() {
    let (_tmp, h) = setup();
    let a = key("a");
    let reply = h.prepare_run(&a, Purpose::Reply).await.unwrap();
    let late = h
        .read_usage(&a, &TimeZone::UTC, |run| async move {
            reply
                .observe_limits(&[
                    Limit {
                        kind: "five_hour",
                        used: 0.42,
                        resets: None,
                    },
                    Limit {
                        kind: "seven_day_opus",
                        used: 0.61,
                        resets: None,
                    },
                ])
                .unwrap();
            reply.finish(false).await.unwrap();
            (run, Ok("Current session: 100% used".into()))
        })
        .await;
    assert!(late.is_err());
    let kept = h.kept(&a).unwrap();
    assert!(kept.partial);
    assert_eq!(kept.windows[0].used, 42.);
    assert_eq!(kept.windows[1].model, "opus");
    assert_eq!(kept.allowance(kept.sampled).limits.len(), 2);
    let denied = h
        .read_usage(&a, &TimeZone::UTC, |run| async move {
            (run, Ok("401 not signed in".into()))
        })
        .await;
    assert!(matches!(denied, Err(UsageError::Denied)));
    assert!(h.kept(&a).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn isolated_usage_reads_through_the_accounts_proxy_and_cleans_up() {
    use super::{accounts::executable, proxy_probe};
    use moepie_core::{
        accounts::claude::{self, Cli},
        gateway_settings::{GatewaySettings, Inputs},
        providers::{ProviderFile, ProviderStore},
    };
    use moepie_server::{live::Runtime, signin::claude::read_usage};
    use serde_json::value::to_raw_value;
    use tokio::net::TcpListener;
    let (tmp, _) = setup();
    let root = tmp.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    let selected = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = selected.local_addr().unwrap();
    let other_proxy = format!("http://{}", other.local_addr().unwrap());
    let mut provider = claude::provider();
    provider.proxy = Some(other_proxy.clone());
    provider.accounts.insert(
        "accountProxies".into(),
        to_raw_value(&json!({
            "me@example.invalid": format!("http://{addr}"),
            "me@example.invalid · b": other_proxy,
        }))
        .unwrap(),
    );
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    let script = r#"
[ "$1" = -p ] && [ "$2" = /usage ] && [ "$3" = --output-format ] && [ "$4" = json ] || exit 2
[ ! . -ef "$CLAUDE_CONFIG_DIR" ] && [ -f "$CLAUDE_CONFIG_DIR/.credentials.json" ] || exit 3
[ -z "${ANTHROPIC_API_KEY:-}${CLAUDE_CODE_OAUTH_TOKEN:-}${BROWSER:-}${ALL_PROXY:-}" ] || exit 4
[ "$HTTPS_PROXY" = http://PROXY_ADDR/ ] && [ "$HTTP_PROXY" = "$HTTPS_PROXY" ] || exit 5
[ "$DISABLE_TELEMETRY" = 1 ] && [ "$ENABLE_CLAUDEAI_MCP_SERVERS" = 0 ] || exit 6
PROBE_COMMAND || exit 7
printf '%s\n' '{"type":"result","result":"Current week (all models): 24% used · resets Jan 3 at 8pm (UTC)"}'
"#
    .replace("PROXY_ADDR", &addr.to_string())
    .replace("PROBE_COMMAND", &proxy_probe::command());
    let exe = executable(root, "fake-usage", &script);
    let cli = Cli {
        root: root.into(),
        executable: exe,
        opener: root.join("absent"),
        security: None,
        loopback: true,
    };
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    let clock = Arc::new(ManualClock::at("2026-01-01T12:00:00Z"));
    let runtime = Runtime::with_local_accounts(root, clock.clone(), None, home, cli).unwrap();
    let before = std::fs::read(root.join("v2/providers.json")).unwrap();
    let selected_key = key("a");
    let zone = TimeZone::UTC;
    let (reading, ()) = tokio::join!(
        read_usage(&runtime, &selected_key, &zone),
        proxy_probe::respond(&selected),
    );
    let reading = reading.unwrap();
    assert_eq!(reading.sampled, clock.now());
    assert_eq!(reading.windows[0].used, 24.);
    assert_eq!(reading.windows[0].name, "7 days");
    assert_eq!(
        std::fs::read(root.join("v2/providers.json")).unwrap(),
        before
    );
    assert!(
        std::fs::read_dir(root.join("claude-accounts"))
            .unwrap()
            .all(|f| !f
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("usage-"))
    );
    let accounts = runtime.claude_accounts().unwrap();
    assert_eq!(accounts.kept(&selected_key).unwrap().windows[0].used, 24.);
    assert!(accounts.kept(&key("b")).is_none());
    for listener in [&selected, &other] {
        assert!(futures_util::poll!(Box::pin(listener.accept())).is_pending());
    }
}
