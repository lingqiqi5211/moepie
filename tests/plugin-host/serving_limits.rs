use super::*;
use std::collections::BTreeSet;

async fn wait_for_model(service: &Service, name: &str) {
    let id = format!("example-local/{name}");
    timeout(Duration::from_secs(15), async {
        loop {
            if service
                .list("models", &service.token)
                .await
                .iter()
                .any(|row| row["id"] == id)
            {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing model {id}"));
}

async fn used(service: &Service, model: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    for _ in 0..3 {
        let reply = service.ask(model).await;
        assert_eq!(reply.status(), 200);
        let body: Value = reply.json().await.unwrap();
        seen.insert(
            body["choices"][0]["message"]["content"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    seen
}

fn set_limit(sandbox: &TestSandbox, service: &Service, limit: Option<usize>) {
    ProviderFile::open(&sandbox.path("v2/providers.json"))
        .unwrap()
        .update("example-local", &provider_revision(service), |p| {
            p.routing.remove("maxAccounts");
            if let Some(value) = limit {
                p.routing.insert(
                    "maxAccounts".into(),
                    serde_json::value::to_raw_value(&value).unwrap(),
                );
            }
            Ok(())
        })
        .unwrap();
    service.runtime.reload().unwrap();
}

#[tokio::test]
async fn plugin_account_limit_defers_to_explicit_settings_and_follows_host_reload() {
    let sandbox = TestSandbox::new();
    fs::write(sandbox.path("fixture.ts"), r#"
        export default (_, {version}) => ({
          provider: {id:'example-local', models(){ return {['shared-'+version]:{}}; }},
          auth: {provider:'example-local', methods:[{type:'api'}], maxAccounts:version === 1 ? 1 : 0,
            loader(get) {
              return {baseURL:'https://fixture.invalid', async fetch() {
                const auth = await get();
                return Response.json({choices:[{index:0,message:{role:'assistant',content:auth.accountId},finish_reason:'stop'}]});
              }};
            }
          },
        });
    "#).unwrap();
    fs::write(
        sandbox.path("package.json"),
        r#"{"name":"synthetic-limit","magpie":{"maxAccounts":2}}"#,
    )
    .unwrap();
    fs::write(
        sandbox.path("plugin-auth.json"),
        json!({
            "example-local":{"type":"api","accountId":"alpha","key":"synthetic-alpha"},
            "example-local#beta":{"type":"api","accountId":"beta","key":"synthetic-beta"}
        })
        .to_string(),
    )
    .unwrap();
    install(&sandbox, 1, false);
    Inputs::initialize(
        sandbox.home(),
        GatewaySettings {
            proxy: "direct".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut provider = ProviderSettings::new("example-local");
    provider.account_only = true;
    provider.routing = serde_json::from_value(json!({"routing":"rotate"})).unwrap();
    ProviderFile::open(&sandbox.path("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    let keys = KeyStore::create(&sandbox.path("v2").join(access::FILE_NAME)).unwrap();
    let key = keys.add("client", NewKey::Generated).unwrap();
    let service = Service::open(&sandbox, key.secret().to_owned()).await;
    wait_for_model(&service, "shared-1").await;
    let alpha = BTreeSet::from(["alpha".to_owned()]);
    let both = BTreeSet::from(["alpha".to_owned(), "beta".to_owned()]);
    assert_eq!(
        used(&service, "shared-1").await,
        alpha,
        "positive plugin hook wins over its manifest"
    );
    set_limit(&sandbox, &service, Some(0));
    assert_eq!(
        used(&service, "shared-1").await,
        both,
        "explicit unlimited overrides the plugin"
    );
    set_limit(&sandbox, &service, Some(2));
    assert_eq!(
        used(&service, "shared-1").await,
        both,
        "user limit may exceed the plugin suggestion"
    );
    set_limit(&sandbox, &service, None);
    assert_eq!(
        used(&service, "shared-1").await,
        alpha,
        "clearing the user setting restores the plugin default"
    );
    install(&sandbox, 2, false);
    wait_for_model(&service, "shared-2").await;
    assert_eq!(
        used(&service, "shared-2").await,
        both,
        "the reloaded hook's zero falls back to the package manifest"
    );
    set_limit(&sandbox, &service, Some(1));
    assert_eq!(
        used(&service, "shared-2").await,
        alpha,
        "user limit may narrow the plugin suggestion"
    );
    service.close().await;
}
