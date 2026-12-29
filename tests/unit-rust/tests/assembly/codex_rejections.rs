use super::*;

#[tokio::test]
async fn explicit_expiry_lapses_only_the_access_token_without_oauth() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    *vendor.calls.reject_second.lock().unwrap() = Some("token_expired");
    let rig = Rig::start(&vendor, false).await;
    let path = rig.home.path("logins.json");
    let mut records: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    records[1]["accessOnly"] = true.into();
    records[1]["auth"]["tokens"]
        .as_object_mut()
        .unwrap()
        .remove("refresh_token");
    fs::write(&path, records.to_string()).unwrap();
    rig.runtime.reload().unwrap();
    let key = rig.key(Some("two"));
    assert_eq!(rig.turn(&key, Some("two"), false).await.status(), 401);
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(saved[0]["lapsed"].is_null());
    assert!(
        saved[1]["lapsed"]
            .as_str()
            .is_some_and(|note| !note.is_empty())
    );
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].status, rows[0].tries), (401, 1));
    assert_eq!(rows[0].provider_account, "a@example.invalid · ws-two");
}

#[tokio::test]
async fn unrelated_unauthorized_does_not_renew_or_mark_sign_in_rejected() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    *vendor.calls.reject_second.lock().unwrap() = Some("request_denied");
    let rig = Rig::start(&vendor, false).await;
    let path = rig.home.path("logins.json");
    let before = fs::read(&path).unwrap();
    let key = rig.key(Some("two"));
    assert_eq!(rig.turn(&key, Some("two"), false).await.status(), 401);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].status, rows[0].tries), (401, 1));
}

#[tokio::test]
async fn revoked_turn_with_refused_oauth_lapses_the_saved_seat() {
    let vendor = Vendor::start(Expiry::TurnRevoked, 76).await;
    *vendor.calls.oauth_error.lock().unwrap() =
        Some((StatusCode::UNAUTHORIZED, "refresh_token_revoked"));
    let rig = Rig::start(&vendor, false).await;
    fs::remove_file(rig.home.path(".codex/auth.json")).unwrap();
    rig.runtime.reload().unwrap();
    let key = rig.key(None);
    for _ in 0..2 {
        let response = rig.turn(&key, None, false).await;
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
            "ok"
        );
    }
    {
        let posts = vendor.calls.posts.lock().unwrap();
        let seats: Vec<_> = posts
            .iter()
            .map(|(h, _)| h["chatgpt-account-id"].to_str().unwrap())
            .collect();
        assert_eq!(seats, ["ws-one", "ws-two", "ws-two"]);
    }
    {
        let oauth = vendor.calls.oauth.lock().unwrap();
        assert_eq!(oauth.len(), 1);
        assert_eq!(oauth[0]["refresh_token"], "rotate-stale-one");
        assert_eq!(oauth[0]["refresh_reason"], "unauthorized_recovery");
    }
    let saved: Value =
        serde_json::from_slice(&fs::read(rig.home.path("logins.json")).unwrap()).unwrap();
    assert_eq!(saved[0]["lapsed"], "Sign in again");
    assert!(saved[1]["lapsed"].is_null());
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.status == 200 && row.provider_account == SECOND_USER)
    );
    assert_eq!((rows[0].tries, rows[1].tries), (1, 2));
}

#[tokio::test]
async fn revoked_turn_with_temporary_oauth_failure_recovers_on_the_next_refresh() {
    let vendor = Vendor::start(Expiry::TurnRevoked, 76).await;
    *vendor.calls.oauth_error.lock().unwrap() =
        Some((StatusCode::BAD_GATEWAY, "temporarily_unavailable"));
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    let logins = rig.home.path("logins.json");
    let before = fs::read(&logins).unwrap();
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 401);
    let _ = response.bytes().await.unwrap();
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_eq!(fs::read(&logins).unwrap(), before);
    assert!(!rig.home.path("codex-signin-gone.json").exists());

    *vendor.calls.oauth_error.lock().unwrap() = None;
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 401);
    let _ = response.bytes().await.unwrap();
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 2);
    {
        let posts = vendor.calls.posts.lock().unwrap();
        let tokens: Vec<_> = posts
            .iter()
            .map(|(h, _)| h["authorization"].to_str().unwrap())
            .collect();
        assert_eq!(
            tokens,
            ["Bearer stale-one", "Bearer stale-one", "Bearer fresh-one"]
        );
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|row| row.tries == 1 && row.provider_account == MAIL)
    );
}

