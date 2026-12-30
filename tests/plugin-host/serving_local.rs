//! Local subscriptions and the Bun directory must survive each other's reloads.
use super::*;
use moepie_core::accounts::{
    Store,
    claude::{self, Cli, Location},
    codex::{self, Codex},
};

fn local_runtime(s: &TestSandbox) -> Runtime {
    let codex_home = s.path(".codex");
    fs::create_dir_all(&codex_home).unwrap();
    let auth = json!({"auth_mode":"chatgpt", "tokens":{
        "id_token":"x.eyJlbWFpbCI6ImFAZXhhbXBsZS5pbnZhbGlkIn0.x", "account_id":"ws-one",
        "access_token":"synthetic-local", "refresh_token":"synthetic-rotate"
    }});
    fs::write(codex_home.join("auth.json"), auth.to_string()).unwrap();
    let saved = json!([{
        "id":"claude-one", "user":"local@example.invalid", "agent":"claude", "on":true,
        "auth":{"claudeAiOauth":{"accessToken":"synthetic-claude", "subscriptionType":"pro"}},
        "profile":{"accountUuid":"a", "emailAddress":"local@example.invalid"}, "plan":"pro"
    }]);
    fs::write(s.path("logins.json"), saved.to_string()).unwrap();
    let cli = Cli {
        root: s.home().to_owned(),
        executable: s.path("absent"),
        opener: s.path("absent"),
        security: None,
        loopback: true,
    };
    Runtime::with_local_accounts(
        s.home(),
        Arc::new(SystemClock),
        Some(Codex::isolated(s.home(), codex_home, None)),
        Location::home(s.home(), Some(&s.path("claude-home")), None).unwrap(),
        cli,
    )
    .unwrap()
}

fn local_seats(runtime: &Runtime) -> [AccountKey; 2] {
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.local_inputs, SystemClock.now())
        .unwrap();
    [codex::ID, claude::ID].map(|provider| {
        assert!(
            frame
                .generation
                .providers
                .get(provider)
                .unwrap()
                .account_only
        );
        let rows = snapshot
            .accounts
            .get(provider)
            .expect("missing local subscription");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].login.agent, provider);
        rows[0].login.key.clone()
    })
}

fn publish_local_models(s: &TestSandbox) {
    let providers = ProviderFile::open(&s.path("v2/providers.json")).unwrap();
    for mut p in [codex::provider(), claude::provider()] {
        let id = format!("{}-fixture", p.id);
        p.models.push(id.clone());
        if p.id == codex::ID {
            p.models.push("excluded".into());
            p.accounts = serde_json::from_value(json!({
                "accountModels":{"a@example.invalid":["codex-fixture"]}
            }))
            .unwrap();
        }
        catalog::LiveCache::new(&s.path("v2"), &p.id)
            .store(catalog::Live {
                models: p
                    .models
                    .iter()
                    .map(|id| catalog::Model {
                        id: id.clone(),
                        ..Default::default()
                    })
                    .collect(),
                fetched_at: Some(SystemClock.now().to_string()),
                ..Default::default()
            })
            .unwrap();
        providers.insert(p).unwrap();
    }
}

