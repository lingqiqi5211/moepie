use super::*;

fn three_logins(p: &mut [ProviderSettings]) {
    p[0].name = "logins".into();
    p[0].add_key("a3", None).unwrap();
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
