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
