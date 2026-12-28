pub mod groups;
#[path = "own/keys_page.rs"]
mod keys_page;
#[path = "own/ledger.rs"]
mod ledger;
#[path = "own/listed.rs"]
mod listed;
#[path = "own/ollama_cases.rs"]
mod ollama_cases;
#[path = "own/reference.rs"]
mod reference;
#[path = "own/second.rs"]
mod second;
#[path = "own/visibility.rs"]
mod visibility;
use axum::{body::to_bytes, http::Request, response::Response};
use moepie_core::{
    access::{Identity, KeyStore, NewKey},
    clock::{TimeZone, Timestamp},
    routes::groups::{Inputs, Snapshot},
};
use moepie_gateway::own::{
    self, Call, Time,
    models::{Account, Inventory},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
fn now() -> Timestamp {
    "2026-06-15T12:00:00Z".parse().unwrap()
}
fn time() -> Time<'static> {
    static UTC: TimeZone = TimeZone::UTC;
    Time {
        now: now(),
        zone: &UTC,
    }
}
fn request(path: &str) -> Request<&'static [u8]> {
    Request::builder()
        .uri(path)
        .header("host", "localhost")
        .body(&[][..])
        .unwrap()
}
fn post<'a>(path: &str, data: &'a [u8]) -> Request<&'a [u8]> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json; charset=utf-8")
        .body(data)
        .unwrap()
}
fn call<'a>(request: &'a Request<&'a [u8]>, who: Option<&'a Identity>) -> Call<'a> {
    Call {
        request,
        who,
        agent: "",
        local: true,
    }
}
fn id() -> Identity {
    let h = TestSandbox::new();
    let store = KeyStore::create(&h.path("keys.json")).unwrap();
    let c = store.add("Guest", NewKey::Generated).unwrap();
    store.check(c.secret(), now()).unwrap()
}
fn inventory<'a>(
    src: &'a Inputs,
    snap: &'a Snapshot,
    accounts: &'a [Account<'a>],
) -> Inventory<'a> {
    Inventory {
        catalog: &src.catalog,
        groups: snap,
        preferences: &src.preferences,
        accounts,
        plugin_providers: &[],
        extra: &[],
    }
}
async fn text(r: Response, status: u16) -> String {
    assert_eq!(r.status(), status);
    String::from_utf8(to_bytes(r.into_body(), 64 << 20).await.unwrap().to_vec()).unwrap()
}
async fn body(r: Response, status: u16) -> Value {
    serde_json::from_str(&text(r, status).await).unwrap()
}
#[tokio::test]
async fn local_and_shared_info() {
    let data = own::info::Info {
        version: "fixture",
        window: true,
        pid: 17,
        serves: "serve",
        apis: &["/v1/models"],
        models: 3,
    };
    let req = request("/v1");
    let mut c = call(&req, None);
    let v = body(own::info::get(c, &data), 200).await;
    assert_eq!(
        v,
        json!({"name":"magpie","version":"fixture","window":true,"pid":17,"serves":"serve","apis":["/v1/models"],"models":3})
    );
    c.local = false;
    assert_eq!(own::info::get(c, &data).status(), 403);
    let mut key = id();
    c.who = Some(&key);
    let r = body(own::info::get(c, &data), 200).await;
    assert!(r.get("pid").is_none() && r.get("serves").is_none());
    assert_eq!(r["models"], 3);
    key.browser = true;
    assert_eq!(own::info::get(call(&req, Some(&key)), &data).status(), 403);
    assert_eq!(
        body(
            own::info::get(call(&request("/api/hello"), None), &data),
            200
        )
        .await,
        json!({"name":"magpie","version":"fixture"})
    );
    let v = body(own::info::unknown(), 404).await;
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("/v1beta/interactions")
    );
}
