use super::*;
use moepie_core::logins::{Ticket, proxy::Choice};

fn legacy_settings(root: &Path) -> ProviderFile {
    set_up(
        root,
        json!([row("legacy", "octocat", "legacy-github", "acme.ghe.com")]),
    );
    let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.billing.insert(
            "accountCaps".into(),
            to_raw_value(&json!({"octocat":70})).unwrap(),
        );
        Ok(())
    })
    .unwrap();
    file
}

#[tokio::test]
async fn legacy_rename_persists_explicit_custom_and_direct_without_warning() {
    let fixture = vendor().await;
    let custom = format!("http://{}", fixture.addr);
    for (proxy, expected) in [
        (
            LoginProxy::Custom {
                url: custom.clone(),
            },
            custom.as_str(),
        ),
        (LoginProxy::Direct {}, "direct"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let file = legacy_settings(tmp.path());
        let revision = file.snapshot().get("copilot").unwrap().revision();
        let runtime = super::runtime(tmp.path(), fixture.local);
        let sign = Registry::builtins(&runtime).sign_ins(runtime);
        let target = scope("legacy");
        let attempt = sign
            .start_with_host(
                target.clone(),
                revision,
                LoginInput {
                    method: LoginMethod::Device,
                    proxy: Some(proxy),
                },
                Some("acme.ghe.com".into()),
            )
            .await
            .unwrap();
        assert_eq!(connected(&sign, &target, &attempt.login_id).await, "legacy");
        assert!(sign.warning(&target, &attempt.login_id).unwrap().is_none());
        sign.shutdown().await;

        let reopened = super::runtime(tmp.path(), fixture.local);
        let frame = reopened.pin();
        let library = frame.accounts.as_ref().unwrap();
        let snapshot = library
            .snapshot(&frame.generation.providers, SystemClock.now())
            .unwrap();
        let account = &snapshot.accounts["copilot"][0];
        assert_eq!(account.login.user, "octocat@acme.ghe.com");
        assert_eq!(account.caps.percent, 70);
        let row = library
            .saved("copilot")
            .unwrap()
            .get(&target.target)
            .unwrap();
        let provider = frame.generation.providers.get("copilot").unwrap();
        assert_eq!(
            copilot::route(provider, &row, &account.login.user)
                .unwrap()
                .choice(),
            Some(expected)
        );
        let backup: Value =
            serde_json::from_slice(&fs::read(tmp.path().join("v2/providers.json.bak")).unwrap())
                .unwrap();
        assert_eq!(
            backup["providers"][0]["billing"]["accountCaps"]["octocat@acme.ghe.com"],
            70
        );
    }
}

#[tokio::test]
async fn legacy_rename_rejects_an_external_provider_edit_during_the_commit() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    let file = legacy_settings(tmp.path());
    let revision = file.snapshot().get("copilot").unwrap().revision();
    let runtime = super::runtime(tmp.path(), fixture.local);
    let library = runtime.pin().accounts.as_ref().unwrap().clone();
    let target = scope("legacy").target;
    let ticket = Ticket::begin(library, target, revision, Some(Choice::Direct))
        .unwrap()
        .with_naming(Some(copilot::naming));
    let login_path = tmp.path().join("logins.json");
    let old_login = fs::read(&login_path).unwrap();
    let path = tmp.path().join("v2/providers.json");
    let mut external = fs::read(&path).unwrap();
    external.extend_from_slice(b"\n ");
    let auth = copilot::Auth::new(
        copilot::Host::parse("acme.ghe.com").unwrap(),
        "replacement-fixture".into(),
    )
    .unwrap();
    let connection = auth.connection("octocat", "enterprise", "").unwrap();
    let result = ticket.commit(connection, SystemClock.now(), copilot::saved_seat, || {
        use moepie_core::fs_store::{Access, write_atomic};
        write_atomic(&path, &external, Access::Private).unwrap();
        true
    });
    assert!(matches!(result, Err(moepie_core::logins::Error::Revision)));
    assert_eq!(fs::read(&path).unwrap(), external);
    assert_eq!(fs::read(&login_path).unwrap(), old_login);
}

