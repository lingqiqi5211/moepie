use super::*;
use moepie_core::access::oidc;

pub(super) const ACTIVE: &str = r#"{"id":"good","key":"owner","issuer":"https://issuer.invalid","audience":"test","claims":{"repository":"test/example"},"ttl":600}"#;
const UNKNOWN: &str = r#"{ "id":"bad","key":"owner","issuer":"https://issuer.invalid","audience":"test","claims":{"repo":"synthetic-repo"},"ttl":600,"more":true }"#;
#[test]
fn only_valid_rules_reach_the_new_store() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    sample(&root);
    let missing = ACTIVE.replace("good", "other").replace("owner", "gone");
    let duplicate = ACTIVE.replace("good", "twice");
    let expired = ACTIVE.replace("good", "short").replace("600", "-1");
    let text = format!("[ {ACTIVE}, {UNKNOWN}, {missing}, {duplicate}, {duplicate}, {expired} ]");
    fs::write(root.join("oidc-rules.json"), &text).unwrap();
    let c = Control::default();
    let job = standard(&c, &env);
    let before = image(&root);
    let preview = job.import_legacy(true).unwrap();
    assert_eq!(before, image(&root));
    let report = job.import_legacy(false).unwrap();
    for message in [preview, report] {
        assert!(!message.contains("synthetic"));
        assert!(message.contains("OIDC rules: 1 valid"));
        for index in 1..6 {
            assert!(message.contains(&format!("oidc #{index} disabled")));
        }
    }
    assert_eq!(
        fs::read_to_string(root.join("oidc-rules.json")).unwrap(),
        text
    );
    assert_eq!(
        fs::read_to_string(root.join("v2/disabled/oidc-1.json")).unwrap(),
        UNKNOWN
    );
    let rules = oidc::rules(&root).unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].parent, "owner");
    assert_eq!(rules[0].lifetime.as_secs(), 600);
    assert_eq!(
        json(oidc::path(&root)),
        serde_json::from_str::<serde_json::Value>(&format!("[{ACTIVE}]")).unwrap()
    );
    fs::write(oidc::path(&root), format!("[{UNKNOWN}]")).unwrap();
    assert_eq!(
        standard_steps()[0].verify(&root.join("v2")),
        Err(Error::Verify)
    );
    fs::remove_file(oidc::path(&root)).unwrap();
    assert_eq!(
        standard_steps()[0].verify(&root.join("v2")),
        Err(Error::Verify)
    );
    fs::write(oidc::path(&root), "[]").unwrap();
    assert!(job.rollback().unwrap().contains("v2/oidc-rules.json"));
    assert_eq!(after_recovery(&root, &before), before);
}
#[test]
fn corrupt_rules_require_a_valid_backup() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    sample(&root);
    let c = Control::default();
    let job = standard(&c, &env);
    fs::write(root.join("oidc-rules.json.bak"), "{}").unwrap();
    for broken in ["[", "null", "{}", "0"] {
        fs::write(root.join("oidc-rules.json"), broken).unwrap();
        let before = image(&root);
        assert_eq!(
            job.import_legacy(false),
            Err(Error::Config("oidc-rules.json"))
        );
        assert_eq!(image(&root), before);
        assert!(!root.join("v2").exists());
    }
    fs::write(root.join("oidc-rules.json.bak"), format!("[{ACTIVE}]")).unwrap();
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("Using oidc-rules.json.bak")
    );
    assert_eq!(oidc::rules(&root).unwrap()[0].parent, "owner");
}
