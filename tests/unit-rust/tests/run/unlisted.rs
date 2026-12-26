use super::*;

fn three_logins(p: &mut [ProviderSettings]) {
    p[0].name = "logins".into();
    p[0].add_key("a3", None).unwrap();
}
#[tokio::test]
async fn unlisted_after_last_listed_effort_fallback_is_asked() {
    use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
    let unsupported = (
        400,
        "Unsupported value: 'high' is not supported. Supported values are: 'low', 'medium'.",
    );
    // The second login's plan may have changed. After a1 misses, no
    // eligible listed peer remains, so ask a2 before expanding to a3.
    let mut r = Rig::configured(&[unsupported, MISS, MISS, OK], three_logins, false).await;
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let key = keys.add("second", NewKey::Generated).unwrap();
    let mut who = keys.check(key.secret(), SystemClock.now()).unwrap();
    who.accounts = vec!["a/second".into()];
    let (url, task) = listen(moepie_gateway::routes(
        r.gateway.authenticated(Arc::new(who)),
    ))
    .await;
    r.tasks.push(task);
    let mut input = request("a/m");
    input["reasoning_effort"] = "high".into();
    let first = r
        .client
        .post(format!("{url}{CHAT}"))
        .json(&input)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 400);
    assert_eq!(r.keys(), ["a2"]);
    let next = r.post(CHAT, input).await;
    assert_eq!(r.keys(), ["a2", "a1", "a2", "a3"]);
    assert_eq!(next.status(), 200);
}

#[tokio::test]
async fn unlisted_after_corrected_request_cannot_reacquire_rpm() {
    let mut input = request("a/m");
    input["max_tokens"] = 4096.into();
    let r = Rig::configured(
        &[MISS, (400, "max_tokens limit 512"), OK],
        |p| {
            three_logins(p);
            for key in ["queueWait", "maxRPM"] {
                p[0].routing
                    .insert(key.into(), serde_json::value::to_raw_value(&1).unwrap());
            }
        },
        false,
    )
    .await;
    let reply = r.post(CHAT, input).await;
    assert_eq!(r.keys(), ["a1", "a2", "a3"]);
    assert_eq!(reply.status(), 200);
    assert_eq!(r.gateway.admission().rpm_used("a@second"), 1);
}

#[tokio::test]
async fn unlisted_stays_closed_for_request_level_translation_error() {
    let r = Rig::configured(
        &[MISS, MISS],
        |p| {
            three_logins(p);
            p[0].name = "mixed-logins".into();
            p[0].endpoints.responses = p[0].endpoints.chat.clone();
        },
        false,
    )
    .await;
    let reply = r.post("/v1/responses",json!({"model":"a/m","input":[{"role":"user","content":[{"type":"input_image","file_id":"file-known"}]}]})).await;
    assert_eq!(r.keys(), ["a1"]);
    assert_eq!(reply.status(), 400);
    assert_eq!(r.gateway.admission().rpm_used("a@extra"), 0);
}

#[tokio::test]
async fn unlisted_not_opened_for_refusal_prompt_or_overflow() {
    for bad in [PROMPT, FILTER, (400, "prompt is too long")] {
        let r = Rig::configured(&[MISS, bad, OK], three_logins, false).await;
        let reply = r.post(CHAT, request("a/m")).await;
        assert_eq!(r.keys(), ["a1", "a2"], "{bad:?}");
        assert_eq!(reply.status(), 400);
    }
}
#[tokio::test]
async fn unlisted_after_the_last_listed_account_is_skipped() {
    use moepie_core::outage::{Reason, Reply, Target, classify};
    let r = Rig::configured(&[(9, ""), OK], three_logins, false).await;
    let _clock = frozen();
    let post = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .json(&request("keep"));
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    super::patience::until(|| !r.keys().is_empty()).await;
    let now = r.gateway.services().clock.now();
    r.gateway.services().with(|table, _| {
        let target = Target {
            key: "a@second",
            model: "m",
            ..Default::default()
        };
        let mut rest = classify(
            target,
            Reply {
                status: 429,
                headers: &Default::default(),
                body: b"quota exceeded",
                now,
            },
            &Default::default(),
            table,
        )
        .unwrap()
        .rest
        .unwrap();
        rest.first = false;
        rest.reason = Reason::Restricted;
        rest.message = "appeal required".into();
        rest.status = 403;
        rest.until = now + Duration::from_secs(60);
        table.record(rest, now);
    });
    tokio::time::advance(Duration::from_millis(1002)).await;
    assert_eq!(task.await.unwrap().status(), 200);
    assert_eq!(r.keys(), ["a1", "a3"]);
}