#[tokio::test]
async fn ineligible_copilot_configs_cannot_list_or_route_stored_accounts() {
    let fixture = vendor().await;
    for invalid in ["disabled", "preset", "keys"] {
        let tmp = tempfile::tempdir().unwrap();
        let missing_auth =
            json!({"agent":"copilot", "id":"blank", "user":"blank", "on":true, "auth":null});
        set_up(
            tmp.path(),
            json!([
                row("legacy", "octocat", "legacy-github", "acme.ghe.com"),
                missing_auth
            ]),
        );
        let path = tmp.path().join("v2/providers.json");
        let file = ProviderFile::open(&path).unwrap();
        let revision = file.snapshot().get("copilot").unwrap().revision();
        file.update("copilot", &revision, |p| {
            match invalid {
                "disabled" => p.enabled = false,
                "preset" => p.preset = Some("openai".into()),
                "keys" => p.add_keys(&["fixture-key"], None).map(|_| ())?,
                _ => unreachable!(),
            }
            Ok(())
        })
        .unwrap();
        let runtime = super::runtime(tmp.path(), fixture.local);
        let frame = runtime.pin();
        assert!(
            frame.generation.providers.get("copilot").is_some(),
            "{invalid}"
        );
        assert!(
            frame.accounts.as_ref().is_none_or(|library| {
                !library
                    .snapshot(&frame.generation.providers, SystemClock.now())
                    .unwrap()
                    .accounts
                    .contains_key("copilot")
            }),
            "{invalid}"
        );
        let server = Serving::open(runtime).await;
        let response = server.turn("copilot/gemini-fixture").send().await.unwrap();
        assert!(
            !response.text().await.unwrap().contains("copilot answer"),
            "{invalid}"
        );
        server.close().await;
    }
    assert_eq!(fixture.vendor.trades.load(Relaxed), 0);
    assert!(fixture.vendor.usages.lock().unwrap().is_empty());
    assert!(fixture.vendor.turns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn responses_use_sanitized_ids_at_the_copilot_endpoint() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row("legacy", "octocat", "legacy-github", "acme.ghe.com")]),
    );
    let file = ProviderFile::open(&tmp.path().join("v2/providers.json")).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.models.push("responses-fixture".into());
        Ok(())
    })
    .unwrap();
    let server = Serving::open(super::runtime(tmp.path(), fixture.local)).await;
    let response = server.client.post(format!("http://{}/v1/responses", server.addr)).json(&json!({
        "model":"copilot/responses-fixture",
        "input":[
            {"type":"message","id":"wrong:id","role":"user","content":[{"type":"input_text","text":"hi"}]},
            {"type":"message","id": "x".repeat(65),"role":"assistant","content":[{"type":"output_text","text":"hello"}]}
        ]
    })).send().await.unwrap();
    let _ = response.bytes().await.unwrap();
    {
        let received = fixture.vendor.responses.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0]["input"][0]["id"], "wrong_id");
        assert!(received[0]["input"][1].get("id").is_none());
    }
    server.close().await;
}

#[tokio::test]
async fn auto_repeated_refused_model_uses_local_fallback_without_legacy_picker() {
    let fixture = vendor().await;
    fixture.vendor.refuse_pick.store(true, Relaxed);
    fixture.vendor.repeat_pick.store(true, Relaxed);
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row("legacy", "octocat", "legacy-github", "acme.ghe.com")]),
    );
    let server = Serving::open(super::runtime(tmp.path(), fixture.local)).await;
    let response = server.turn("copilot/auto").send().await.unwrap();
    assert!(response.text().await.unwrap().contains("copilot answer"));
    assert_eq!(fixture.vendor.auto.load(Relaxed), 2);
    assert_eq!(fixture.vendor.legacy_auto.load(Relaxed), 0);
    {
        let turns = fixture.vendor.turns.lock().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].1["model"], MODEL);
        assert_eq!(turns[1].1["model"], "gpt-4.1");
        assert!(!turns[1].0.contains_key("copilot-session-token"));
    }
    server.close().await;
}