fn home_seat_enabled(runtime: &Runtime) -> bool {
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    let rows = &snapshot.accounts["codex"];
    assert!(
        rows.iter()
            .any(|row| row.login.key.id == "two" && row.login.enabled())
    );
    rows.iter()
        .any(|row| row.login.key.id == "one" && row.login.enabled())
}

fn assert_home_rejection_is_published(rig: &Rig) {
    assert!(rig.home.path("codex-signin-gone.json").is_file());
    assert!(!home_seat_enabled(&rig.runtime));
}

#[tokio::test]
async fn refused_oauth_is_published_for_the_home_seat_before_the_next_turn() {
    let vendor = Vendor::start(Expiry::Turn, 76).await;
    *vendor.calls.oauth_error.lock().unwrap() =
        Some((StatusCode::UNAUTHORIZED, "refresh_token_revoked"));
    let rig = Rig::start(&vendor, false).await;
    let response = rig.turn(&rig.key(Some("one")), Some("one"), false).await;
    assert_eq!(response.status(), 401);
    let _ = response.bytes().await.unwrap();
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_home_rejection_is_published(&rig);

    let response = rig.turn(&rig.key(None), None, false).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
        assert_eq!(posts[1].0["chatgpt-account-id"], "ws-two");
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].provider_account.as_str(), rows[0].tries),
        (SECOND_USER, 1)
    );
}

#[tokio::test]
async fn oauth_server_error_does_not_lapse_the_home_credential() {
    let vendor = Vendor::start(Expiry::Turn, 76).await;
    *vendor.calls.oauth_error.lock().unwrap() =
        Some((StatusCode::BAD_GATEWAY, "refresh_token_expired"));
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    let path = rig.home.path(".codex/auth.json");
    let old = fs::read(&path).unwrap();
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 401);
    let _ = response.bytes().await.unwrap();
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_eq!(fs::read(&path).unwrap(), old);
    assert!(!rig.home.path("codex-signin-gone.json").exists());
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].status, rows[0].tries), (401, 1));
}

#[tokio::test]
async fn delayed_oauth_refusal_does_not_lapse_a_replacement_home_credential() {
    let vendor = Vendor::start(Expiry::Turn, 76).await;
    *vendor.calls.oauth_error.lock().unwrap() =
        Some((StatusCode::UNAUTHORIZED, "refresh_token_revoked"));
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    let (entered, resume) = vendor.pause_oauth();
    let (response, ()) = tokio::join!(rig.turn(&key, Some("one"), false), async {
        timeout(Duration::from_secs(3), entered)
            .await
            .unwrap()
            .unwrap();
        rig.replace_home_credential("ws-one");
        resume.send(()).unwrap();
    });
    assert_eq!(response.status(), 401);
    let _ = response.bytes().await.unwrap();
    assert!(!rig.home.path("codex-signin-gone.json").exists());
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0["authorization"], "Bearer stale-one");
        assert_eq!(posts[1].0["authorization"], "Bearer replacement-one");
    }
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.provider_account == MAIL && row.tries == 1)
    );
}

#[tokio::test]
async fn revoked_usage_rechecks_once_and_excludes_the_rejected_credential() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    *vendor.calls.usage_rejection.lock().unwrap() =
        Some((StatusCode::UNAUTHORIZED, "token_revoked"));
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let mut publications = rig.runtime.publications();
    let response = rig.turn(&key, None, false).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    // Dispatch can finish before the background recheck. The alternate
    // seat must already be serving, even before publication completes.
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
    }
    timeout(Duration::from_secs(20), async {
        while home_seat_enabled(&rig.runtime) {
            publications.changed().await.unwrap();
        }
    })
    .await
    .expect("the recheck must publish the refusal without a poll or another turn");
    assert_home_rejection_is_published(&rig);
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into())
        ]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    let response = rig.turn(&key, None, false).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    {
        let calls = vendor.calls.posts.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0["chatgpt-account-id"], "ws-two");
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.provider_account == SECOND_USER && row.tries == 1)
    );
}

#[tokio::test]
async fn a_slow_first_read_after_proactive_renewal_keeps_the_seat_out_of_routing() {
    let vendor = Vendor::start(Expiry::Proactive, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let (checking, answer) = RequestPause::arm(&vendor.calls.pause_usage);
    // The new token has been published, but its first quota GET is still pending.
    let (response, entered) = tokio::join!(
        rig.turn(&key, None, false),
        timeout(Duration::from_secs(20), checking),
    );
    entered.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    answer.send(()).unwrap();
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].provider_account.as_str(), rows[0].tries),
        (SECOND_USER, 1)
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer fresh-one".into())]
    );
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
}

