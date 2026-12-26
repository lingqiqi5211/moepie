use super::*;
use moepie_core::{
    access::Issuer,
    budget::{Estimate, Limit, Limiter, Limits},
    usage::{Record, SqliteLedger, UsageNames},
};
use moepie_protocol::Protocol;
use own::{limit, usage::*};
struct Names;
impl UsageNames for Names {}
fn source(db: &SqliteLedger) -> Data<'_> {
    Data {
        ledger: db,
        time: time(),
        names: &Names,
        path: "ledger",
        keys: &[],
    }
}
fn append(db: &SqliteLedger, key: &Identity, model: &str, agent: &str, status: i64) {
    let r = Record {
        caller_key_id: key.key_id.clone(),
        caller_key_name: key.key_name.clone(),
        model: model.into(),
        provider: "a".into(),
        agent: agent.into(),
        input: 17,
        output: 5,
        status,
        session: agent.into(),
        subagent: "child".into(),
        parent_agent: "parent".into(),
        provider_account: agent.into(),
        cost: Some(0.25),
        ..Record::start(
            now() - std::time::Duration::from_secs(u64::from(status == 400)),
            &TimeZone::UTC,
        )
    };
    db.try_append(r.recorded().unwrap()).unwrap()
}
#[tokio::test]
async fn summary_and_scoped_rows() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let data = source(&db);
    let mut key = id();
    key.models = vec!["a/*".into()];
    let mut other = id();
    other.key_name = "Laptop".into();
    append(&db, &other, "hidden", "private", 200);
    append(&db, &key, "x", "agent", 400);
    append(&db, &key, "y", "agent", 200);
    db.flush().unwrap();
    let req = request(&format!("/?period=all&callerKey={}&limit=1", other.key_id));
    let mut c = call(&req, None);
    let s = body(summary(c, &data), 200).await;
    assert_eq!(s["path"], "ledger");
    assert_eq!(s["calls"], 3);
    assert_eq!(s["period"], "all");
    assert_eq!(s["since"], "0001-01-01T00:00:00Z");
    assert_eq!(s["callerKeys"].as_array().unwrap().len(), 2);
    c.local = false;
    assert_eq!(requests(c, &data).status(), 403);
    assert_eq!(summary(c, &data).status(), 403);
    c.who = Some(&other);
    let v = body(summary(c, &data), 200).await;
    assert_eq!(v["path"], "");
    assert_eq!(v["calls"], 3);
    c.who = Some(&key);
    for local in [false, true] {
        c.local = local;
        assert_eq!(
            body(summary(c, &data), 403).await["error"]["code"],
            "gateway_key_held"
        );
        let v = body(requests(c, &data), 200).await;
        for bad in ["Laptop", "private", "hidden", &other.key_id] {
            assert!(!v.to_string().contains(bad))
        }
        assert_eq!(v["total"], 2);
        assert_eq!(v["errors"], 1);
        assert_eq!(v["rows"].as_array().unwrap().len(), 1);
        assert_eq!(v["rows"][0]["subagent"], "child");
        assert_eq!(v["rows"][0]["callerKeyLabel"], "Guest");
        for k in ["swapped", "err"] {
            assert!(v["rows"][0].get(k).is_none())
        }
        assert_eq!(v["accounts"][0]["id"], "agent");
        assert_eq!(v["series"][0]["time"], "2026-06-15T00:00:00Z");
        assert_eq!(v["series"][0]["label"], "2026-06-15");
        assert_eq!(v["bucket"], "day");
        assert!(v.get("cache_unknown").is_none());
        assert_eq!(v["rows"][0]["parent_agent"], "parent");
        assert_eq!(v["rows"][0]["model"], "y");
        assert_eq!(v["by"]["callerKey"][0]["id"], key.key_id);
        assert_eq!(v["callerKeys"][0]["name"], "Guest");
    }
    page_filters(data, key).await;
}
async fn page_filters(data: Data<'_>, key: Identity) {
    for (query, n) in [
        ("period=today&failed=1", 1),
        ("period=7d&agent=agent&account=agent&session=agent", 2),
        ("period=last:2h&offset=999", 3),
        ("period=2026-06-10..2026-06-14", 0),
        ("model=x&requested=y", 0),
        ("purpose=unmarked&q=PriVate", 1),
        ("computer=others", 0),
        ("via=direct", 0),
        ("model=x&requested=x", 1),
        ("computer=this", 3),
        ("retried=1", 0),
        ("mismatch=1", 0),
        ("route=21", 0),
        ("day=2026-06-14", 0),
    ] {
        let r = request(&format!("/?{}", query.replace(' ', "%20")));
        let v = body(requests(call(&r, None), &data), 200).await;
        assert_eq!(v["total"], n, "{query}");
        assert!(v["offset"].as_i64().unwrap() <= n);
    }
    let v = body(
        requests(
            call(&request("/?group=session&day=2026-06-15"), Some(&key)),
            &data,
        ),
        200,
    )
    .await;
    assert_eq!(v["groups"][0]["rows"], 2);
    assert_eq!(
        v["accounts"],
        json!([]),
        "grouped pages expose no row accounts"
    );
    assert_eq!(v["groups"][0]["last"], now().to_string());
    let grouped = body(
        requests(
            call(&request("/?group=model&period=today"), Some(&key)),
            &data,
        ),
        200,
    )
    .await;
    assert_eq!(grouped["bucket"], "hour");
    assert_eq!(grouped["groups"][0]["id"], "y");
    assert_eq!(grouped["series"][1]["label"], "2026-06-15T12:00:00");
    assert_eq!(grouped["series"][1]["time"], now().to_string());
    assert_eq!(
        body(requests(call(&request("/?session=none"), None), &data), 200).await["total"],
        0
    );
    assert_eq!(v["groupCount"], 1);
    assert_eq!(v["chartBy"]["callerKey"][0]["calls"], 2);
}
#[tokio::test]
async fn imports_validate_then_commit_once() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let data = source(&db);
    let value = json!({"t":"2026-06-15T11:00:00Z","rid":"one","agent":"cli","provider":"p","model":"x","in":7,"out":5,"status":200,"cost":0.125,"ms":1000,"ttft_ms":200});
    let mut bad = value.clone();
    bad["first_text_ms"] = json!(1);
    let batch = json!([value, bad]).to_string();
    let f = body(
        ingest(call(&post("/", batch.as_bytes()), None), &db, now()),
        400,
    )
    .await;
    assert_eq!(f["error"]["index"], 1);
    assert_eq!(f["error"]["param"], "first_text_ms");
    let mut req = post("/", b"[]");
    assert_eq!(
        body(ingest(call(&req, None), &db, now()), 400).await["error"]["param"],
        "body"
    );
    let raw = value.to_string();
    req = post("/", raw.as_bytes());
    let mut key = id();
    let denied =
        |req: &Request<&[u8]>, who: Option<&Identity>| ingest(call(req, who), &db, now()).status();
    for header in ["origin", "sec-fetch-site", "user-agent"] {
        req.headers_mut()
            .insert(header, "Mozilla/5".parse().unwrap());
        assert_eq!(denied(&req, None), 403);
        req.headers_mut().remove(header);
    }
    key.models.push("a/*".into());
    assert_eq!(denied(&req, Some(&key)), 403);
    req.headers_mut()
        .insert("content-type", "text/plain".parse().unwrap());
    assert_eq!(denied(&req, None), 415);
    assert_eq!(denied(&post("/", &vec![0; (32 << 20) + 1]), None), 413);
    for (n, st) in [(1, "accepted"), (0, "skipped")] {
        let v = body(
            ingest(call(&post("/", raw.as_bytes()), None), &db, now()),
            200,
        )
        .await;
        assert_eq!(v["accepted"], n);
        assert_eq!(v["skipped"], 1 - n);
        assert_eq!(v["records"][0]["status"], st)
    }
    let v = body(requests(call(&request("/?via=reported"), None), &data), 200).await;
    assert_eq!(v["reported"]["calls"], 1);
    assert_eq!(v["through"]["calls"], 0);
    assert_eq!(v["cost"], 0.125);
    assert_eq!(v["decode_ms"], 800);
    assert_eq!(v["timed"], 1);
    assert_eq!(v["ttft_ms"], 200);
    let v = body(requests(call(&request("/?via=through"), None), &data), 200).await;
    assert_eq!(v["total"], 0);
    assert_eq!(v["reported"]["calls"], 1);
}
#[tokio::test]
async fn limit_envelopes_and_issuer() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let mut key = id();
    let r = post("/v1beta/models/a/x:tag:generateContent", b"12345678");
    assert_eq!(limit::gemini_model(r.uri().path()), Some("a/x:tag"));
    for p in ["/v1beta/models/:x", "/v1beta/models/x", "/v1/models/a:x"] {
        assert_eq!(limit::gemini_model(p), None)
    }
    let mut untrusted = call(&r, None);
    untrusted.local = false;
    assert_eq!(limit::get(untrusted, Some(&gate), time()).status(), 403);
    let cap = Limits::new([Limit {
        tokens: 2,
        cache_reads: true,
        ..Default::default()
    }])
    .unwrap();
    key.issuer = Some(Issuer {
        key_id: "parent".into(),
        key_name: "private".into(),
        limits: cap.clone(),
    });
    key.expires = Some(now());
    let balance = body(limit::get(call(&r, Some(&key)), Some(&gate), time()), 200).await;
    assert_eq!(balance["limited"], false);
    assert_eq!(balance["issuerLimits"][0]["tokenLimit"], 2);
    assert_eq!(balance["expires"], now().to_string());
    assert!(!balance.to_string().contains("private"));
    key.limits = cap;
    let c = call(&r, Some(&key));
    let reserve = |c: Call<'_>| {
        limit::reserve(
            c,
            Some(&gate),
            Estimate::default(),
            time(),
            Protocol::Gemini,
        )
    };
    let mut ticket = reserve(c).ok().flatten().unwrap();
    let v = body(limit::get(c, Some(&gate), time()), 200).await;
    assert_eq!(v["limit"]["reserved"], 2);
    assert_eq!(v["limit"]["cacheReads"], true);
    assert_eq!(v["issuerLimits"][0]["inFlight"], 1);
    let e = reserve(c).err().unwrap();
    assert_eq!(e.error_type, "gateway_key_limit");
    assert_eq!(e.reply.headers()["retry-after"], "43200");
    assert_eq!(
        e.reply.headers()["x-magpie-limit-reset"],
        "2026-06-16T00:00:00Z"
    );
    assert_eq!(e.reply.headers()["x-should-retry"], "false");
    assert_eq!(
        body(e.reply, 429).await["error"]["status"],
        "RESOURCE_EXHAUSTED"
    );
    for path in [
        "/mcp/test",
        "/_magpie/x",
        "/v1/messages/count_tokens",
        "/v1/magpie/keys",
    ] {
        assert!(matches!(
            reserve(call(&post(path, b""), Some(&key))),
            Ok(None)
        ))
    }
    assert!(matches!(reserve(call(&request("/"), Some(&key))), Ok(None)));
    ticket.release().unwrap();
    assert_eq!(
        body(limit::get(c, Some(&gate), time()), 200).await["limits"][0].get("reserved"),
        None
    );
    let e = limit::reserve(c, None, Estimate::default(), time(), Protocol::Chat)
        .err()
        .unwrap();
    assert_eq!(e.reply.status(), 503);
    assert_eq!(e.error_type, "gateway_key_limit_off");
}
#[tokio::test]
async fn path_price_uses_decoded_size() {
    use moepie_core::{
        pricing::{Price, PriceLookup, Rates},
        usage::UsageView,
    };
    struct Prices;
    impl PriceLookup for Prices {
        fn price(&self, p: &str, m: &str, _: Timestamp) -> Option<Price> {
            ((p, m) == ("a", "x")).then_some(Price {
                base: Rates {
                    input: 500_000.,
                    ..Default::default()
                },
                ..Default::default()
            })
        }
    }
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.set_view(UsageView {
        prices: std::sync::Arc::new(Prices),
        ..Default::default()
    })
    .unwrap();
    let gate = Limiter::new(&db).unwrap();
    let mut key = id();
    key.limits = Limits::new([Limit {
        cost: 10.,
        ..Default::default()
    }])
    .unwrap();
    let req = post("/v1beta/models/a/x:generateContent", b"12345678");
    let c = call(&req, Some(&key));
    let mut ticket = limit::reserve(
        c,
        Some(&gate),
        Estimate::default(),
        time(),
        Protocol::Gemini,
    )
    .ok()
    .flatten()
    .unwrap();
    let status = body(limit::get(c, Some(&gate), time()), 200).await;
    assert_eq!(status["limit"]["reservedCost"], 1.0);
    ticket.release().unwrap();
}