async fn check_catalogs(service: &Service, token: &str, allowed: &[&str], denied: &[&str]) {
    let origin = service.base.strip_suffix("/v1").unwrap();
    for path in ["/v1/codex/models", "/backend-api/codex/models"] {
        let response = client()
            .get(format!("{origin}{path}"))
            .header("x-api-key", token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let text = response.text().await.unwrap();
        assert!(!text.contains("synthetic-"));
        let body: Value = serde_json::from_str(&text).unwrap();
        let slugs: Vec<_> = body["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["slug"].as_str().unwrap())
            .collect();
        for id in allowed {
            assert!(slugs.contains(id), "{path} missing {id} in {slugs:?}");
        }
        for id in denied {
            assert!(!slugs.contains(id), "{path} included {id}");
        }
    }
}

#[tokio::test]
async fn switching_and_usage_do_not_displace_the_local_snapshot_after_publication() {
    use moepie_core::accounts::antigravity::{Desktop, Location, SwitchNotice};
    use moepie_server::signin::{antigravity::switch, copilot::read_usage};

    let s = TestSandbox::new();
    // Leave example-local out of the file so publishing creates a distinct set.
    let token = Service::initialize_with(&s, |p| p.id = "local-config".into());
    let rows = json!([{
        "agent":"antigravity", "id":"choice", "on":true, "user":"seat@example.invalid",
        "auth":{"refresh_token":"synthetic-legacy"}
    }]);
    fs::write(s.path("logins.json"), rows.to_string()).unwrap();
    let saved = json!({
        "example-local":{"type":"api", "accountId":"person", "key":"synthetic-saved"}
    });
    fs::write(s.path("plugin-auth.json"), saved.to_string()).unwrap();
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    install(&s, 1, false);
    let service = Service::open(&s, token).await;
    service.wait_for("local snapshot", Some("saved-1")).await;
    let rt = service.runtime.clone();
    let frame = rt.pin();
    let g = &frame.generation;
    assert!(g.local_inputs.get("example-local").is_none());
    assert!(g.providers.get("example-local").is_some());
    let local = || {
        let active = rt.pin();
        active
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&active.generation.local_inputs, SystemClock.now())
            .unwrap()
    };
    let before = local();
    let key = AccountKey {
        provider: "antigravity".into(),
        id: "choice".into(),
    };
    let changed = switch(rt.clone(), key, Location::files(s.home()), Desktop::Absent).await;
    let switched = local();
    // A missing seat traverses the usage lookup without making a vendor request.
    let missing = AccountKey {
        provider: "copilot".into(),
        id: "absent".into(),
    };
    let usage = read_usage(&rt, &missing).await;
    let queried = local();
    service.close().await;
    assert!(matches!(changed, Ok((_, SwitchNotice::Legacy))));
    assert!(usage.is_none());
    assert_eq!(
        [
            Arc::ptr_eq(&before, &switched),
            Arc::ptr_eq(&switched, &queried)
        ],
        [true, true],
        "local snapshot preserved across Antigravity switch and Copilot usage lookup"
    );
}

#[tokio::test]
async fn local_seats_survive_plugin_publication_and_restricted_listings() {
    let s = TestSandbox::new();
    let token = Service::initialize(&s);
    let runtime = local_runtime(&s);
    let before = fs::read(s.path("logins.json")).unwrap();
    let definitions = fs::read(s.path("v2/providers.json")).unwrap();
    let seats = local_seats(&runtime);
    let saved = json!({
        "example-local":{"type":"api","accountId":"person","key":"synthetic-saved"},
        "example-local#other":{"type":"api","accountId":"other","key":"synthetic-other"}
    });
    fs::write(s.path("plugin-auth.json"), saved.to_string()).unwrap();
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    install(&s, 1, false);
    let service = Service::serve(&s, token, runtime).await;
    service.verify("mixed", "saved-1").await;
    assert_eq!(local_seats(&service.runtime), seats);
    assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), definitions);
    let only_plugin = service.verify_account_permissions(&s).await;
    check_catalogs(
        &service,
        &only_plugin,
        &["example-local/saved-1"],
        &["example-local/other-1", "example-local/saved-2"],
    )
    .await;

    publish_local_models(&s);
    service.runtime.reload().unwrap();
    install(&s, 2, false);
    service.verify("mixed reload", "saved-2").await;
    assert_eq!(local_seats(&service.runtime), seats);
    let path = "magpie/accounts?models=1";
    let all = service.list(path, &service.token).await;
    assert_eq!(all.len(), 4);
    for seat in &seats {
        let row = all.iter().find(|r| r["provider"] == seat.provider).unwrap();
        assert_eq!(row["id"], seat.id);
        assert_eq!(row["models"], json!([format!("{}-fixture", seat.provider)]));
    }
    let restricted = service.list(path, &only_plugin).await;
    assert_eq!(restricted.len(), 1);
    assert_eq!(restricted[0]["provider"], "example-local");
    assert_eq!(restricted[0]["models"], json!(["saved-2"]));
    let models = service.list("models", &only_plugin).await;
    assert!(models.iter().all(|r| !matches!(
        r["id"].as_str(),
        Some("claude/claude-fixture" | "codex/codex-fixture")
    )));
    let local = ["codex/codex-fixture", "claude/claude-fixture"];
    let old = "example-local/saved-1";
    let current = "example-local/saved-2";
    let other = "example-local/other-2";
    let excluded = "codex/excluded";
    check_catalogs(
        &service,
        &service.token,
        &[local[0], local[1], current, other],
        &[old, excluded],
    )
    .await;
    check_catalogs(
        &service,
        &only_plugin,
        &[current],
        &[old, other, local[0], local[1], excluded],
    )
    .await;
    install(&s, 2, true);
    service.wait_for("plugin removed", None).await;
    check_catalogs(&service, &only_plugin, &[], &[old, current, other]).await;
    check_catalogs(
        &service,
        &service.token,
        &local,
        &[current, other, excluded],
    )
    .await;
    assert_eq!(local_seats(&service.runtime), seats);
    assert_eq!(service.list(path, &service.token).await.len(), 2);
    service.close().await;
    assert_eq!(fs::read(s.path("logins.json")).unwrap(), before);
}