#[tokio::test]
async fn slow_quota_renewal_survives_routing_and_finishes_before_shutdown() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    *vendor.calls.usage_rejection.lock().unwrap() =
        Some((StatusCode::UNAUTHORIZED, "token_revoked"));
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let (entered, resume) = vendor.pause_oauth();
    // Hold the renewal until the first turn is fully delivered. No timer
    // guesses when the foreground wait has elapsed.
    let (response, started) = tokio::join!(
        rig.turn(&key, None, false),
        timeout(Duration::from_secs(10), entered),
    );
    started.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    let (checking, answer) = RequestPause::arm(&vendor.calls.pause_usage);
    resume.send(()).unwrap();
    timeout(Duration::from_secs(10), checking)
        .await
        .unwrap()
        .unwrap();
    // The credential rotated but its second GET has not returned. Neither
    // the old nor the renewed bearer may carry a turn during recovery.
    assert!(home_seat_enabled(&rig.runtime));
    let next = rig.turn(&key, None, false).await;
    assert_eq!(next.status(), 200);
    let _ = next.bytes().await.unwrap();
    assert!(!rig.home.path("codex-signin-gone.json").exists());
    // Hold the reply until shutdown has closed admission to the quota worker.
    // Checking the requests alone cannot tell whether shutdown awaited the save.
    rig.stop.send(()).unwrap();
    timeout(Duration::from_secs(10), async {
        while !(rig.usage_draining)() {
            assert!(
                !rig.task.is_finished(),
                "shutdown skipped the pending recheck"
            );
            tokio::task::yield_now().await;
        }
        assert!(!rig.task.is_finished());
        answer.send(()).unwrap();
        rig.task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
    assert!(rig.home.path("codex-signin-gone.json").is_file());
    assert!(!home_seat_enabled(&rig.runtime));
    let rows = Rig::read_ledger(&rig.home);
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into())
        ]
    );
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.provider_account == SECOND_USER && row.tries == 1)
    );
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 2);
    assert!(
        posts
            .iter()
            .all(|(headers, _)| headers["chatgpt-account-id"] == "ws-two")
    );
}

#[tokio::test]
async fn quota_recheck_keeps_one_get_when_another_seat_changes() {
    let vendor = Vendor::start(Expiry::Usage, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let (entered, resume) = vendor.pause_oauth();
    let (first, concurrent) = tokio::join!(rig.turn(&key, None, false), async {
        timeout(Duration::from_secs(10), entered)
            .await
            .unwrap()
            .unwrap();
        let (entered, resume_usage) = RequestPause::arm(&vendor.calls.pause_usage);
        resume.send(()).unwrap();
        timeout(Duration::from_secs(10), entered)
            .await
            .unwrap()
            .unwrap();
        // A separate login was edited while the renewed seat's GET was on the wire.
        let path = rig.home.path("logins.json");
        let mut rows: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let other = rows
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["id"] == "two")
            .unwrap();
        other["weight"] = json!(2);
        fs::write(path, rows.to_string()).unwrap();
        rig.runtime.reload().unwrap();
        let reply = rig.turn(&key, None, false).await;
        resume_usage.send(()).unwrap();
        reply
    });
    for reply in [first, concurrent] {
        assert_eq!(reply.status(), 200);
        let _ = reply.bytes().await.unwrap();
    }
    let rows = rig.ledger().await;
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into())
        ]
    );
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.provider_account == SECOND_USER && row.tries == 1)
    );
}

#[tokio::test]
async fn late_usage_rejection_does_not_retire_a_replaced_refresh_token() {
    assert_late_usage_rejection_preserves_replacement("fresh-one", "replacement-rotate-one").await;
}

#[tokio::test]
async fn late_usage_rejection_does_not_retire_a_replaced_access_token() {
    assert_late_usage_rejection_preserves_replacement("replacement-one", "fresh-rotate-one").await;
}

