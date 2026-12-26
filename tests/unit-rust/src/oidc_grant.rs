use super::*;
use moepie_core::access::{Edit, KeyStore, NewKey, oidc as config};
use serde_json::json;

struct Sandbox(std::path::PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn configured(root: &std::path::Path, id: &str) -> Vec<Policy> {
    let rule = config::Rule {
        issuer: "https://ci.invalid".into(),
        audience: "ci".into(),
        claims: [
            ("ref".into(), "refs/heads/*".into()),
            ("job".into(), "42".into()),
        ]
        .into(),
        key: id.to_owned(),
        ttl: 300,
        ..Default::default()
    };
    for ttl in [300, 600] {
        config::add(
            root,
            config::Rule {
                ttl,
                ..rule.clone()
            },
        )
        .unwrap();
    }
    config::rules(root).unwrap()
}
#[test]
fn verified_exchange_uses_current_rule_and_parent() {
    let root = std::env::temp_dir().join(format!("moepie-test-grant-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let home = Sandbox(root);
    let root = &home.0;
    std::fs::create_dir(root.join("v2")).unwrap();
    let store = KeyStore::create(&root.join("v2/gateway-keys.json")).unwrap();
    let owner = store.add("issuer", NewKey::Generated).unwrap();
    let now = "2026-06-15T12:00:00Z".parse::<Timestamp>().unwrap();
    let edit = |change| {
        store
            .edit(&owner.key.id, &store.list().unwrap().revision, change, now)
            .unwrap()
    };
    edit(Edit::Issues(true));
    edit(Edit::Models(vec!["a/*".into()]));
    let rules = configured(root, &owner.key.id);
    let replay = Replay::default();
    let claims = json!({"iss":"https://ci.invalid","aud":["other","ci"],"ref":"refs/heads/main","job":42,"sub":"test","jti":"single-use","exp":now.as_second()-59,"iat":now.as_second()+60});
    for (field, value) in [
        ("iss", json!("https://other.invalid")),
        ("aud", json!("other")),
        ("job", json!(43)),
        ("ref", json!("refs/heads/other/branch")),
        ("ref", Value::Null),
        ("exp", json!(now.as_second() - 60)),
        ("nbf", json!(now.as_second() + 61)),
        ("iat", json!(now.as_second() + 61)),
    ] {
        let mut wrong = claims.clone();
        wrong[field] = value;
        assert!(
            matches!(
                replay.authorize(&rules, &wrong, now),
                Err(StatusCode::UNAUTHORIZED)
            ),
            "{field}"
        );
    }
    let data = keys::Data {
        store: &store,
        now,
        accounts: &[],
    };
    let issue = |id: &str, body: &[u8]| {
        let mut c = claims.clone();
        c["jti"] = json!(id);
        let grant = replay.authorize(&rules, &c, now).unwrap();
        let req = axum::http::Request::new(body);
        grant.issue(
            Call {
                request: &req,
                local: false,
                who: None,
                agent: "ci",
            },
            &data,
        )
    };
    let r = issue("single-use", br#"{"ttl":600,"models":["a/m"]}"#);
    assert_eq!(r.status(), 201);
    assert_eq!(r.headers()["cache-control"], "no-store");
    let rows = store.list().unwrap().keys;
    let child = rows.iter().find(|k| k.issuer == owner.key.id).unwrap();
    assert_eq!(child.models, ["a/m"]);
    assert_eq!(child.expires, Some(now + Duration::from_secs(300)));
    assert!(matches!(
        replay.authorize(&rules, &claims, now),
        Err(StatusCode::UNAUTHORIZED)
    ));
    assert_eq!(issue("outside", br#"{"models":["b/y"]}"#).status(), 400);
    edit(Edit::Issues(false));
    assert_eq!(issue("revoked", b"").status(), 400);
    assert!(config::rules(root).unwrap().is_empty());
}
