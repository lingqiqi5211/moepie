#[path = "../../plugin-host/download_settings.rs"]
mod download_settings;
#[path = "../../plugin-host/github.rs"]
mod github;
#[path = "../../plugin-host/github_token.rs"]
mod github_token;
#[path = "../../plugin-host/market.rs"]
mod market;
#[path = "../../plugin-host/market_npm.rs"]
mod market_npm;

use axum::Router;
use moepie_core::plugins::{bun::Runtime, environment::Environment};
use moepie_unit_tests::TestSandbox;
use std::time::Duration;
use tokio::task::JoinHandle;

async fn serve(s: &TestSandbox, app: Router) -> (Runtime, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rt = Runtime::new(
        Environment {
            root: s.path("data"),
            cache: s.path("cache"),
            vars: s.environment(),
        },
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    );
    rt.sources.market = format!("http://{addr}/list");
    rt.sources.market_mirror = format!("http://{addr}/mirror");
    rt.sources.npm = format!("http://{addr}/npm");
    rt.sources.npm_mirror = format!("http://{addr}/npm-mirror");
    rt.sources.npm_downloads = format!("http://{addr}/counts");
    rt.sources.dist = format!("http://{addr}/dist");
    rt.sources.github_api = format!("http://{addr}/api");
    rt.sources.github_raw = format!("http://{addr}/raw");
    rt.sources.release.clear();
    (Runtime::with_sources(rt.env, rt.client, rt.sources), task)
}
