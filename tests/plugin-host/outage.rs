use super::*;
use moepie_core::outage::{Reason, Scope, Target};

fn call(r: &Rig, content: &str) -> reqwest::RequestBuilder {
    r.post("group/plugin-advice", false).json(&json!({
        "model":"group/plugin-advice", "messages":[{"role":"user", "content":content}]
    }))
}

async fn left_key(r: &Rig) -> String {
    let rows = r.get("magpie/accounts?models=1").await;
    let seat = rows
        .iter()
        .find(|row| {
            row["pin"]
                .as_str()
                .is_some_and(|pin| pin.starts_with("fixture/"))
                && row["models"] == json!(["left"])
        })
        .unwrap();
    format!("fixture@{}", seat["id"].as_str().unwrap().to_lowercase())
}

fn held(r: &Rig, key: &str, model: &str) -> Option<(Reason, Scope)> {
    let now = r.g.services().clock.now();
    r.g.services().with(|table, _| {
        table
            .active(
                Target {
                    key,
                    model,
                    ..Default::default()
                },
                now,
            )
            .map(|rest| (rest.reason, rest.scope()))
    })
}

#[tokio::test]
async fn expired_502_does_not_retry_the_same_seat_or_register_generic_rest() {
    let r = Rig::new().await;
    let key = left_key(&r).await;
    assert_eq!(
        answer(call(&r, "fixture-sign-in-expired")).await,
        "fixture-right-1"
    );
    assert_eq!(load(&r.snap, "fixture", "calls-left"), Some(1.));
    assert_eq!(
        held(&r, &key, "left"),
        None,
        "explicit expiry is not generic backoff"
    );
    r.close().await;
}

#[tokio::test]
async fn model_only_401_rests_one_model_across_requests() {
    let r = Rig::new().await;
    let key = left_key(&r).await;
    assert_eq!(
        answer(call(&r, "fixture-model-only")).await,
        "fixture-right-1"
    );
    assert_eq!(
        held(&r, &key, "left"),
        Some((Reason::Unserved, Scope::Model)),
        "the real RestTable must hold the failed model"
    );
    assert_eq!(held(&r, &key, "another-model"), None);
    let before = load(&r.snap, "fixture", "calls-left");
    assert_eq!(
        answer(call(&r, "fixture-model-only")).await,
        "fixture-right-1"
    );
    assert_eq!(
        load(&r.snap, "fixture", "calls-left"),
        before,
        "the rested lane must not be asked again"
    );
    r.close().await;
}

#[tokio::test]
async fn kept_401_preserves_verification_and_shape_422_keeps_the_seat_available() {
    let r = Rig::new().await;
    let key = left_key(&r).await;
    for _ in 0..2 {
        assert_eq!(
            answer(call(&r, "fixture-shape-422")).await,
            "fixture-right-1"
        );
        assert_eq!(held(&r, &key, "left"), None);
    }
    assert_eq!(
        load(&r.snap, "fixture", "calls-left"),
        Some(3.),
        "422 must let the next request try the same seat"
    );
    assert_eq!(
        answer(call(&r, "fixture-sign-in-verify")).await,
        "fixture-right-1"
    );
    assert_eq!(
        held(&r, &key, "left"),
        Some((Reason::Verify, Scope::Account)),
        "kept authentication still honours verification"
    );
    assert_eq!(
        held(&r, &key, "another-model"),
        Some((Reason::Verify, Scope::Account))
    );
    r.close().await;
}
