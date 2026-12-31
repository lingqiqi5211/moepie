use super::{
    wallet_modes::{FIRST, OTHER, SECOND, provider},
    wire_reader, *,
};
use axum::{Json, Router, extract::Path, routing::get};
use moepie_unit_tests::ManualClock;
use std::sync::{
    Mutex, RwLock,
    atomic::{AtomicUsize, Ordering},
};

fn assert_wallet_groups(response: &Value) {
    let rows = response["data"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for user in ["Primary", "Member", "Flat"] {
        let card = |kind: &str| {
            rows.iter()
                .find(|row| row["user"] == user && row["kind"] == kind)
                .unwrap_or_else(|| panic!("missing {kind} card for {user}"))
        };
        let balance = card("balance");
        if user == "Flat" {
            assert!(balance.get("sharedBalance").is_none());
        } else {
            assert_eq!(balance["sharedBalance"], "Primary");
        }
        assert!(
            card("plan").get("sharedBalance").is_none(),
            "{user}'s plan must stay separate from its shared wallet"
        );
    }
}

#[tokio::test]
async fn f1b_shared_wallet_refresh_keeps_direct_plan_and_limits_members_to_balance() {
    let upstream = socket().await;
    let address = upstream.local_addr().unwrap();
    let home = shared();
    provider(&home, "wallet", address, &[SECOND, FIRST, OTHER]);
    let file = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
    let revision = file.snapshot().get("wallet").unwrap().revision();
    let saved = file
        .update("wallet", &revision, |p| {
            p.endpoints.anthropic = Some("https://api.commandcode.ai".into());
            for (key, label) in p.keys.iter_mut().zip(["Primary", "Member", "Flat"]) {
                key.label = Some(label.into());
            }
            Ok(())
        })
        .unwrap();
    let p = saved.get("wallet").unwrap();
    let ids: Vec<_> = p.keys.iter().map(|k| k.id.clone()).collect();
    let flat = ids[2].clone();
    let stage = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (state, seen) = (stage.clone(), calls.clone());
    let app = Router::new().route(
        "/samples/{kind}/{id}",
        get(move |Path((kind, id)): Path<(String, String)>| {
            let amount = if state.load(Ordering::SeqCst) == 0 && flat != id {
                "$10.00"
            } else {
                "$8.00"
            };
            seen.lock().unwrap().push((kind.clone(), id));
            async move {
                if kind == "plan" {
                    Json(json!({"kind":kind,"windows":[{"name":"Weekly","used":25.0}]}))
                } else {
                    Json(json!({"kind":kind,"balance":amount,"windows":[]}))
                }
            }
        }),
    );
    let vendor = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let clock = Arc::new(ManualClock::at(&SystemClock.now().to_string()));
    let active = Arc::new(RwLock::new(wire_reader::frame(p.clone(), 1)));
    let (gateway, task) = wire_reader::gateway_link(clock.clone(), active, address).await;
    let http = client();
    let live = format!("http://{gateway}/v1/magpie/quotas");
    reply(http.get(&live), 200).await;
    clock.advance(Duration::from_secs(70).try_into().unwrap());
    stage.store(1, Ordering::SeqCst);
    let cards = reply(http.get(&live), 200).await;
    calls.lock().unwrap().clear();
    let kept = reply(http.get(format!("{live}?kept=1")), 200).await;
    let snapshot = reply(http.get(format!("{live}/cards")), 200).await;
    assert!(calls.lock().unwrap().is_empty());
    let refreshed = reply(
        http.post(format!("{live}/refresh?provider=wallet&user=Primary")),
        200,
    )
    .await;
    let mut actual = calls.lock().unwrap().clone();
    actual.sort();
    let mut expected = vec![
        ("plan".into(), ids[0].clone()),
        ("balance".into(), ids[0].clone()),
        ("balance".into(), ids[1].clone()),
    ];
    expected.sort();
    task.abort();
    vendor.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(vendor.await.unwrap_err().is_cancelled());
    for response in [&cards, &kept, &snapshot, &refreshed] {
        assert_wallet_groups(response);
    }
    assert_eq!(
        actual, expected,
        "only the directly selected key refreshes its plan"
    );
}
