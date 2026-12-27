use moepie_core::{
    accounts::{AccountKey, SavedLogin},
    clock::{SystemClock, Timestamp},
    gateway_settings::{GatewaySettings, Inputs},
    logins::{
        Connection, Error, Ticket, Warning,
        proxy::{Choice, Route},
    },
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_server::live::Runtime;
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json, value::to_raw_value};
use std::{fs, sync::Arc, time::Duration};

#[path = "support/tls_vendor.rs"]
mod tls_vendor;
#[tokio::test]
async fn both_hosts_keep_certificate_checks_beside_an_opted_out_provider() {
    use moepie_server::{
        management::login::{LoginInput, LoginMethod},
        signin::{Scope, SignIns},
    };
    use std::sync::atomic::Ordering::SeqCst;
    let tls = tls_vendor::Vendor::start().await;
    let (h, rt) = setup(TWO, |_| {});
    let mut relay = ProviderSettings::new("relay");
    relay.endpoints.chat = Some(tls.base.clone());
    relay.add_keys(&["fixture-key"], None).unwrap();
    relay.models.push("m".into());
    tls_vendor::opt_in(&mut relay);
    provider(&h).insert(relay).unwrap();
    rt.reload().unwrap();
    let mut adapter = flows::Vendor::fake().await;
    adapter.url = tls.base.clone();
    let sign = SignIns::new(rt.clone(), Arc::new(adapter).registry());
    let input = LoginInput {
        method: LoginMethod::Device,
        proxy: None,
    };
    let scope = Scope {
        session: "one".into(),
        target: key("a"),
    };
    assert!(matches!(
        sign.start(scope, revision(&rt), input).await,
        Err(Error::Network)
    ));
    let renew = renew::service(rt, format!("{}/token", tls.base), Duration::from_secs(10));
    let old = moepie_core::logins::Observed::new("alpha".into(), b"old").unwrap();
    assert!(matches!(
        renew.renew(key("a"), old).await,
        Err(Error::Network)
    ));
    assert!(tls.accepts.load(SeqCst) >= 2);
    assert_eq!(tls.requests.load(SeqCst), 0);
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    sign.shutdown().await;
    renew.shutdown().await;
    tls.finish().await;
}
#[path = "signin/cli.rs"]
mod cli;
#[path = "signin/flows.rs"]
mod flows;
#[path = "signin/renew.rs"]
mod renew;
#[test]
fn helper_program() {
    if let Some(role) = moepie_unit_tests::role() {
        renew::helper(&role);
    }
}
#[path = "signin/review.rs"]
mod review;
#[path = "signin/save.rs"]
mod save;
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
const TWO: &str = r#"[{"id":"a","agent":"pool","user":"Test","on":true,"auth":{"seat":"alpha","token":"old"},"extra":42},{"id":"b","agent":"pool","user":"Test · B","on":true,"auth":{"seat":"beta","token":"other"}}]"#;
fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: "pool".into(),
        id: id.into(),
    }
}
fn provider(h: &TestSandbox) -> ProviderFile {
    ProviderFile::open(&h.path("v2/providers.json")).unwrap()
}
fn setup(data: &str, configure: impl FnOnce(&mut ProviderSettings)) -> (TestSandbox, Arc<Runtime>) {
    let h = TestSandbox::new();
    Inputs::initialize(h.home(), GatewaySettings::default()).unwrap();
    let mut p = ProviderSettings::new("pool");
    p.account_only = true;
    p.models.push("m".into());
    configure(&mut p);
    provider(&h).insert(p).unwrap();
    fs::write(h.path("logins.json"), data).unwrap();
    let runtime = Arc::new(Runtime::open(h.home(), Arc::new(SystemClock)).unwrap());
    (h, runtime)
}
fn revision(rt: &Runtime) -> String {
    rt.pin()
        .generation
        .providers
        .get("pool")
        .unwrap()
        .revision()
}
fn seat(row: &SavedLogin) -> Result<String, Error> {
    let row: Value = serde_json::from_str(row.record.get()).map_err(|_| Error::Conflict)?;
    row["auth"]["seat"]
        .as_str()
        .map(str::to_owned)
        .ok_or(Error::Conflict)
}
fn connection(id: &str, user: &str) -> Connection {
    Connection {
        seat: id.into(),
        user: user.into(),
        fields: [(
            "auth".into(),
            to_raw_value(&json!({"seat":id,"token":"new"})).unwrap(),
        )]
        .into(),
    }
}
fn rows(h: &TestSandbox) -> Value {
    serde_json::from_slice(&fs::read(h.path("logins.json")).unwrap()).unwrap()
}
