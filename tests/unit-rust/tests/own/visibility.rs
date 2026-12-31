use super::*;
use moepie_core::catalog::{Entry, Kind, Preferences};
use own::{
    disabled::{Check, Policy},
    models,
    quotas::{self, Read},
};
use std::{cell::RefCell, time::Duration};
#[tokio::test]
async fn serving_accounts_and_groups() {
    let src = groups::inputs(
        vec![
            groups::provider("a", &["x", "y"]),
            groups::provider("b", &["z"]),
        ],
        Preferences {
            bare_model_ids: true,
            ..Default::default()
        },
    );
    let snap = Snapshot::build(
        src.clone(),
        serde_json::from_value(json!({"groups":[
            {"id":"pair","name":"Pair","members":["a/x","b/z"]},
            {"id":"gone","name":"Gone","members":["a/y"]}
        ]}))
        .unwrap(),
    );
    let accounts = [
        Account {
            provider: "a",
            id: "one",
            user: "first",
            serves: &|m| matches!(m, "x" | "movie"),
        },
        Account {
            provider: "a",
            id: "two",
            user: "second",
            serves: &|_| true,
        },
    ];
    let mut inv = inventory(&src, &snap, &accounts);
    let mut key = id();
    key.accounts = vec!["a/one".into()];
    key.models = vec!["a/*".into()];
    let req = request("/v1/models?format=text");
    let c = call(&req, Some(&key));
    let rows = text(models::list(c, &inv), 200).await;
    assert!(rows.contains("a/x\n"));
    assert!(!rows.contains("a/y") && !rows.contains("pair") && !rows.contains("b/z"));
    assert_eq!(models::one(c, &inv, "a/y").status(), 404);
    assert_eq!(models::one(c, &inv, "b/z").status(), 404);
    let row = body(models::one(c, &inv, "a/x"), 200).await;
    assert_eq!(row["id"], "a/x");
    assert_eq!(row["tool_call"], true);
    let mut e = inv.catalog.lookup("a/x").unwrap().clone();
    e.model.kind = Kind::Image;
    e.images = true;
    let mut video = e.clone();
    video.model.kind = Kind::Video;
    video.id = "a/movie".into();
    video.model.id = "movie".into();
    let mut denied: Entry = inv.catalog.lookup("a/y").unwrap().clone();
    denied.model.kind = Kind::Video;
    let extra = [e, video, denied];
    inv.extra = &extra;
    let mut r = request("/models");
    for k in ["x-magpie-drawers", "x-magpie-videomakers"] {
        r.headers_mut().insert(k, "1".parse().unwrap());
    }
    let v = body(models::list(call(&r, Some(&key)), &inv), 200).await;
    assert_eq!(v["data"].as_array().unwrap().len(), 3);
    assert_eq!(v["data"][1]["kind"], "image");
    assert_eq!(v["data"][2]["kind"], "video");
    assert_eq!(v["first_id"], "a/x");
    assert_eq!(v["last_id"], "a/movie");
    for index in [1, 2] {
        assert!(v["data"][index].get("tool_call").is_none());
        assert!(v["data"][index].get("supported_parameters").is_none());
    }
    assert_eq!(
        v["data"][1]["modalities"]["input"],
        json!(["text", "image"])
    );
    assert!(!v["data"][1]["modalities"]["output"].is_null());
    assert!(rows.lines().any(|s| s == "x"));
    let no_headers = body(models::list(call(&request("/"), Some(&key)), &inv), 200).await;
    assert!(
        no_headers["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e.get("kind").is_none())
    );
    key.models = vec!["group/pair".into()];
    let v = text(models::list(call(&req, Some(&key)), &inv), 200).await;
    assert!(v.contains("pair"), "{v}");
    // The key may use the group, but its only account serves none of it.
    key.models = vec!["group/gone".into()];
    assert_eq!(
        text(models::list(call(&req, Some(&key)), &inv), 200).await,
        ""
    );
    key.models = vec!["a/*".into()];
    key.accounts.clear();
    key.blocked_providers.push("a".into());
    assert_eq!(
        text(models::list(call(&req, Some(&key)), &inv), 200).await,
        ""
    );
}
#[tokio::test]
async fn model_metadata_and_untrusted_calls() {
    let src = groups::sample();
    let snap = groups::snap(json!({}));
    let mut inv = inventory(&src, &snap, &[]);
    let prefs = Preferences {
        id_names: true,
        ..Default::default()
    };
    inv.preferences = &prefs;
    let mut e = inv.catalog.lookup("a/x").unwrap().clone();
    e.model.kind = Kind::Decision;
    e.model.plain = "Decision".into();
    e.model.context = 4096;
    e.model.output = 8192;
    e.model.efforts = vec!["low".into()];
    e.model.tiers = vec!["fast".into()];
    e.model.apis = vec![moepie_protocol::Protocol::Chat];
    let mut media = e.clone();
    media.model.kind = Kind::Image;
    let extra = [e, media];
    inv.extra = &extra;
    let mut req = request("/");
    for k in ["x-magpie-deciders", "x-magpie-drawers"] {
        req.headers_mut().insert(k, "1".parse().unwrap());
    }
    let mut c = call(&req, None);
    let v = body(models::list(c, &inv), 200).await;
    let rows = v["data"].as_array().unwrap();
    let last = rows.last().unwrap();
    assert_eq!(last["display_name"], "x");
    assert_eq!(last["context_length"], 4096);
    assert_eq!(last["max_output_tokens"], 4096);
    for entry in &rows[rows.len() - 2..] {
        assert!(entry.get("tool_call").is_none());
        assert!(entry.get("supported_parameters").is_none());
    }
    assert_eq!(last["magpie_label"], "x · a");
    assert_eq!(rows[rows.len() - 2]["magpie_label"], "a/x");
    assert_eq!(last["service_tiers"], json!(["fast"]));
    assert!(last.get("native_endpoints").is_none());
    assert_eq!(
        rows[rows.len() - 2]["native_endpoints"],
        json!(["/v1/systemone"])
    );
    c.local = false;
    assert_eq!(models::list(c, &inv).status(), 403);
    assert_eq!(models::one(c, &inv, "a/x").status(), 403);
    assert!(inv.shown(c).is_empty());
    assert!(inv.find(c, "a/x").is_none());
    assert_eq!(quotas::get(c, &inv, &Cards::default(), now()).status(), 403);
}
#[test]
fn disabled_preflight() {
    let prefs = Preferences {
        disabled_models: vec![
            "a/x".into(),
            "b/z".into(),
            "codex/fo*".into(),
            "embed-*".into(),
            "a/real".into(),
            "a/alias2".into(),
        ],
        model_ids: [
            ("a/alias".into(), "real".into()),
            ("a/alias2".into(), "real2".into()),
        ]
        .into(),
        ..Default::default()
    };
    let src = groups::inputs(
        vec![
            groups::provider("a", &["x", "y", "alias", "alias2"]),
            groups::provider("b", &["z"]),
        ],
        prefs,
    );
    let snap = Snapshot::build(src.clone(), serde_json::from_value(json!({"groups":[
        {"id":"pair","members":["a/x","b/z"]}, {"id":"live","members":["a/x","a/y"]}, {"id":"empty","members":["a/missing"]}
    ]})).unwrap());
    assert!(src.catalog.lookup("a/x").is_none());
    assert!(snap.find("group/pair").unwrap().1.is_empty());
    let prefs = &*src.preferences;
    let policy = |p| Policy {
        all: &src.catalog,
        groups: &snap,
        preferences: p,
    };
    assert!(policy(None).denied(Check::Requested("a/y")).is_some());
    assert_eq!(policy(None).denied(Check::Requested(" ")), None);
    let d = policy(Some(prefs));
    for check in [
        Check::Requested("a/x"),
        Check::Count("a/x"),
        Check::Resolved("a", "x"),
        Check::Requested("a/embed-1"),
        Check::Codex("foo"),
    ] {
        assert_eq!(
            d.refusal(check, moepie_protocol::Protocol::Chat)
                .unwrap()
                .status(),
            403
        )
    }
    for id in [
        "x",
        "X",
        "a/x:high",
        "a/x[1m]",
        "a/x[1m]:high",
        "x:high[1m]",
        "A/X",
    ] {
        assert!(d.denied(Check::Requested(id)).is_some(), "{id}");
    }
    for id in ["pair", "group/pair:high", "pair[1m]"] {
        assert!(d.denied(Check::Count(id)).unwrap().contains("group"));
    }
    for id in ["live", "empty", "a/My-Alias", "a/real2", "b/x"] {
        assert_eq!(d.denied(Check::Requested(id)), None, "{id}")
    }
}
#[tokio::test]
async fn agent_and_key_before_aliases() {
    let mut prefs = Preferences {
        bare_model_ids: true,
        ..Default::default()
    };
    prefs
        .hidden_models
        .insert("codex".into(), vec!["a/x".into()]);
    let src = groups::inputs(
        vec![
            groups::provider("a", &["x"]),
            groups::provider("b", &["x", "z"]),
        ],
        prefs,
    );
    let snap = Snapshot::build(src.clone(), Default::default());
    let inv = inventory(&src, &snap, &[]);
    let req = request("/v1/models");
    let mut key = id();
    key.models = vec!["b/*".into()];
    let c = call(&req, Some(&key));
    let v = body(models::list(c, &inv), 200).await;
    assert_eq!(v["first_id"], "b/x");
    assert_eq!(v["last_id"], "z");
    assert!(!v["data"].as_array().unwrap().iter().any(|r| r["id"] == "x"));
    assert_eq!(models::one(c, &inv, "x").status(), 404);
    let c = Call {
        agent: "codex",
        ..call(&req, None)
    };
    assert!(inv.find(c, "a/x").is_none()); // Ollama show follows the client list.
    assert_eq!(body(models::one(c, &inv, "a/x"), 200).await["id"], "a/x");
    assert_eq!(body(models::one(c, &inv, "x"), 200).await["id"], "x");
    assert_eq!(inv.find(c, "x").unwrap().id, "auto/x");
}
#[derive(Default)]
struct Cards {
    log: RefCell<Vec<String>>,
}
impl quotas::Source for Cards {
    fn read(&self, q: Read<'_>) -> Vec<Value> {
        let kind = match q {
            Read::History {
                since,
                provider,
                user,
            } => {
                assert_eq!(provider, "a");
                assert_eq!(user, "First");
                assert_eq!(now().duration_since(since).as_secs(), 43200);
                "history"
            }
            Read::Cards => "cards",
            Read::Kept => "kept",
            Read::Live => "live",
        };
        vec![
            json!({"provider":"a","user":"First","kind":kind,"windows":[{"holds":1,"holdsWhy":"private","spend":2,"spendWhy":"private","used":7}]}),
            json!({"provider":"a","user":"other"}),
            json!({"provider":"a","user":"First","from":"remote"}),
            json!({"provider":"b","user":"First"}),
        ]
    }
    fn remote(&self, p: &str) -> bool {
        p == "remote"
    }
    fn refresh(&self, p: &str, u: &str) {
        self.log.borrow_mut().push(format!("{p}/{u}"))
    }
}
#[test]
fn cooldown_evicts_only_the_oldest_card() {
    #[derive(Default)]
    struct Many(RefCell<Vec<String>>);
    impl quotas::Source for Many {
        fn read(&self, _: Read<'_>) -> Vec<Value> {
            (0..4097)
                .map(|i| json!({"provider":"a","user":i.to_string()}))
                .collect()
        }
        fn remote(&self, _: &str) -> bool {
            false
        }
        fn refresh(&self, _: &str, u: &str) {
            self.0.borrow_mut().push(u.to_string())
        }
    }
    let src = groups::sample();
    let snap = groups::snap(json!({}));
    let inv = inventory(&src, &snap, &[]);
    let mut key = id();
    key.models = vec!["a/*".into()];
    key.quotas = true;
    let cards = Many::default();
    let gap = quotas::Cooldown::default();
    let start = tokio::time::Instant::now();
    let run = |path: &str, t| {
        quotas::refresh(
            call(&post(path, b""), Some(&key)),
            &inv,
            &cards,
            start + Duration::from_secs(t),
            &gap,
        )
        .status()
    };
    assert_eq!(run("/quotas/refresh?provider=a&user=0", 0), 200);
    assert_eq!(run("/quotas/refresh", 1), 200);
    assert_eq!(cards.0.borrow().len(), 4097);
    assert_eq!(run("/quotas/refresh?provider=a&user=4096", 2), 200);
    assert_eq!(cards.0.borrow().len(), 4097);
    assert_eq!(run("/quotas/refresh?provider=a&user=0", 2), 200);
    assert_eq!(cards.0.borrow().len(), 4098);
    assert_eq!(run("/quotas/refresh?provider=a&user=unknown", 3), 200);
    assert_eq!(cards.0.borrow().len(), 4098);
}
#[tokio::test]
async fn scoped_cards_and_cooldown() {
    let src = groups::sample();
    let snap = groups::snap(json!({}));
    let accounts = [Account {
        provider: "a",
        id: "one",
        user: "first",
        serves: &|_| true,
    }];
    let inv = inventory(&src, &snap, &accounts);
    let cards = Cards::default();
    let gap = quotas::Cooldown::default();
    let mut key = id();
    key.accounts = vec!["a/one".into()];
    key.models = vec!["a/*".into()];
    let req = request("/quotas/cards");
    let get =
        |r: &Request<&[u8]>, w: Option<&Identity>| quotas::get(call(r, w), &inv, &cards, now());
    assert_eq!(get(&req, Some(&key)).status(), 403);
    for path in ["/quotas/", "/quotas/cards/", "/quotas/history/"] {
        assert_eq!(get(&request(path), None).status(), 404);
    }
    let all = body(get(&req, None), 200).await;
    assert_eq!(all["data"].as_array().unwrap().len(), 4);
    assert_eq!(all["data"][0]["windows"][0]["holds"], 1);
    key.quotas = true;
    for (path, kind) in [
        ("/quotas", "live"),
        ("/quotas?kept=1", "kept"),
        ("/quotas/cards", "cards"),
        ("/quotas/history?days=0.5&provider=a&user=First", "history"),
    ] {
        let v = body(get(&request(path), Some(&key)), 200).await;
        assert_eq!(
            v["data"],
            json!([{"provider":"a","user":"First","kind":kind,"windows":[{"used":7}]}])
        );
    }
    let start = tokio::time::Instant::now();
    let refresh = |path: &str, seconds| {
        quotas::refresh(
            call(&post(path, b""), Some(&key)),
            &inv,
            &cards,
            start + Duration::from_secs(seconds),
            &gap,
        )
        .status()
    };
    assert_eq!(refresh("/quotas/refresh/", 0), 404);
    assert_eq!(refresh("/quotas/refresh?provider=remote", 0), 403);
    assert_eq!(refresh("/quotas/refresh?provider=a/b", 0), 400);
    assert_eq!(refresh("/quotas/refresh?provider=a&user=other", 0), 403);
    assert_eq!(refresh("/quotas/refresh", 0), 200);
    assert_eq!(refresh("/quotas/refresh?provider=a&user=First", 1), 200);
    assert_eq!(refresh("/quotas/refresh?provider=a&user=first", 30), 200);
    assert_eq!(refresh("/quotas/refresh?provider=a&user=first", 31), 200);
    assert_eq!(&*cards.log.borrow(), &["a/First", "a/first"]);
    assert_eq!(refresh("/quotas/refresh?user=ignored", 32), 200);
    assert_eq!(refresh("/quotas/refresh?user=other", 32), 200);
    assert_eq!(cards.log.borrow().len(), 2);
    assert_eq!(
        quotas::refresh(
            call(&post("/quotas/refresh?user=junk", b""), None),
            &inv,
            &cards,
            start,
            &gap
        )
        .status(),
        200
    );
    assert_eq!(cards.log.borrow().last().unwrap(), "/");
    key.models = vec!["a/x".into()];
    assert_eq!(get(&req, Some(&key)).status(), 403);
    key.models = vec!["a/*".into()];
    let ambiguous = [
        Account {
            provider: "a",
            id: "one",
            user: "First",
            serves: &|_| true,
        },
        Account {
            provider: "a",
            id: "two",
            user: "first",
            serves: &|_| true,
        },
    ];
    let inv = inventory(&src, &snap, &ambiguous);
    assert_eq!(
        quotas::get(call(&req, Some(&key)), &inv, &cards, now()).status(),
        403
    )
}
