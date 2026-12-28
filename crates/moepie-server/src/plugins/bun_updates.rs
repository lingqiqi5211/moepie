//! The managed Bun release feed has its own cadence and leaves a busy
//! generation running on its existing executable.
use moepie_core::{clock::Clock, plugins::store::Store};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

const FIRST: Duration = Duration::from_secs(2 * 60);
const EVERY: Duration = Duration::from_secs(6 * 3600);
const BUDGET: Duration = Duration::from_secs(10 * 60);

fn eligible(store: &Store) -> bool {
    store.runtime.upgrade_eligible() && store.read().is_ok_and(|list| !list.plugins.is_empty())
}

pub(super) async fn run(store: Arc<Store>, clock: Arc<dyn Clock>, reload: mpsc::Sender<()>) {
    let mut delay = FIRST;
    loop {
        sleep(delay).await;
        let eligible = {
            let store = store.clone();
            tokio::task::spawn_blocking(move || eligible(&store))
                .await
                .unwrap_or(false)
        };
        if eligible {
            match timeout(BUDGET, store.runtime.check_upgrade(clock.now())).await {
                Ok(Ok(Some(_))) => {
                    let _ = reload.try_send(());
                }
                Ok(Ok(None)) => {}
                Ok(Err(_)) => eprintln!("gateway: could not check the managed Bun release"),
                Err(_) => eprintln!("gateway: managed Bun release check timed out"),
            }
        }
        delay = EVERY;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::get};
    use moepie_core::{
        clock::SystemClock,
        plugins::{bun, environment::Environment, store::Entry},
    };
    use serde_json::json;
    use std::fs;
    use tokio::time::{Instant, advance, pause, resume};

    #[tokio::test(start_paused = true)]
    async fn release_feed_waits_two_minutes_then_six_hours_and_requires_managed_bun() {
        let temp = tempfile::tempdir().unwrap();
        let env = Environment {
            root: temp.path().join("data"),
            cache: temp.path().join("cache"),
            vars: vec![],
        };
        let mut runtime =
            bun::Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
        let (reports, mut asked) = mpsc::unbounded_channel();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(!matches!(addr.port(), 3425 | 3430));
        runtime.sources.github_api = format!("http://{addr}");
        let app = Router::new().route("/repos/oven-sh/bun/releases/latest", get(move || {
            let reports = reports.clone();
            async move {
                reports.send(Instant::now()).unwrap();
                Json(json!({"tag_name":format!("bun-v{}", bun::VERSION),"published_at":"2025-01-01T00:00:00Z","draft":false,"prerelease":false}))
            }
        }));
        let feed = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let exe = runtime.root().join(bun::VERSION).join(bun::EXE);
        let mut store = Store::new(runtime);
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "synthetic executable marker").unwrap();
        assert!(!eligible(&store));
        fs::remove_file(&exe).unwrap();
        store
            .change(|list| {
                list.plugins.push(Entry {
                    spec: "fixture-package".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        assert!(!eligible(&store));
        fs::write(&exe, "synthetic executable marker").unwrap();
        store
            .runtime
            .env
            .vars
            .push(("MAGPIE_BUN".into(), "synthetic-path".into()));
        assert!(!eligible(&store));
        store.runtime.env.vars.clear();
        assert!(eligible(&store));

        let (reload, mut restarted) = mpsc::channel(1);
        let start = Instant::now();
        let store = Arc::new(store);
        let task = tokio::spawn(run(store.clone(), Arc::new(SystemClock), reload));
        tokio::task::yield_now().await;
        advance(Duration::from_secs(119)).await;
        assert!(asked.try_recv().is_err());
        advance(Duration::from_secs(1)).await;
        resume();
        let first = timeout(Duration::from_secs(5), asked.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(first - start >= Duration::from_secs(120));
        timeout(Duration::from_secs(5), async {
            while !store.runtime.root().join("state.json").is_file() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(restarted.try_recv().is_err());

        pause();
        advance(Duration::from_secs(6 * 3600 - 1)).await;
        assert!(asked.try_recv().is_err());
        advance(Duration::from_secs(2)).await;
        resume();
        let second = timeout(Duration::from_secs(5), asked.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(second - first >= Duration::from_secs(6 * 3600));
        task.abort();
        feed.abort();
        let _ = task.await;
        let _ = feed.await;
    }
}
