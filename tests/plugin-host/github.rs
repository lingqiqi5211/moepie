use super::*;
use axum::{extract::Request, http::StatusCode};
use moepie_core::plugins::store::{Store, market::github::Github};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{sync::Notify, time::timeout};

fn item(name: &str) -> Value {
    json!({"full_name":name,"owner":{"login":name.split('/').next().unwrap()},"pushed_at":"2020-01-01T00:00:00Z","default_branch":"main","license":{"spdx_id":"NOASSERTION"}})
}

#[tokio::test]
async fn search_reads_all_pages_and_selects_only_matching_packages_and_loadable_entries() {
    let s = TestSandbox::new();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let app=Router::new().fallback(move |req:Request|{
        let seen=seen.clone();
        async move {
            let path=req.uri().path();
            if path == "/api/search/repositories" {
                assert_eq!(req.headers()["authorization"], "Bearer fixture");
                let query=req.uri().query().unwrap();
                assert!(query.contains("topic%3Amagpie-plugin+archived%3Afalse+fork%3Afalse"));
                seen.fetch_add(1,Ordering::Relaxed);
                let mut rows;
                if query.ends_with("page=1") {
                    rows=vec![item("team/pub"),item("team/hooks"),item("magpie-community/plugins"),item("team/missing")];
                    rows.resize(100,json!({"full_name":"blocked/fork","fork":true}));
                } else {
                    rows=vec![item("Team/Pub"),item("team/different"),item("team/page"),json!({"full_name":"archived/a","archived":true}),item("../unsafe")];
                }
                return (StatusCode::OK,json!({"total_count":105,"items":rows}).to_string());
            }
            assert!(!req.headers().contains_key("authorization"));
            let data=match path {
                "/raw/team/pub/main/package.json" => json!({"name":"published","main":"dist.js","license":"MIT","magpie":{"icon":"data:image/png;base64,TA=="}}),
                "/npm/published/latest" => json!({"version":"2.0.0","repository":{"url":"git+https://github.com/Team/pub.git"},"exports":"dist.js"}),
                "/raw/team/hooks/main/package.json" => json!({"name":"hooks","magpie":{"hooks":"hooks.js"}}),
                "/raw/team/missing/main/package.json" => json!({"name":"missing","main":"absent.js"}),
                "/raw/team/different/main/package.json" => json!({"name":"different","version":"1","exports":{".":{"default":"no.js","bun":"./yes.js"}}}),
                "/npm/different/latest" => json!({"version":"9","repository":"other/different","main":"x.js"}),
                "/raw/team/page/main/package.json" => json!({"name":"page","magpie":{"page":{"file":"view.html"}}}),
                "/raw/team/hooks/main/hooks.js"|"/raw/team/page/main/view.html"|"/raw/team/different/main/yes.js" => json!(true),
                "/raw/team/pub/HEAD/readme.md" => return (StatusCode::OK,"text".into()),
                _=>return (StatusCode::NOT_FOUND,String::new()),
            };
            (StatusCode::OK,data.to_string())
        }
    });
    let (mut rt, server) = serve(&s, app).await;
    rt.set_github_token(Some("fixture"));
    let store = Arc::new(Store::new(rt));
    let github = Github::new(store.clone());
    let result = github.tagged(false).await;
    assert!(!result.incomplete);
    assert_eq!(
        result
            .repos
            .iter()
            .map(|r| r.spec.as_str())
            .collect::<Vec<_>>(),
        [
            "published",
            "github:team/hooks",
            "github:team/different",
            "github:team/page"
        ]
    );
    assert_eq!(result.repos[0].version, "2.0.0");
    assert_eq!(result.repos[0].license, "MIT");
    assert!(result.repos[0].icon.starts_with("data:image/"));
    assert_eq!(result.repos[1].kind, "hooks");
    assert_eq!(result.repos[2].version, "1");
    assert_eq!(result.repos[3].kind, "page");
    assert_eq!(github.tagged(true).await.repos.len(), 4);
    assert_eq!(
        Github::new(store.clone()).tagged(false).await.repos.len(),
        4
    );
    assert_eq!(count.load(Ordering::Relaxed), 2);
    assert_eq!(
        store.readme("github:team/pub").await.unwrap().readme,
        "text"
    );
    server.abort();
}

#[tokio::test]
async fn delayed_read_survives_the_page_deadline_and_retry_joins_it() {
    let s = TestSandbox::new();
    let count = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Notify::new());
    let (seen, hold) = (count.clone(), gate.clone());
    let app = Router::new().fallback(move |req: Request| {
        let (seen, hold) = (seen.clone(), hold.clone());
        async move {
            match req.uri().path() {
                "/api/search/repositories" => (
                    StatusCode::OK,
                    json!({"items":[item("team/late")]}).to_string(),
                ),
                "/raw/team/late/main/package.json" => {
                    seen.fetch_add(1, Ordering::Relaxed);
                    hold.notified().await;
                    (
                        StatusCode::OK,
                        json!({"name":"late","main":"index.js"}).to_string(),
                    )
                }
                "/raw/team/late/main/index.js" => (StatusCode::OK, "true".into()),
                _ => (StatusCode::NOT_FOUND, String::new()),
            }
        }
    });
    let (rt, server) = serve(&s, app).await;
    let github = Github::new(Arc::new(Store::new(rt)));
    let first = timeout(Duration::from_secs(12), github.tagged(false))
        .await
        .unwrap();
    assert!(first.incomplete && first.failure.is_some());
    assert_eq!(first.missing, 1);
    assert_eq!(github.tagged(false).await.missing, 1);
    gate.notify_one();
    let next = timeout(Duration::from_secs(4), github.tagged(true))
        .await
        .unwrap();
    assert!(!next.incomplete);
    assert_eq!(next.repos[0].spec, "github:team/late");
    assert_eq!(count.load(Ordering::Relaxed), 1);
    server.abort();
}
