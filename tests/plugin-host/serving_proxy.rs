use super::*;
use axum::{
    Json,
    extract::State,
    http::Uri,
    response::{IntoResponse, Response},
};
use moepie_core::gateway_settings::GatewayFile;
use std::sync::Mutex;
use tokio::sync::Notify;

struct Requests {
    name: &'static str,
    hold_listing: bool,
    paths: Mutex<Vec<String>>,
    listing: Notify,
    release: Notify,
}

async fn relay(State(state): State<Arc<Requests>>, uri: Uri) -> Response {
    let path = uri.path();
    state.paths.lock().unwrap().push(path.to_owned());
    if path == "/list" {
        state.listing.notify_one();
        if state.hold_listing {
            state.release.notified().await;
        }
    }
    if path == "/chat/completions" {
        return Json(json!({
            "id":"response","object":"chat.completion","created":1,"model":state.name,
            "choices":[{"index":0,"message":{"role":"assistant","content":state.name},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
        })).into_response();
    }
    state.name.into_response()
}

struct Relay {
    url: String,
    state: Arc<Requests>,
    job: JoinHandle<std::io::Result<()>>,
}

impl Relay {
    async fn start(name: &'static str, hold_listing: bool) -> Self {
        let state = Arc::new(Requests {
            name,
            hold_listing,
            paths: Mutex::default(),
            listing: Notify::new(),
            release: Notify::new(),
        });
        let (url, job) = listen(Router::new().fallback(relay).with_state(state.clone())).await;
        Self { url, state, job }
    }

    fn saw(&self, path: &str) -> bool {
        self.state.paths.lock().unwrap().iter().any(|p| p == path)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.job.abort();
    }
}

#[tokio::test]
async fn first_plugin_listing_uses_each_seat_route_and_discards_an_old_proxy_answer() {
    let sandbox = TestSandbox::new();
    let direct = Relay::start("incorrect-direct", false).await;
    // No host name to resolve. Accidental direct traffic can only hit the
    // fixture listener or fail locally, including on the unpatched version.
    let origin = direct.url.replace("127.0.0.1", "0.0.0.0");
    let account = Relay::start("account-route", false).await;
    let provider = Relay::start("provider-route", false).await;
    let old = Relay::start("old-global-route", true).await;
    let global = Relay::start("new-global-route", false).await;
    let plugin = r#"
        const origin = 'FIXTURE_ORIGIN';
        const via = path => fetch(origin + path).then(r => r.text());
        export default () => ({
          provider: { id: 'example-local', async models() { return { [await via('/list')]: {} }; } },
          auth: { provider: 'example-local', methods: [{type:'oauth',async authorize() {
            if (await via('/authorize') !== 'provider-route') throw Error('unexpected authorization route');
            return {method:'auto',async callback() {
              if (await via('/callback') !== 'provider-route') throw Error('unexpected callback route');
              return {type:'success',accountId:'third',refresh:'synthetic-third'};
            }};
          }}], async refresh() {
            if (await via('/refresh') !== 'account-route') throw Error('unexpected renewal route');
            return {type:'success',accountId:'alpha',access:'synthetic-updated',refresh:'synthetic-alpha',expires:Date.now()+3600000};
          }, loader() { return {baseURL:origin}; } },
        });
    "#.replace("FIXTURE_ORIGIN", &origin);
    fs::write(sandbox.path("fixture.ts"), plugin).unwrap();
    install(&sandbox, 1, false);
    fs::write(sandbox.path("plugin-auth.json"), json!({
        "example-local": {"type":"oauth","accountId":"alpha","access":"synthetic-expired","refresh":"synthetic-alpha","expires":1},
        "example-local#beta": {"type":"api","accountId":"beta","key":"synthetic-beta"}
    }).to_string()).unwrap();
    Inputs::initialize(
        sandbox.home(),
        GatewaySettings {
            proxy: old.url.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut channel = ProviderSettings::new("example-local");
    channel.account_only = true;
    channel.proxy = Some(provider.url.clone());
    channel.accounts = serde_json::from_value(json!({
        "accountProxies": {"alpha":account.url},
        "accountProxySources": {"beta":"global"}
    }))
    .unwrap();
    ProviderFile::open(&sandbox.path("v2/providers.json"))
        .unwrap()
        .insert(channel)
        .unwrap();
    let keys = KeyStore::create(&sandbox.path("v2").join(access::FILE_NAME)).unwrap();
    let key = keys.add("client", NewKey::Generated).unwrap();
    let service = Service::open(&sandbox, key.secret().to_owned()).await;
    for relay in [&account, &old] {
        timeout(Duration::from_secs(15), relay.state.listing.notified())
            .await
            .expect("cold listing did not reach the selected fake proxy");
    }

    let file = GatewayFile::open(sandbox.home()).unwrap();
    let saved = file.snapshot();
    let mut settings = saved.settings.clone();
    settings.proxy.clone_from(&global.url);
    file.replace(&saved.revision(), settings).unwrap();
    service.runtime.reload().unwrap();
    timeout(Duration::from_secs(15), global.state.listing.notified())
        .await
        .unwrap();
    old.state.release.notify_one();

    timeout(Duration::from_secs(15), async {
        loop {
            let rows = service.list("models", &service.token).await;
            assert!(
                !rows
                    .iter()
                    .any(|m| m["id"] == "example-local/old-global-route")
            );
            if [
                "example-local/account-route",
                "example-local/new-global-route",
            ]
            .iter()
            .all(|model| rows.iter().any(|row| row["id"] == *model))
            {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    for expected in ["account-route", "new-global-route"] {
        let reply = service.ask(expected).await;
        assert_eq!(reply.status(), 200);
        let body: Value = reply.json().await.unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], expected);
    }
    let mut login = service
        .runtime
        .plugin_login(
            PluginLoginTarget::New("example-local".into()),
            &provider_revision(&service),
            0,
        )
        .await
        .unwrap();
    login.authorize(Default::default()).await.unwrap();
    login.callback(None).await.unwrap();
    login.commit().await.unwrap();
    assert!(account.saw("/refresh") && account.saw("/chat/completions"));
    assert!(global.saw("/chat/completions"));
    assert!(provider.saw("/authorize") && provider.saw("/callback"));
    assert!(direct.state.paths.lock().unwrap().is_empty());
    service.close().await;
}

async fn wait_for_fixture_model(service: &Service, stage: &str) {
    let model = format!("example-local/{stage}");
    timeout(Duration::from_secs(15), async {
        loop {
            if service
                .list("models", &service.token)
                .await
                .iter()
                .any(|r| r["id"] == model)
            {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing fixture model {model}"));
}

#[tokio::test]
async fn relisting_the_same_bun_preserves_a_login_but_host_and_proxy_changes_reject_it() {
    let sandbox = TestSandbox::new();
    fs::write(
        sandbox.path("fixture.ts"),
        r#"
        import {readFileSync} from 'node:fs';
        export default () => ({ auth: {provider:'example-local',methods:[{type:'api'}]},
          provider:{id:'example-local',models(){return {[readFileSync('phase','utf8')]:{}};}} });
    "#,
    )
    .unwrap();
    fs::write(sandbox.path("phase"), "initial").unwrap();
    let auth = sandbox.path("plugin-auth.json");
    let mut stored =
        json!({"example-local":{"type":"api","key":"synthetic-first","accountId":"seed"}});
    write_atomic(&auth, stored.to_string().as_bytes(), Access::Private).unwrap();
    install(&sandbox, 1, false);
    let service = Service::start(&sandbox).await;
    wait_for_fixture_model(&service, "initial").await;
    let new = || PluginLoginTarget::New("example-local".into());
    let revision = provider_revision(&service);
    let mut same = service
        .runtime
        .plugin_login(new(), &revision, 0)
        .await
        .unwrap();

    fs::write(sandbox.path("phase"), "relisted").unwrap();
    stored["unrelated"] = json!({"untouched":true});
    write_atomic(&auth, stored.to_string().as_bytes(), Access::Private).unwrap();
    wait_for_fixture_model(&service, "relisted").await;
    same.api_key(
        [(String::from("email"), String::from("relisted-seat"))].into(),
        "synthetic-second".into(),
    )
    .await
    .expect("an ordinary relist must preserve a pending login in the same Bun session");
    same.commit().await.unwrap();
    seat(&service, "example-local", "relisted-seat").await;
    let snapshot = fs::read(&auth).unwrap();

    let mut old = service
        .runtime
        .plugin_login(new(), &revision, 0)
        .await
        .unwrap();
    old.api_key(Default::default(), "synthetic-old-session".into())
        .await
        .unwrap();
    fs::write(sandbox.path("phase"), "reloaded").unwrap();
    install(&sandbox, 2, false);
    wait_for_fixture_model(&service, "reloaded").await;
    assert!(old.commit().await.is_err());
    assert_eq!(fs::read(&auth).unwrap(), snapshot);

    let mut moved = service
        .runtime
        .plugin_login(new(), &revision, 0)
        .await
        .unwrap();
    moved
        .api_key(Default::default(), "synthetic-old-route".into())
        .await
        .unwrap();
    ProviderFile::open(&sandbox.path("v2/providers.json"))
        .unwrap()
        .update("example-local", &revision, |p| {
            p.proxy = Some("direct".into());
            Ok(())
        })
        .unwrap();
    assert!(moved.commit().await.is_err());
    assert_eq!(fs::read(&auth).unwrap(), snapshot);
    service.close().await;
}
