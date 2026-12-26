use super::*;
use moepie_gateway::trace::Failure;

pub(super) fn providers(case: &str, ps: &mut [ProviderSettings], base: &str) {
    if case == "net-proxy" {
        ps[0].proxy = Some(base.into());
    }
}
async fn failed_transport(case: &'static str, expected: Failure) {
    let a = AccountRig::new(CHATGPT, case).await;
    let r = &a.rig;
    let res = r
        .post(
            "/v1/responses",
            json!({"model":"a/m","input":"hello","stream":true}),
        )
        .await;
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("response.completed"), "{text}");
    let urls = a.network.urls.lock().unwrap().clone();
    assert!(
        urls[0].starts_with("upgrade https://chatgpt.com/"),
        "{urls:?}"
    );
    assert!(urls[1].starts_with("https://chatgpt.com/"), "{urls:?}");
    assert_eq!(
        a.network.proxies.lock().unwrap()[0].is_some(),
        case == "net-proxy"
    );
    let trace = cases::route(r);
    assert_eq!(trace.tries.len(), 2, "{trace:?}");
    assert_eq!(trace.tries[0].result.fail, Some(expected));
    assert!(!trace.tries[0].result.rested);
    assert_eq!(*a.network.seats.lock().unwrap(), ["first", "next"]);
    r.gateway.services().with(|outages, _| {
        let lane = moepie_core::outage::Target {
            key: "a@first",
            model: "m",
            ..Default::default()
        };
        assert!(outages.active(lane, SystemClock.now()).is_none());
    });
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn proxy_does_not_rest_codex() {
    failed_transport("net-proxy", Failure::Transport).await;
}
#[tokio::test]
async fn offline_does_not_rest_codex() {
    failed_transport("net-offline", Failure::Offline).await;
}