async fn assert_late_usage_rejection_preserves_replacement(access: &str, refresh: &str) {
    let vendor = Vendor::start(Expiry::None, 76).await;
    *vendor.calls.usage_rejection.lock().unwrap() =
        Some((StatusCode::UNAUTHORIZED, "token_revoked"));
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let (entered, resume) = vendor.pause_oauth();
    // The second GET belongs to the background read, even after the turn
    // returns. Observe both server events within that read's full budget.
    let (response, replaced) = tokio::join!(
        rig.turn(&key, None, false),
        timeout(Duration::from_secs(20), async {
            entered.await.unwrap();
            let (entered, resume_usage) = RequestPause::arm(&vendor.calls.pause_usage);
            resume.send(()).unwrap();
            entered.await.unwrap();
            rig.edit_home_credential(|tokens| {
                assert_eq!(tokens["access_token"], "fresh-one");
                assert_eq!(tokens["refresh_token"], "fresh-rotate-one");
                tokens["access_token"] = access.into();
                tokens["refresh_token"] = refresh.into();
            });
            resume_usage.send(()).unwrap();
        })
    );
    replaced.expect("the rejected quota must be checked once after renewal");
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into()),
        ]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert!(!rig.home.path("codex-signin-gone.json").exists());

    *vendor.calls.usage_rejection.lock().unwrap() = None;
    let response = rig.turn(&rig.key(Some("one")), Some("one"), false).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1].0["chatgpt-account-id"], "ws-one");
        assert_eq!(posts[1].0["authorization"], format!("Bearer {access}"));
    }
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    let home = rig.shutdown().await;
    assert!(!home.path("codex-signin-gone.json").exists());
    let rows = Rig::read_ledger(&home);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].provider_account.as_str(), rows[0].tries),
        (MAIL, 1)
    );
}

#[tokio::test]
async fn unrelated_usage_errors_keep_the_account_usable_without_oauth() {
    for (status, code) in [
        (StatusCode::UNAUTHORIZED, "request_denied"),
        (StatusCode::FORBIDDEN, "token_revoked"),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limit_exceeded"),
        (StatusCode::BAD_GATEWAY, "token_revoked"),
    ] {
        let vendor = Vendor::start(Expiry::None, 76).await;
        *vendor.calls.usage_rejection.lock().unwrap() = Some((status, code));
        let rig = Rig::start(&vendor, true).await;
        let path = rig.home.path("logins.json");
        let before = fs::read(&path).unwrap();
        let key = rig.key(None);
        assert_eq!(
            rig.turn(&key, Some("one"), false).await.status(),
            200,
            "usage returned {status}"
        );
        assert!(vendor.calls.oauth.lock().unwrap().is_empty());
        assert_eq!(vendor.calls.usage.lock().unwrap().len(), 1);
        assert_eq!(fs::read(&path).unwrap(), before);
        let rows = rig.ledger().await;
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].status, rows[0].tries), (200, 1));
    }
}

#[tokio::test]
async fn ordinary_openai_key_never_uses_subscription_signing_or_account() {
    use moepie_core::providers::ProviderSettings;

    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, false).await;
    fs::write(rig.home.path("settings.json"), b"{").unwrap();
    let mut provider = ProviderSettings::new("api-only");
    provider.endpoints.chat = Some(format!("http://{}/v1", vendor.addr));
    provider.models.push(MODEL.into());
    provider.add_keys(&["sk-fixture-provider"], None).unwrap();
    let provider_key = provider.keys[0].id.clone();
    ProviderFile::open(&rig.home.path("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    rig.runtime.reload().unwrap();
    let key = rig
        .control
        .keys()
        .issue(
            None,
            Issue {
                name: "api-caller".into(),
                ttl: MIN_TTL,
                models: vec![format!("api-only/{MODEL}")],
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap();
    let at = rig.control.address().unwrap();
    let reply = rig.client.post(format!("http://{at}/v1/chat/completions"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .json(&json!({"model":format!("api-only/{MODEL}"),"messages":[{"role":"user","content":"fixture"}]}))
        .send().await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
        "api fixture"
    );
    {
        let calls = vendor.calls.api.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (headers, body) = &calls[0];
        assert_eq!(headers["authorization"], "Bearer sk-fixture-provider");
        for name in [
            "chatgpt-account-id",
            "x-magpie-account",
            "content-encoding",
            "originator",
        ] {
            assert!(!headers.contains_key(name));
        }
        let sent: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(sent["model"], MODEL);
    }
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    assert!(vendor.calls.models.lock().unwrap().is_empty());
    assert!(vendor.calls.usage.lock().unwrap().is_empty());
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.caller_key_id, key.key.id);
    assert_eq!(row.provider, "api-only");
    assert_eq!(row.provider_key_id, provider_key);
    assert!(row.provider_account.is_empty());
    assert_eq!((row.input, row.output, row.tries), (4, 2, 1));
}
