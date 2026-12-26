//! Checks across the boundary between selecting a route and extending a reply.
use super::*;

#[tokio::test]
async fn opening_comment_keeps_its_deadline_across_the_cut() {
    let (release, start) = tokio::sync::oneshot::channel();
    let gate = Arc::new(Mutex::new(Some(start)));
    let (base, server) = listen(Router::new().fallback(move || {
        let start = gate.lock().unwrap().take();
        async move {
            if let Some(start) = start {
                start.await.unwrap();
                reply(START)
            } else {
                reply(FINISH)
            }
        }
    }))
    .await;
    let mut r = Rig::configured(
        &[],
        |p| {
            p[1].endpoints.chat = None;
            p[1].endpoints.anthropic = Some(base);
        },
        false,
    )
    .await;
    r.tasks.push(server);
    let _clock = frozen();
    let post = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&responses());
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    patience::until(|| r.gateway.admission().lanes().values().any(|l| l.busy > 0)).await;
    tokio::time::advance(Duration::from_millis(3002)).await;
    let mut response = task.await.unwrap();
    assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
    release.send(()).unwrap();
    let tail = tokio::spawn(async move { response.text().await.unwrap() });
    patience::until(|| r.gateway.admission().lanes().values().all(|l| l.busy == 0)).await;
    tokio::time::advance(Duration::from_millis(1002)).await;
    patience::until(|| tail.is_finished()).await;
    let text = tail.await.unwrap();
    assert!(text.contains("world"), "{text}");
    assert!(!text.contains(": keepalive"), "{text}");
    r.idle();
}
