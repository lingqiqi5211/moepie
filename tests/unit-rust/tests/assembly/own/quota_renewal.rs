use super::*;
use axum::{
    Json, Router,
    routing::{get, post},
};
use moepie_core::outage::{self, By, Reason, Reply, Target};
use moepie_unit_tests::ManualClock;
use std::sync::{
    RwLock,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy, Debug)]
enum ReadBy {
    Manual,
    Live,
    Route,
}
#[derive(Clone, Copy, Debug)]
enum Cycle {
    Elapsed,
    Earlier,
    Same,
    Different,
    Low,
    Ordered,
    Shorter,
}

fn refusal(key: &str, at: Timestamp, timed: bool) -> outage::Rest {
    let mut headers = reqwest::header::HeaderMap::new();
    if timed {
        headers.insert("retry-after", "7200".parse().unwrap());
    }
    let target = Target {
        key,
        allowance_id: key,
        model: "m",
        ..Default::default()
    };
    let reply = Reply {
        status: 429,
        headers: &headers,
        body: b"quota exceeded",
        now: at,
    };
    let rest = outage::classify(target, reply, &Default::default(), &Default::default())
        .unwrap()
        .rest
        .unwrap();
    assert_eq!(rest.reason, Reason::Quota);
    assert_eq!(rest.user, key);
    if timed {
        assert_eq!(rest.by, By::RetryAfter);
    }
    rest
}

async fn renew(via: ReadBy, cycle: Cycle, account: bool) -> bool {
    let up = socket().await;
    let addr = up.local_addr().unwrap();
    let clock = Arc::new(ManualClock::at("2030-02-03T00:00:00Z"));
    let t0 = clock.now();
    let reset = t0.checked_add(Duration::from_secs(180)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route("/samples/{kind}/{id}", get(move || {
        let first = count.fetch_add(1, Ordering::SeqCst) == 0;
        let name = if !first && matches!(cycle, Cycle::Different) { "weekly" } else { "5 hours" };
        let until = match (first, cycle) {
            (false, Cycle::Elapsed) => None,
            (false, Cycle::Earlier | Cycle::Low | Cycle::Different | Cycle::Ordered) => Some(reset.checked_add(Duration::from_secs(3600)).unwrap()),
            _ => Some(reset),
        };
        let used = if first {
            match cycle { Cycle::Low => 97., Cycle::Earlier | Cycle::Ordered => 98., _ => 100. }
        } else { 0. };
        async move { Json(json!({"kind": if account {"plan"} else {"balance"},
            "windows":[{"name":name,"used":used,"resetsAt":until.map(|t|t.to_string())}]})) }
    })).route(CHAT, post(|| async {
        Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ready"},"finish_reason":"stop"}]}))
    }));
    let vendor = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let mut p = ProviderSettings::new("meter");
    p.endpoints.chat = Some(format!("http://{addr}/v1"));
    p.models.push("m".into());
    p.add_key("synthetic-renewal-key", None).unwrap();
    let set = |s: &str| serde_json::value::to_raw_value(s).unwrap();
    if account {
        p.endpoints.anthropic = Some("https://ark.cn-beijing.volces.com/api/coding/v3".into());
        p.accounts
            .insert("accessKeyID".into(), set("fixture-access"));
        p.accounts
            .insert("secretAccessKey".into(), set("fixture-secret"));
    } else {
        p.accounts
            .insert("balanceURL".into(), set(&format!("http://{addr}/v1/usage")));
    }
    if matches!(cycle, Cycle::Ordered) {
        p.routing.insert("routing".into(), set("order"));
    }
    let route = format!("meter#{}", p.keys[0].id);
    let active = Arc::new(RwLock::new(wire_reader::frame(p, 1)));
    let (gateway, task, g) = wire_reader::observed_gateway(clock.clone(), active, addr).await;
    let http = client();
    let live = format!("http://{gateway}/v1/magpie/quotas");
    let old = reply(http.get(&live), 200).await;
    assert_eq!(old["data"].as_array().unwrap().len(), 1, "{old}");
    let rest = refusal(&route, t0, !matches!(cycle, Cycle::Shorter));
    g.services().with(|table, _| table.record(rest, t0));
    let dt = match cycle {
        Cycle::Elapsed => 240,
        Cycle::Shorter => 1,
        _ => 65,
    };
    clock.advance(Duration::from_secs(dt).try_into().unwrap());
    let now = clock.now();
    assert!(
        g.services()
            .with(|table, _| table.get(&route, now).is_some())
    );
    let chat = || {
        http.post(format!("http://{gateway}{CHAT}"))
            .json(&json!({"model":"meter/m","messages":[{"role":"user","content":"hello"}]}))
    };
    match via {
        ReadBy::Manual => {
            reply(http.post(format!("{live}/refresh?provider=meter")), 200).await;
        }
        ReadBy::Live => {
            reply(http.get(&live), 200).await;
        }
        ReadBy::Route => {
            let _ = chat().send().await.unwrap();
        }
    }
    let finished = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if g.services()
                .quotas
                .cards(now)
                .iter()
                .any(|(_, card)| card.read_at == Some(now))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let lifted = g
        .services()
        .with(|table, _| table.lifted().contains_key(&route));
    let next = if lifted {
        Some(chat().send().await.unwrap().status())
    } else {
        None
    };
    task.abort();
    vendor.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(vendor.await.unwrap_err().is_cancelled());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "{via:?} {cycle:?} account={account}"
    );
    finished.expect("second reading must actually be committed");
    if let Some(status) = next {
        assert_eq!(status, 200);
    }
    lifted
}

#[tokio::test]
async fn f1b_renewal_background_keeps_full_window_until_next_success() {
    assert!(renew(ReadBy::Route, Cycle::Elapsed, false).await);
}

#[tokio::test]
async fn f1b_renewal_explicit_refresh_accepts_an_elapsed_window_without_new_reset() {
    assert!(renew(ReadBy::Manual, Cycle::Elapsed, false).await);
}

#[tokio::test]
async fn f1b_renewal_live_notices_a_new_cycle_and_respects_routing_share() {
    assert!(renew(ReadBy::Live, Cycle::Earlier, false).await);
    for cycle in [Cycle::Same, Cycle::Different, Cycle::Low, Cycle::Ordered] {
        assert!(!renew(ReadBy::Live, cycle, false).await, "{cycle:?}");
    }
}

#[tokio::test]
async fn f1b_renewal_manual_shorter_wait_only_releases_local_backoff() {
    assert!(renew(ReadBy::Manual, Cycle::Shorter, false).await);
    assert!(!renew(ReadBy::Manual, Cycle::Same, false).await);
}

#[tokio::test]
async fn f1b_renewal_cloud_refresh_lifts_the_owning_key() {
    assert!(renew(ReadBy::Manual, Cycle::Elapsed, true).await);
}

#[tokio::test]
async fn f1b_renewal_cloud_route_lifts_the_owning_key() {
    assert!(renew(ReadBy::Route, Cycle::Elapsed, true).await);
}
