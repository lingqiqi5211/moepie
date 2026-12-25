use super::*;

#[test]
fn verification_words() {
    for status in [401, 403] {
        for phrase in [
            "this Google account needs to be verified",
            "THIS GOOGLE ACCOUNT NEEDS TO BE VERIFIED",
        ] {
            let msg = format!("agy bridge: {phrase}: open the Antigravity app");
            let d = one(
                status,
                &serde_json::json!({"error":{"message":msg}}).to_string(),
            );
            assert_eq!(d.message, msg);
            assert_eq!(d.reason, Reason::Verify);
            let r = d.rest.unwrap();
            assert_eq!(r.by, By::Verify);
            assert_eq!(r.until, now() + secs(1800));
        }
    }
}

#[test]
fn verification_links() {
    let url = format!(
        "https://accounts.google.com/signin/continue?sarp=1&scc=1&continue=https://developers.google.com/{}%3Fx%3D1",
        "a".repeat(320)
    );
    for body in [serde_json::json!({"error":{"message":"Verify your account", "details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":url}}]}}).to_string(),serde_json::json!({"error":{"message":format!("agy bridge: this Google account needs to be verified: open {url} in a browser")}}).to_string()] {
   let d=one(403,&body);assert!(d.message.contains(&url));assert_eq!(d.rest.unwrap().link,Some(url.clone()));assert_eq!(one(403,&d.message).rest.unwrap().link,Some(url.clone()));
 }
    for url in [
        "https://google.com.invalid/path",
        "https://example.invalid/path",
        "http://google.com/path",
        "https://fake@accounts.google.com/path",
    ] {
        let d = one(
            403,
            &format!("this Google account needs to be verified: open {url} in a browser"),
        );
        assert!(!d.message.contains(url));
        assert_eq!(d.rest.unwrap().link, None);
    }
}

#[test]
fn refusal_headers() {
    for (body, name, reason) in [
        (
            r#"{"error":{"code":"content_filter","message":"安全拒绝"}}"#,
            "x-magpie-refused",
            Reason::Refused,
        ),
        (
            r#"{"code":"cmd_zdr_no_providers"}"#,
            "x-magpie-zdr-refused",
            Reason::Zdr,
        ),
    ] {
        let h = HeaderMap::new();
        let reply = Reply {
            status: 422,
            body: body.as_bytes(),
            headers: &h,
            now: now(),
        };
        let marked = moepie_core::outage::retry_headers(Vendor::Other, &reply, false);
        assert_eq!(marked[name].to_str().unwrap(), "1");
        let d = classify(
            target(),
            Reply {
                headers: &marked,
                body: "保留说明".as_bytes(),
                ..reply
            },
            &Options::default(),
            &RestTable::default(),
        )
        .unwrap();
        assert_eq!(d.reason, reason);
        assert!(d.message.contains("保留说明"));
        assert!(d.rest.is_none());
    }
}
