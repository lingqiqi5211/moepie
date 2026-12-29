//! The actual server owns publication, reload, cancellation and shutdown.
use super::*;
use moepie_core::{
    access::{self, AccountRef},
    accounts::AccountKey,
    fs_store::{Access, write_atomic},
    gateway_settings::{GatewaySettings, Inputs},
    providers::{ProviderFile, ProviderStore},
    usage::{Ledger, SqliteLedger},
};
use moepie_server::{
    PluginLoginTarget,
    assembly::{Environment, GatewayServer},
    live::Runtime,
};
use std::fs;
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

#[path = "serving_address.rs"]
mod address;
#[path = "serving_agy.rs"]
mod agy;
#[path = "serving_lapse.rs"]
mod lapse;
#[path = "serving_limits.rs"]
mod limits;
#[path = "serving_local.rs"]
mod local;
#[path = "serving_pi.rs"]
mod pi;
#[path = "serving_proxy.rs"]
mod proxy;
#[path = "serving_updates.rs"]
mod updates;

fn install(s: &TestSandbox, version: i32, off: bool) {
    let plugin = json!({"spec":s.path("fixture.ts"),"off":off,"options":{"version":version}});
    let data = json!({"plugins":[plugin]}).to_string();
    write_atomic(&s.path("plugins.json"), data.as_bytes(), Access::Private).unwrap();
}
fn policy(s: &TestSandbox, disabled: Value) {
    let data = json!({"noAccountDiscovery":disabled}).to_string();
    write_atomic(&s.path("settings.json"), data.as_bytes(), Access::Private).unwrap();
}
struct Service {
    base: String,
    token: String,
    stop: oneshot::Sender<()>,
    job: JoinHandle<std::io::Result<()>>,
    metadata: JoinHandle<std::io::Result<()>>,
    runtime: Arc<Runtime>,
}
impl Service {
    fn initialize(s: &TestSandbox) -> String {
        Self::initialize_with(s, |_| {})
    }
    fn initialize_with(s: &TestSandbox, configure: impl FnOnce(&mut ProviderSettings)) -> String {
        Inputs::initialize(
            s.home(),
            GatewaySettings {
                proxy: "direct".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let mut p = ProviderSettings::new("example-local");
        p.account_only = true;
        p.accounts = serde_json::from_value(json!({
            "accountModels":{"person":["saved-1","saved-2"],"other":["other-1","other-2"],"API key":["free-2"]},
            "accountProxies":{"person":"direct", "API key":"direct"}
        }))
        .unwrap();
        configure(&mut p);
        ProviderFile::open(&s.path("v2/providers.json"))
            .unwrap()
            .insert(p)
            .unwrap();
        let keys = KeyStore::create(&s.path("v2").join(access::FILE_NAME)).unwrap();
        let key = keys.add("client", NewKey::Generated).unwrap();
        keyed::edit(&keys, &key, Edit::Quotas(true), SystemClock.now());
        key.secret().to_owned()
    }
    async fn start(s: &TestSandbox) -> Self {
        Self::start_with(s, |_| {}).await
    }
    async fn start_with(s: &TestSandbox, configure: impl FnOnce(&mut ProviderSettings)) -> Self {
        Self::open(s, Self::initialize_with(s, configure)).await
    }
    async fn open(s: &TestSandbox, token: String) -> Self {
        let runtime = Runtime::open(s.home(), Arc::new(SystemClock)).unwrap();
        Self::serve(s, token, runtime).await
    }
    async fn serve(s: &TestSandbox, token: String, runtime: Runtime) -> Self {
        Self::serve_at(s, token, runtime, "127.0.0.1:0").await.0
    }
    async fn serve_at(
        s: &TestSandbox,
        token: String,
        runtime: Runtime,
        addr: &str,
    ) -> (Self, moepie_server::assembly::Control) {
        let runtime = Arc::new(runtime);
        let mut vars = s.environment();
        let bun = std::env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into());
        vars.push(("MAGPIE_BUN".into(), bun));
        runtime.configure_plugins(s.path("my-cache"), vars).unwrap();
        let (api, metadata) = listen(Router::new()).await;
        let server = GatewayServer::open(
            runtime.clone(),
            Environment {
                addr: addr.into(),
                metadata: Some(api),
                wsl: Some(Arc::new(|| Ok(Default::default()))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let control = server.control();
        let addr = control.address().unwrap();
        assert!(addr.ip().is_loopback() && !matches!(addr.port(), 3425 | 3430));
        let (stop, done) = oneshot::channel();
        let job = tokio::spawn(server.run(async {
            let _ = done.await;
        }));
        let service = Self {
            base: format!("http://{addr}/v1"),
            token,
            stop,
            job,
            metadata,
            runtime,
        };
        (service, control)
    }
    async fn close(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(20), self.job)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.metadata.abort();
    }
    async fn wait_for(&self, stage: &str, model: Option<&str>) {
        let mut last = None;
        timeout(Duration::from_secs(15), async {
            loop {
                // Account-only models are published in the routing directory,
                // not in the qualified index for API-key providers.
                let frame = self.runtime.pin();
                let g = &frame.generation;
                let list = g.catalog.listing("example-local");
                let visible =
                    |id: &str| list.is_some_and(|l| l.exposed.iter().any(|e| e.original == id));
                let routed = |id: &str| {
                    g.groups.catalog_of("").any(|r| {
                        r.group.is_none()
                            && r.entry.provider == "example-local"
                            && r.entry.original == id
                    })
                };
                let names = ["saved-1", "saved-2", "free-2", "forbidden"];
                let exposed = names.map(visible);
                let routes = names.map(routed);
                let state = (g.serial, exposed, routes);
                if last != Some(state) {
                    eprintln!(
                        "plugin stage={stage} generation={} exposed={exposed:?} routed={routes:?}",
                        g.serial
                    );
                    last = Some(state);
                }
                let found = match model {
                    Some(name) => visible(name) && routed(name),
                    None => {
                        list.is_none_or(|l| l.available.is_empty())
                            && !exposed.contains(&true)
                            && !routes.contains(&true)
                    }
                };
                if found {
                    break;
                }
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("plugin publication timed out at {stage}"));
        let rows = self.list("models", &self.token).await;
        for name in ["saved-1", "saved-2", "free-2"] {
            let id = format!("example-local/{name}");
            assert_eq!(
                rows.iter().any(|row| row["id"] == id),
                model == Some(name),
                "plugin stage={stage} model={name}"
            );
        }
    }
    async fn list(&self, path: &str, token: &str) -> Vec<Value> {
        let reply = client()
            .get(format!("{}/{path}", self.base))
            .header("x-api-key", token)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "GET {path}");
        let body = reply.text().await.unwrap();
        assert!(!body.contains("synthetic-"));
        serde_json::from_str::<Value>(&body).unwrap()["data"]
            .as_array()
            .unwrap()
            .clone()
    }
    async fn verify_account_permissions(&self, s: &TestSandbox) -> String {
        let path = "magpie/accounts?provider=example-local&models=1";
        let all = self.list(path, &self.token).await;
        assert_eq!(all.len(), 2);
        let row = all.iter().find(|r| r["user"] == "person").unwrap();
        assert_eq!(row["models"], json!(["saved-1"]));
        let other = all.iter().find(|r| r["user"] == "other").unwrap();
        assert_eq!(other["models"], json!(["other-1"]));
        let models = self.list("models", &self.token).await;
        assert!(models.iter().any(|m| m["id"] == "example-local/other-1"));
        let only = access::Accounts::resolve(
            &[row["pin"].as_str().unwrap().to_owned()],
            &[AccountRef {
                provider: "example-local",
                id: row["id"].as_str().unwrap(),
                label: row["label"].as_str().unwrap(),
            }],
        )
        .unwrap();
        let keys = KeyStore::new(s.path("v2").join(access::FILE_NAME));
        let key = keys.add("one-seat", NewKey::Generated).unwrap();
        keyed::edit(&keys, &key, Edit::Accounts(only), SystemClock.now());
        keyed::edit(&keys, &key, Edit::Quotas(true), SystemClock.now());
        let token = key.secret();
        assert_eq!(self.list(path, token).await, vec![row.clone()]);
        self.verify_restricted_models(token, "saved-1", &["other-1", "forbidden"])
            .await;
        token.to_owned()
    }
    async fn verify_restricted_models(&self, token: &str, allowed: &str, denied: &[&str]) {
        let rows = self.list("models", token).await;
        let shown: Vec<_> = rows.iter().filter_map(|r| r["id"].as_str()).collect();
        assert!(shown.contains(&format!("example-local/{allowed}").as_str()));
        for &id in denied {
            assert!(!shown.contains(&format!("example-local/{id}").as_str()));
        }
        for (id, status) in
            std::iter::once((allowed, 200)).chain(denied.iter().map(|&id| (id, 404)))
        {
            let reply = client()
                .get(format!("{}/models/example-local/{id}", self.base))
                .header("x-api-key", token)
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), status, "model {id}");
            assert!(!reply.text().await.unwrap().contains("synthetic-"));
        }
    }
    fn post(&self, name: &str, stream: bool) -> reqwest::RequestBuilder {
        client().post(format!("{}/chat/completions",self.base)).header("x-api-key",&self.token)
            .json(&json!({"model":format!("example-local/{name}"), "stream":stream, "messages":[{"role":"user","content":"test"}]}))
    }
    async fn ask(&self, name: &str) -> reqwest::Response {
        self.post(name, false).send().await.unwrap()
    }
    async fn verify(&self, stage: &str, name: &str) {
        self.wait_for(stage, Some(name)).await;
        let reply = self.ask(name).await;
        let status = reply.status();
        let body = reply.text().await.unwrap();
        assert!(!body.contains("synthetic-"));
        assert_eq!(status, 200, "plugin stage={stage}");
        let data: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(data["choices"][0]["message"]["content"], name);
        assert!(!self.ask("forbidden").await.status().is_success());
    }
}

#[tokio::test]
async fn server_starts_idle_reloads_and_switches_between_private_and_keyless() {
    let s = TestSandbox::new();
    let saved = json!({
        "example-local":{"type":"api","accountId":"person","key":"synthetic-saved"},
        "example-local#other":{"type":"api","accountId":"other","key":"synthetic-other"}
    })
    .to_string();
    fs::write(s.path("plugin-auth.json"), &saved).unwrap();
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    let service = Service::start(&s).await;
    sleep(Duration::from_millis(1100)).await;
    assert!(!s.path("my-cache").exists());
    install(&s, 1, false);
    service.verify("initial", "saved-1").await;
    let restricted = service.verify_account_permissions(&s).await;
    assert!(s.path("my-cache/plugin-host/v1/main.ts").is_file());
    let mut old = service.post("saved-1", true).send().await.unwrap();
    assert_eq!(old.status(), 200);
    let first = old.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("saved-1"));
    install(&s, 2, false);
    service.verify("reload", "saved-2").await;
    service
        .verify_restricted_models(&restricted, "saved-2", &["saved-1", "other-2", "forbidden"])
        .await;
    let cancelled = s.path("cancelled.txt");
    assert!(!cancelled.exists());
    drop(old);
    timeout(Duration::from_secs(5), async {
        while fs::read_to_string(&cancelled).as_deref().ok() != Some("saved-1") {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("retiring plugin did not cancel the stream");
    assert!(!service.ask("saved-1").await.status().is_success());
    policy(&s, json!(true));
    service.verify("keyless", "free-2").await;
    assert!(!service.ask("saved-2").await.status().is_success());
    policy(&s, json!("broken"));
    service.wait_for("invalid-policy", None).await;
    assert!(!service.ask("free-2").await.status().is_success());
    policy(&s, json!(false));
    service.verify("restored", "saved-2").await;
    install(&s, 2, true);
    service.wait_for("removed", None).await;
    assert!(!service.ask("saved-2").await.status().is_success());
    service.close().await;
    let db = SqliteLedger::open(&s.path("v2")).unwrap();
    let page = db
        .requests(&Default::default(), &Default::default())
        .unwrap();
    db.close().unwrap();
    let rows: Vec<_> = page
        .items
        .iter()
        .map(|v| &v.record)
        .filter(|v| v.provider == "example-local")
        .collect();
    assert_eq!(rows.iter().filter(|v| v.status == 499).count(), 1);
    let replies: Vec<_> = rows.into_iter().filter(|v| v.status == 200).collect();
    assert_eq!(replies.len(), 4);
    assert!(replies.iter().all(|v| (v.input, v.output) == (6, 4)));
    assert_eq!(
        fs::read_to_string(s.path("plugin-auth.json")).unwrap(),
        saved
    );
    assert!(!s.path("logins.json").exists());
}

fn interactive(s: &TestSandbox, provider: &str, owner: &str) {
    let plugins = json!({"plugins":[
        {"spec":s.path("fixture.ts"), "options":{"id":provider,"version":1,"interactive":true}},
        {"spec":s.path("replacement.ts"), "options":{"id":provider,"version":1,"interactive":true}},
        {"spec":s.path("peer.ts"), "options":{"id":"example-peer","version":1,"interactive":true}}
    ],"prefer":{(provider):s.path(owner)}});
    write_atomic(
        &s.path("plugins.json"),
        plugins.to_string().as_bytes(),
        Access::Private,
    )
    .unwrap();
}

async fn seat(service: &Service, provider: &str, user: &str) -> AccountKey {
    timeout(Duration::from_secs(15), async {
        loop {
            let response = client()
                .get(format!(
                    "{}/magpie/accounts?provider={provider}&models=1",
                    service.base
                ))
                .header("x-api-key", &service.token)
                .send()
                .await
                .unwrap();
            if let Ok(body) = response.error_for_status() {
                let data = body.text().await.unwrap();
                assert!(!data.contains("synthetic-"));
                let rows: Value = serde_json::from_str(&data).unwrap();
                if let Some(row) = rows["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["label"] == user)
                {
                    return AccountKey {
                        provider: provider.into(),
                        id: row["id"].as_str().unwrap().into(),
                    };
                }
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("login seat did not publish: {provider}/{user}"))
}

fn provider_revision(service: &Service) -> String {
    service
        .runtime
        .pin()
        .generation
        .providers
        .get("example-local")
        .unwrap()
        .revision()
}

#[tokio::test]
async fn runtime_login_renews_and_signs_out_the_exact_seat_across_reopen() {
    let s = TestSandbox::new();
    for path in ["fixture.ts", "replacement.ts", "peer.ts"] {
        fs::write(s.path(path), include_bytes!("serving.ts")).unwrap();
    }
    let auth = s.path("plugin-auth.json");
    let seeded = json!({
        "example-local#other":{"type":"api","accountId":"other","key":"synthetic-other"},
        "example-peer":{"type":"api","accountId":"peer","key":"synthetic-other"},
        "unknown":{"metadata":{"untouched":[1,2]}}
    });
    write_atomic(&auth, seeded.to_string().as_bytes(), Access::Private).unwrap();
    interactive(&s, "example-local", "fixture.ts");
    let service = Service::start(&s).await;
    let other = seat(&service, "example-local", "other").await;
    let peer = seat(&service, "example-peer", "peer").await;
    let revision = provider_revision(&service);
    let runtime = &service.runtime;
    let new = || PluginLoginTarget::New("example-local".into());
    let read = || serde_json::from_slice::<Value>(&fs::read(&auth).unwrap()).unwrap();

    let mut choice = runtime.plugin_login(new(), &revision, 1).await.unwrap();
    assert_eq!(
        choice
            .prompt(Default::default())
            .await
            .unwrap()
            .unwrap()
            .key,
        "name"
    );
    let answers = [("name".to_owned(), "person".to_owned())].into();
    let page = choice.authorize(answers).await.unwrap();
    assert!(page.paste && page.url.starts_with("https://login.invalid/"));
    assert!(!page.instructions.contains("synthetic-"));
    assert_eq!(read(), seeded);
    choice
        .callback(Some(
            "https://app.invalid/done?state=valid&code=accepted".into(),
        ))
        .await
        .unwrap();
    assert_eq!(read(), seeded);
    choice.commit().await.unwrap();
    let person = seat(&service, "example-local", "person").await;
    assert_ne!(person, other);
    service.verify("after-login-and-refresh", "saved-1").await;
    let current = read();
    assert_eq!(current["example-local"]["access"], "synthetic-fresh");
    assert_eq!(current["example-local"]["custom"], "retained");
    for k in ["example-local#other", "example-peer", "unknown"] {
        assert_eq!(current[k], seeded[k]);
    }
    assert_eq!(
        fs::read_to_string(s.path("refreshed.txt")).unwrap(),
        "example-local\n"
    );

    let mut wrong = runtime
        .plugin_login(PluginLoginTarget::Existing(person.clone()), &revision, 2)
        .await
        .unwrap();
    assert!(
        wrong
            .api_key(
                [("email".into(), "another".into())].into(),
                "synthetic-other".into()
            )
            .await
            .is_err()
    );
    let mut canceled = runtime.plugin_login(new(), &revision, 2).await.unwrap();
    canceled
        .api_key(
            [("email".into(), "canceled".into())].into(),
            "synthetic-other".into(),
        )
        .await
        .unwrap();
    canceled.cancel().await.unwrap();
    let mut moved = runtime.plugin_login(new(), &revision, 2).await.unwrap();
    moved
        .api_key(
            [("email".into(), "moved".into())].into(),
            "synthetic-other".into(),
        )
        .await
        .unwrap();
    let file = ProviderFile::open(&s.path("v2/providers.json")).unwrap();
    let changed = file
        .update("example-local", &revision, |p| {
            p.proxy = Some("direct".into());
            Ok(())
        })
        .unwrap();
    assert!(moved.commit().await.is_err());
    assert_eq!(read(), current);
    let revision = changed.get("example-local").unwrap().revision();
    let mut stale = runtime.plugin_login(new(), &revision, 2).await.unwrap();
    stale
        .api_key(
            [("email".into(), "stale".into())].into(),
            "synthetic-other".into(),
        )
        .await
        .unwrap();
    interactive(&s, "example-local", "replacement.ts");
    assert!(stale.commit().await.is_err());
    assert_eq!(read(), current);

    let token = service.token.clone();
    service.close().await;
    let service = Service::open(&s, token.clone()).await;
    assert_eq!(seat(&service, "example-local", "person").await, person);
    assert_eq!(seat(&service, "example-peer", "peer").await, peer);
    service.verify("reopened", "saved-1").await;
    let revision = provider_revision(&service);
    let mut reconnect = service
        .runtime
        .plugin_login(PluginLoginTarget::Existing(person.clone()), &revision, 1)
        .await
        .unwrap();
    reconnect
        .authorize([(String::from("name"), String::from("person"))].into())
        .await
        .unwrap();
    reconnect
        .callback(Some(
            "https://app.invalid/done?state=valid&code=reconnected".into(),
        ))
        .await
        .unwrap();
    assert_eq!(read(), current);
    reconnect.commit().await.unwrap();
    let mut updated = current.clone();
    updated["example-local"]["access"] = json!("synthetic-saved");
    assert_eq!(read(), updated);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(s.path("plugin-auth.json.bak")).unwrap())
            .unwrap(),
        current
    );
    service.close().await;
    let service = Service::open(&s, token.clone()).await;
    assert_eq!(seat(&service, "example-local", "person").await, person);
    service.verify("reconnected", "saved-1").await;
    let revision = provider_revision(&service);
    service
        .runtime
        .plugin_sign_out(person.clone(), &revision)
        .await
        .unwrap();
    let after = read();
    assert!(after.get("example-local").is_none());
    for k in ["example-local#other", "example-peer", "unknown"] {
        assert_eq!(after[k], seeded[k]);
    }
    assert!(!s.path("logins.json").exists());
    assert!(!s.path("logins.json.bak").exists());
    service.close().await;
    let service = Service::open(&s, token).await;
    assert_eq!(seat(&service, "example-local", "other").await, other);
    assert_eq!(seat(&service, "example-peer", "peer").await, peer);
    assert!(
        service
            .list("magpie/accounts?provider=example-local", &service.token)
            .await
            .iter()
            .all(|row| row["id"] != person.id)
    );
    assert!(!service.ask("saved-1").await.status().is_success());
    let revision = provider_revision(&service);
    let mut delayed = service
        .runtime
        .plugin_login(new(), &revision, 2)
        .await
        .unwrap();
    delayed
        .api_key(
            [("email".into(), "delayed".into())].into(),
            "synthetic-other".into(),
        )
        .await
        .unwrap();
    let mut stopped = service
        .runtime
        .plugin_login(new(), &revision, 2)
        .await
        .unwrap();
    stopped
        .api_key(
            [("email".into(), "stopped".into())].into(),
            "synthetic-other".into(),
        )
        .await
        .unwrap();
    policy(&s, json!(true));
    assert!(delayed.commit().await.is_err());
    assert!(
        service
            .runtime
            .plugin_sign_out(other, &revision)
            .await
            .is_err()
    );
    service.close().await;
    policy(&s, json!(false));
    assert!(stopped.commit().await.is_err());
    assert_eq!(read(), after);
}
