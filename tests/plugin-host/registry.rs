use super::*;
use axum::{extract::Request, http::StatusCode, response::IntoResponse};
use tokio::net::TcpListener;

async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    (listener, format!("http://{addr}"))
}

fn fixture(s: &TestSandbox, base: String) -> Store {
    let mut env = env(s);
    env.vars
        .push(("MAGPIE_BUN".into(), path().into_os_string()));
    let mut rt = Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
    rt.sources.dist.clear();
    rt.sources.npm = base.clone();
    rt.sources.release.clear();
    let mut store = Store::new(rt);
    store.registry = Some(base);
    fs::create_dir_all(s.path("data/plugins")).unwrap();
    store
}

#[tokio::test]
async fn scoped_install_keeps_public_dependencies_and_credentials_separate() {
    let s = TestSandbox::new();
    let (public, base) = listen().await;
    let (private, scope) = listen().await;
    let store = fixture(&s, base.clone());
    fs::write(
        s.path("data/plugins/.npmrc"),
        format!(
            "@corp:registry={scope}/\n{}/:_authToken=fixture-only\n",
            &scope[5..]
        ),
    )
    .unwrap();
    let requests = Arc::new(Mutex::new(vec![]));
    let mut servers = vec![];
    for (listener, url, name, deps) in [
        (public, base, "public-dep", json!({})),
        (
            private,
            scope,
            "@corp/plugin",
            json!({"public-dep":"1.0.0"}),
        ),
    ] {
        let seen = requests.clone();
        let app = Router::new().fallback(move |req:Request| {
            let uri = req.uri().path().to_lowercase().replace("%2f","/");
            let auth = req.headers().get("authorization");
            seen.lock().unwrap().push((name,uri.clone(),auth.is_some(),auth.is_some_and(|v| v=="Bearer fixture-only")));
            let doc = json!({"name":name,"dist-tags":{"latest":"1.0.0"},"versions":{"1.0.0":{"name":name,"version":"1.0.0","dependencies":deps,"dist":{"tarball":format!("{url}/fixture.tgz")}}}});
            let deps = deps.clone();
            async move {
                if uri == format!("/{name}") { Json(doc).into_response() }
                else if uri == format!("/{name}/latest") { Json(json!({"version":"2.0.0"})).into_response() }
                else if uri == "/fixture.tgz" { tar_with(name,"1.0.0",deps).into_response() }
                else { StatusCode::NOT_FOUND.into_response() }
            }
        });
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    let installed = store.add_exact("@corp/plugin").await;
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let updates = store.check_updates(now, true).await.unwrap();
    for server in servers {
        server.abort();
        let _ = server.await;
    }
    let seen = requests.lock().unwrap();
    assert!(installed.is_ok(), "requests: {seen:?}");
    assert!(
        seen.iter().all(|(name, uri, auth, _)| match *name {
            "public-dep" => !auth && matches!(uri.as_str(), "/public-dep" | "/fixture.tgz"),
            _ => matches!(
                uri.as_str(),
                "/@corp/plugin" | "/@corp/plugin/latest" | "/fixture.tgz"
            ),
        }),
        "{seen:?}"
    );
    for path in ["/@corp/plugin", "/@corp/plugin/latest"] {
        assert!(
            seen.iter().any(|(_, uri, _, ok)| uri == path && *ok),
            "{seen:?}"
        );
    }
    assert_eq!(updates.waiting[0].latest, "2.0.0");
    for name in ["public-dep", "@corp/plugin"] {
        assert_eq!(store.installed(name).as_deref(), Some("1.0.0"));
    }
}

const NAME: &str = "@magpie-community/opencode-factory-auth";
#[tokio::test]
async fn minimum_release_age_blocks_dist() {
    let s = TestSandbox::new();
    let (listener, base) = listen().await;
    let mut store = fixture(&s, base.clone());
    store.runtime.sources.dist = format!("{base}/dist");
    fs::write(
        s.path("data/plugins/bunfig.toml"),
        "[install]\nminimumReleaseAge = 172800\n",
    )
    .unwrap();
    let now = jiff::Timestamp::now().to_string();
    let doc = json!({"name":NAME,"dist-tags":{"latest":"1.0.0"},"time":{"1.0.0":now},"versions":{"1.0.0":{"name":NAME,"version":"1.0.0","dist":{"tarball":format!("{base}/fixture.tgz")}}}});
    let hit = Arc::new(Mutex::new(false));
    let flag = hit.clone();
    let app = Router::new().fallback(move |req: Request| {
        let uri = req.uri().path().to_lowercase().replace("%2f", "/");
        let doc = doc.clone();
        let flag = flag.clone();
        async move {
            if uri == format!("/{NAME}") {
                Json(doc).into_response()
            } else if uri == "/fixture.tgz" {
                tar(NAME, "1.0.0").into_response()
            } else {
                *flag.lock().unwrap() = true;
                StatusCode::NOT_FOUND.into_response()
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let error = store
        .add_exact(&format!("{NAME}@1.0.0"))
        .await
        .err()
        .unwrap()
        .to_string();
    server.abort();
    let _ = server.await;
    assert!(!*hit.lock().unwrap(), "{error}");
    assert!(error.contains("minimum-release-age"), "{error}");
    assert!(store.installed(NAME).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn classify_before_redaction_and_line_limits() {
    use std::os::unix::fs::PermissionsExt;
    let s = TestSandbox::new();
    let (listener, base) = listen().await;
    let mut store = fixture(&s, base.clone());
    store.runtime.sources.dist = base;
    let exe = s.path("bun-error");
    fs::write(&exe, r#"#!/bin/sh
printf 'auth: private-one\nerror: "@magpie-community/opencode-factory-auth" blocked by minimum-\033[31mrelease\033[0m-age: 172800 seconds\n' >&2
printf '1\n2\n3\n4\n5\n6\n7\nauth: private-two\n' >&2
exit 1
"#).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    store
        .runtime
        .env
        .vars
        .push(("MAGPIE_BUN".into(), exe.into_os_string()));
    let hit = Arc::new(Mutex::new(false));
    let flag = hit.clone();
    let app = Router::new().fallback(move || {
        let flag = flag.clone();
        async move {
            *flag.lock().unwrap() = true;
            StatusCode::NOT_FOUND
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let error = store.add_exact(NAME).await.err().unwrap().to_string();
    assert!(!*hit.lock().unwrap());
    server.abort();
    let _ = server.await;
    assert!(error.contains("minimum-release-age"));
    assert!(!error.contains("private-") && !error.contains('\x1b'));
}

#[test]
fn auth_package_is_not_an_auth_field() {
    for prefix in [
        "@magpie-community/opencode-factory-auth: ",
        "error: \"opencode-zed-auth\" ",
    ] {
        let out = diagnostic(&format!("{prefix}bad module auth: private-value"));
        assert!(out.contains("bad module"));
        assert!(!out.contains("private-value"));
    }
    for field in [
        "auth: private-value",
        "x-auth: private-value",
        r#"{"auth":"private-value"}"#,
    ] {
        assert!(!diagnostic(field).contains("private-value"));
    }
}
