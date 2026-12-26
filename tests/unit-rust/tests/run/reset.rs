use super::*;

#[tokio::test]
async fn cap_changes_only_the_client_delay() {
    for (step, name, value) in [
        (QUOTA, "retry-after", "8"),
        ((429, "quota by date"), "retry-after", "8"),
        ((429, "quota in milliseconds"), "retry-after-ms", "8000"),
        ((503, "back later"), "retry-after", "8"),
    ] {
        let r = Rig::custom(&[step], |_| {}, false, |s| s.retry_after_cap = Some(8)).await;
        let response = r.post(CHAT, request("b/m")).await;
        assert_eq!(response.status(), step.0);
        assert_eq!(response.headers()[name], value);
        assert!(!response.headers().contains_key("x-should-retry"));
        if step == QUOTA {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(10)).await;
            tokio::time::resume();
            let reply = r.post(CHAT, request("b/m")).await;
            assert_eq!(reply.status(), 429);
            assert_eq!(reply.headers()[name], value);
            assert_eq!(r.keys(), ["b1"]);
        }
    }
}
