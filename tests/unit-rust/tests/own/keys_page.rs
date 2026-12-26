use super::*;
use moepie_core::{
    access::{AccountRef, Edit},
    usage::{Record, SqliteLedger},
};
use moepie_gateway::guard::throttle::Throttle;
use own::{keys, me, oidc};
use std::time::Duration;

fn change(store: &KeyStore, id: &str, edit: Edit) {
    let rev = store.list().unwrap().revision;
    store.edit(id, &rev, edit, now()).unwrap();
}
fn parent(store: &KeyStore) -> Identity {
    let key = store.add("CI", NewKey::Generated).unwrap();
    change(store, &key.key.id, Edit::Issues(true));
    change(store, &key.key.id, Edit::Models(vec!["a/*".into()]));
    store.check(key.secret(), now()).unwrap()
}
fn data(store: &KeyStore) -> keys::Data<'_> {
    keys::Data {
        store,
        now: now(),
        accounts: &[AccountRef {
            provider: "a",
            id: "one",
            label: "first",
        }],
    }
}
#[tokio::test]
async fn children_and_delegation() {
    let h = TestSandbox::new();
    let store = KeyStore::create(&h.path("k")).unwrap();
    let owner = parent(&store);
    let other = parent(&store);
    let mut source = data(&store);
    let req = post(
        "/v1/magpie/keys",
        br#"{"name":"worker","ttl":"1h30m","tokens":10,"models":["a/x"],"accounts":["a/first"]}"#,
    );
    let mut c = call(&req, Some(&owner));
    c.local = false;
    let reply = keys::issue(c, &source);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    let raw = body(reply, 201).await;
    assert_eq!(raw["expires"], "2026-06-15T13:30:00Z");
    assert_eq!(raw["issuer"], owner.key_id);
    assert_eq!(raw["limit"]["tokens"], 10);
    assert_eq!(raw["limit"]["hours"], 2);
    assert!(raw["limit"].get("cost").is_none());
    assert_eq!(raw["models"], json!(["a/x"]));
    assert_eq!(raw["accounts"], json!(["a/one"]));
    let secret = raw["key"].as_str().unwrap();
    let child = store.check(secret, now()).unwrap();
    assert_eq!(keys::issue(call(&req, Some(&child)), &source).status(), 403);
    let mine = body(keys::list(c, &source), 200).await;
    assert!(!mine.to_string().contains(secret));
    assert!(mine["keys"][0]["key"].as_str().unwrap().contains('…'));
    assert_eq!(mine["keys"][0]["expired"], false);
    let rival = call(&req, Some(&other));
    assert_eq!(
        body(keys::list(rival, &source), 200).await,
        json!({"keys":[]})
    );
    assert_eq!(keys::revoke(rival, &source, &child.key_id).status(), 404);
    change(&store, &owner.key_id, Edit::Enabled(false));
    assert!(store.check(secret, now()).is_err());
    change(&store, &owner.key_id, Edit::Enabled(true));
    assert_eq!(store.check(secret, now()).unwrap().key_id, child.key_id);
    change(&store, &owner.key_id, Edit::Models(vec!["b/*".into()]));
    assert!(store.check(secret, now()).is_err());
    change(&store, &owner.key_id, Edit::Models(vec!["a/*".into()]));
    source.now = now() + Duration::from_secs(5400);
    assert!(store.check(secret, source.now).is_err());
    assert_eq!(
        body(keys::list(c, &source), 200).await["keys"][0]["expired"],
        true
    );
    assert_eq!(
        body(keys::revoke(c, &source, &child.key_id), 200).await,
        json!({"revoked":child.key_id})
    );
    assert!(store.check(secret, now()).is_err());
    change(&store, &owner.key_id, Edit::Issues(false));
    assert_eq!(keys::list(c, &source).status(), 403);
    assert_eq!(keys::issue(c, &source).status(), 400);
}
#[tokio::test]
async fn native_administration() {
    let h = TestSandbox::new();
    let store = KeyStore::create(&h.path("k")).unwrap();
    let source = data(&store);
    let owner = parent(&store);
    let native = post("/", br#"{"ttl":60}"#);
    let c = call(&native, None);
    let v = body(keys::issue(c, &source), 201).await;
    assert_eq!(v["expires"], "2026-06-15T12:01:00Z");
    assert!(v.get("issuer").is_none());
    let key = v["id"].as_str().unwrap();
    let revision = store.list().unwrap().revision;
    let edit = |c: Call<'_>| keys::edit(c, &source, key, &revision, Edit::Enabled(false)).status();
    assert_eq!(edit(call(&native, Some(&owner))), 403);
    let mut remote = c;
    remote.local = false;
    for deny in [
        keys::issue(remote, &source),
        keys::list(remote, &source),
        keys::revoke(remote, &source, key),
    ] {
        assert_eq!(deny.status(), 403)
    }
    assert_eq!(edit(remote), 403);
    for (k, v) in [
        ("host", "elsewhere.invalid"),
        ("origin", "null"),
        ("user-agent", "Mozilla/5"),
        ("sec-fetch-site", "same-origin"),
    ] {
        let mut req = native.clone();
        req.headers_mut().insert(k, v.parse().unwrap());
        assert_eq!(edit(call(&req, None)), 403);
        assert_eq!(keys::issue(call(&req, None), &source).status(), 403);
    }
    assert_eq!(edit(c), 204);
    assert_eq!(edit(c), 409);
    assert!(store.check(v["key"].as_str().unwrap(), now()).is_err());
    for b in [
        "{}",
        "{",
        r#"{"ttl":59}"#,
        r#"{"ttl":"1d"}"#,
        r#"{"ttl":2592001}"#,
        r#"{"ttl":"2h","accounts":["a/missing"]}"#,
    ] {
        assert_eq!(
            keys::issue(call(&post("/", b.as_bytes()), None), &source).status(),
            400
        )
    }
    assert_eq!(
        keys::issue(call(&post("/", &vec![0; (1 << 20) + 1]), None), &source).status(),
        413
    );
    let mut ip = native.clone();
    for (host, status) in [
        ("[::ffff:127.0.0.1]:8181", 200),
        ("[::ffff:192.0.2.1]:8181", 403),
    ] {
        ip.headers_mut().insert("host", host.parse().unwrap());
        assert_eq!(keys::list(call(&ip, None), &source).status(), status);
    }
    ip.headers_mut()
        .insert("host", "[::1]:8181".parse().unwrap());
    assert_eq!(
        body(keys::list(call(&ip, None), &source), 200).await["keys"][0]["id"],
        key
    );
}
struct Signed;
impl oidc::Provider for Signed {
    fn verify_rs256(&self, bearer: &str, issuer: &str) -> Option<Value> {
        if issuer != "https://ci.invalid" || bearer == "reject" {
            return None;
        }
        let mut c = json!({"iss":issuer,"repository":"acme/app","ref":"refs/heads/main","run_id":42,"jti":bearer,"exp":now().as_second()+10,"aud":["other","jobs"]});
        match bearer {
            "no-id" => {
                c.as_object_mut().unwrap().remove("jti");
            }
            "fork" => c["ref"] = json!("refs/heads/fork"),
            "future" => c["nbf"] = json!(now().as_second() + 61),
            "iat" => c["iat"] = json!(now().as_second() + 61),
            "expired" => c["exp"] = json!(now().as_second() - 60),
            "aud" => c["aud"] = json!("elsewhere"),
            "wrong-list" => c["aud"] = json!(["elsewhere", "wrong"]),
            "issuer" => c["iss"] = json!("https://untrusted.invalid"),
            "missing" => c["exp"] = Value::Null,
            "subject" => {
                c["repository"] = Value::Null;
                c["sub"] = json!("a\nb");
            }
            "long" => c["repository"] = json!("航".repeat(140)),
            "empty" => c["repository"] = Value::Null,
            _ => {}
        }
        Some(c)
    }
}
#[tokio::test]
async fn exchange_scopes_and_expiry() {
    let h = TestSandbox::new();
    let store = KeyStore::create(&h.path("k")).unwrap();
    let source = data(&store);
    let owner = parent(&store);
    let rule = oidc::Rule {
        parent: &owner.key_id,
        issuer: "https://ci.invalid",
        audience: "jobs",
        lifetime: Duration::from_secs(3600),
        claims: &[oidc::Claim {
            name: "ref",
            accepts: &|s| s == "refs/heads/main",
        }],
    };
    let auth = oidc::Exchange {
        provider: &Signed,
        rules: &[rule],
        instant: tokio::time::Instant::now(),
        replay: &Default::default(),
        throttle: &Throttle::default(),
    };
    let exchange = |token: &str, b: &str, local| {
        let mut req = post("/v1/magpie/keys/oidc", b.as_bytes());
        if !token.is_empty() {
            req.headers_mut()
                .insert("authorization", format!("bEarEr {token}").parse().unwrap());
        }
        let mut c = call(&req, None);
        c.local = local;
        oidc::issue(c, &source, &auth)
    };
    for token in [
        "fork", "future", "iat", "expired", "reject", "aud", "issuer", "missing", "",
    ] {
        let r = text(exchange(token, "", false), 401).await;
        assert!(!r.contains("acme") && !r.contains("invalid") && !r.contains("Bearer"));
    }
    assert_eq!(exchange("wrong-list", "", true).status(), 401);
    let issued = body(
        exchange(
            "once",
            r#"{"ttl":"48h","tokens":3,"name":"ignored"}"#,
            false,
        ),
        201,
    )
    .await;
    assert_eq!(issued["issuer"], owner.key_id);
    assert_eq!(issued["expires"], "2026-06-15T13:00:00Z");
    assert!(issued.get("limit").is_none());
    assert_eq!(issued["name"], "acme/app@main (run 42)");
    assert_eq!(exchange("once", "", true).status(), 401);
    assert_eq!(
        exchange("scope", r#"{"models":["b/z"]}"#, true).status(),
        400
    );
    let seq = body(exchange("selected", r#"{"models":["a/x"]}"#, true), 201).await;
    assert_eq!(seq["models"], json!(["a/x"]));
    assert_eq!(exchange("bad", "{", true).status(), 400);
    assert_eq!(exchange("ttl", r#"{"ttl":null}"#, true).status(), 400);
    assert_eq!(
        exchange("huge", &" ".repeat((1 << 20) + 1), true).status(),
        413
    );
    assert_eq!(body(exchange("empty", "", true), 201).await["name"], "OIDC");
    let sub = body(exchange("subject", r#"{"ttl":60}"#, true), 201).await;
    assert_eq!(sub["name"], "a b");
    assert_eq!(sub["expires"], "2026-06-15T12:01:00Z");
    let long = body(exchange("long", "", true), 201).await;
    assert_eq!(long["name"], format!("{}…", "航".repeat(119)));
    change(&store, &owner.key_id, Edit::Issues(false));
    assert_eq!(exchange("blocked", "", true).status(), 400);
    for _ in 0..41 {
        assert_eq!(exchange("reject", "", false).status(), 401)
    }
    let r = exchange("reject", "", false);
    assert_eq!(r.status(), 429);
    assert_eq!(r.headers()["retry-after"], "2");
    assert_eq!(exchange("reject", "", true).status(), 401);
}
#[tokio::test]
async fn missing_policy_and_unverified_claims() {
    let h = TestSandbox::new();
    let store = KeyStore::create(&h.path("keys")).unwrap();
    let owner = parent(&store);
    let source = data(&store);
    let replay = oidc::Replay::default();
    let throttle = Throttle::default();
    let auth = |token: &str, rules: &[oidc::Rule<'_>]| {
        let mut req = post("/v1/magpie/keys/oidc", b"");
        req.headers_mut().insert(
            "authorization",
            format!("  Bearer {token}").parse().unwrap(),
        );
        let adapter = oidc::Exchange {
            provider: &Signed,
            rules,
            replay: &replay,
            throttle: &throttle,
            instant: tokio::time::Instant::now(),
        };
        oidc::issue(call(&req, None), &source, &adapter)
    };
    let make_rule = || oidc::Rule {
        parent: &owner.key_id,
        issuer: "https://ci.invalid",
        audience: "jobs",
        lifetime: Duration::from_secs(600),
        claims: &[oidc::Claim {
            name: "repository",
            accepts: &|s| s == "acme/app",
        }],
    };
    for rule in [
        oidc::Rule {
            claims: &[],
            ..make_rule()
        },
        oidc::Rule {
            audience: "",
            ..make_rule()
        },
        oidc::Rule {
            lifetime: Duration::ZERO,
            ..make_rule()
        },
        oidc::Rule {
            issuer: "http://ci.invalid",
            ..make_rule()
        },
    ] {
        assert_eq!(auth("denied", &[rule]).status(), 401);
    }
    for token in ["subject", "empty", &"a".repeat(65537)] {
        assert_eq!(auth(token, &[make_rule()]).status(), 401);
    }
    let v = body(auth("id1", &[make_rule()]), 201).await;
    assert_eq!(v["expires"], "2026-06-15T12:10:00Z");
    assert_eq!(auth("id1", &[make_rule()]).status(), 401);
    assert_eq!(store.issued_by(Some(&owner), now()).unwrap().len(), 1);
    for _ in 0..2 {
        let later = oidc::Rule {
            lifetime: Duration::from_secs(3600),
            ..make_rule()
        };
        assert_eq!(
            body(auth("no-id", &[make_rule(), later]), 201).await["expires"],
            "2026-06-15T12:10:00Z"
        );
    }
    std::fs::write(h.path("keys"), b"broken").unwrap();
    assert_eq!(auth("unavailable", &[make_rule()]).status(), 503);
}
#[test]
fn full_replay_cache_is_not_a_failed_login() {
    let h = TestSandbox::new();
    let store = KeyStore::create(&h.path("keys")).unwrap();
    let source = data(&store);
    let exchange = oidc::Exchange {
        provider: &Signed,
        rules: &[oidc::Rule {
            issuer: "https://ci.invalid",
            audience: "jobs",
            parent: "missing",
            lifetime: Duration::from_secs(600),
            claims: &[oidc::Claim {
                name: "repository",
                accepts: &|_| true,
            }],
        }],
        instant: tokio::time::Instant::now(),
        replay: &Default::default(),
        throttle: &Throttle::default(),
    };
    let login = |n: usize, local| {
        let mut r = post("/", b"{");
        r.headers_mut()
            .insert("authorization", format!("Bearer id{n}").parse().unwrap());
        oidc::issue(
            Call {
                local,
                ..call(&r, None)
            },
            &source,
            &exchange,
        )
        .status()
    };
    // Invalid body stops before disk writes, after the replay claim.
    for i in 0..16384 {
        assert_eq!(login(i, true), 400)
    }
    for _ in 0..55 {
        assert_eq!(login(16384, false), 503)
    }
    assert_eq!(login(0, false), 401);
}
#[tokio::test]
async fn private_totals_and_static_shell() {
    let page = me::page();
    assert_eq!(page.headers()["x-frame-options"], "DENY");
    assert_eq!(page.headers()["referrer-policy"], "no-referrer");
    assert!(
        page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("connect-src 'self'")
    );
    let html = text(page, 200).await;
    assert!(html.contains("sessionStorage.getItem") && html.contains("sessionStorage.removeItem"));
    assert!(html.contains(r#"type="checkbox" id="withKey">"#));
    for bad in ["localStorage", "sk-magpie-key-", "innerHTML"] {
        assert!(!html.contains(bad))
    }
    assert!(html.contains("YOUR_GATEWAY_KEY") && html.contains("/v1/magpie/me"));
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    let src = groups::sample();
    let snap = groups::snap(json!({}));
    let d = me::Data {
        inventory: &inventory(&src, &snap, &[]),
        ledger: &db,
        limiter: None,
        time: time(),
        version: "test",
    };
    let req = request("/v1/magpie/me");
    let mut key = id();
    key.models = vec!["a/x".into()];
    assert_eq!(me::get(call(&req, None), &d).status(), 401);
    let bad = me::get(call(&request("/?%6bey"), Some(&key)), &d);
    assert_eq!(bad.status(), 400);
    assert_eq!(bad.headers()["cache-control"], "no-store");
    for j in 0..11 {
        let user = if j == 10 { "private" } else { &key.key_id };
        let r = Record {
            caller_key_id: user.into(),
            provider: "a".into(),
            model: format!("m{j}"),
            input: j + 1,
            status: 200,
            ..Record::start(
                now() - Duration::from_secs(j as u64 * 86400),
                &TimeZone::UTC,
            )
        };
        db.try_append(r.recorded().unwrap()).unwrap()
    }
    db.flush().unwrap();
    key.issuer = Some(moepie_core::access::Issuer {
        key_id: "parent".into(),
        key_name: "issuer".into(),
        limits: moepie_core::budget::Limits::new([moepie_core::budget::Limit {
            tokens: 9,
            ..Default::default()
        }])
        .unwrap(),
    });
    let reply = me::get(call(&req, Some(&key)), &d);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    let out = body(reply, 200).await;
    assert_eq!(out["limits"], json!([]));
    assert_eq!(out["usage"]["today"]["calls"], 1);
    assert_eq!(out["usage"]["7d"]["calls"], 7);
    assert_eq!(out["usage"]["30d"]["input"], 55);
    assert_eq!(out["topModels"].as_array().unwrap().len(), 8);
    assert_eq!(out["topModels"][0]["id"], "m9");
    assert_eq!(out["models"].as_array().unwrap().len(), 1);
    assert_eq!(out["models"][0]["id"], "a/x");
    assert!(!out.to_string().contains(&key.key_id));
    key.browser = true;
    assert_eq!(me::get(call(&req, Some(&key)), &d).status(), 403);
}
