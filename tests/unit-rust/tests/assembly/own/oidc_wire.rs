use super::*;
use moepie_core::access::oidc;

#[tokio::test]
async fn exchange_fails_closed_before_upload() {
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    let store = s.control.keys();
    let parent = store.add("owner", NewKey::Generated).unwrap();
    let request = || {
        s.request(Method::POST, "/v1/magpie/keys/oidc")
            .header(PAGE, "1")
            .bearer_auth("fixture.oidc.token")
            .header("content-encoding", "bogus")
    };
    let invalid = reply(request(), 401).await;
    assert_eq!(invalid["error"]["message"], "OIDC authentication failed");
    assert!(!oidc::path(h.home()).exists());
    store
        .edit(
            &parent.key.id,
            &store.list().unwrap().revision,
            Edit::Issues(true),
            SystemClock.now(),
        )
        .unwrap();
    let rule = oidc::add(
        h.home(),
        oidc::Rule {
            issuer: "https://ci.invalid".into(),
            key: parent.key.id.clone(),
            claims: [("sub".into(), "project".into())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    let v = reply(request(), 401).await;
    assert_eq!(v, invalid);
    assert!(!v.to_string().contains(&rule.id));
    let key_file = h.home().join("v2").join(access::FILE_NAME);
    std::fs::write(&key_file, b"broken").unwrap();
    let unavailable = reply(request(), 503).await;
    assert_eq!(
        unavailable["error"]["message"],
        "gateway storage unavailable"
    );
    assert_eq!(std::fs::read(key_file).unwrap(), b"broken");
    s.end().await;
}
