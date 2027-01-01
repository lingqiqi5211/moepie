//! Dedicated decision endpoints must never be treated as chat lanes.
use super::*;
use futures_util::future::BoxFuture;
use moepie_core::{access::Edit, clock::Timestamp, outage::Target};
use moepie_gateway::{
    live::{Accounts, Generation, ReadingScope},
    plan::Readings,
};
use serde_json::value::to_raw_value;
use std::collections::HashSet;

const COUNT: &str = "/v1/messages/count_tokens";

#[derive(Default)]
struct Scopes(Mutex<Vec<HashSet<String>>>);

impl Accounts for Scopes {
    fn readings<'a>(&'a self, _: &'a Generation, _: Timestamp) -> BoxFuture<'a, Option<Readings>> {
        panic!("unscoped account read")
    }

    fn route_readings<'a>(
        &'a self,
        _: &'a Frame,
        _: Timestamp,
        scope: ReadingScope<'a>,
    ) -> BoxFuture<'a, Option<Readings>> {
        if let ReadingScope::Route { providers, .. } = scope {
            self.0.lock().unwrap().push(providers.clone());
        }
        Box::pin(async { Some(Readings::default()) })
    }
}

fn frame(base: &str) -> Arc<Frame> {
    let mut config = GatewayConfig::default();
    for (id, models) in [
        ("judge", vec![]),
        ("picked", vec!["manual", "shared"]),
        ("mixed", vec!["m", "shared"]),
        ("chat", vec!["shared"]),
    ] {
        let mut p = ProviderSettings::new(id);
        p.models = models.into_iter().map(str::to_owned).collect();
        if id != "chat" {
            p.decide = Some(format!("{base}/{id}/decide"));
        }
        if matches!(id, "mixed" | "chat") {
            p.endpoints.chat = Some(format!("{base}/{id}/v1"));
        }
        p.add_key(&format!("fixture-{id}"), None).unwrap();
        for (name, limit) in [("maxRPM", 10), ("maxConcurrency", 1)] {
            p.routing.insert(name.into(), to_raw_value(&limit).unwrap());
        }
        config.providers.providers.push(p);
    }
    let mut g = Arc::try_unwrap(Frame::explicit(config).generation)
        .ok()
        .unwrap();
    let inputs = groups::Inputs {
        providers: g.providers.clone(),
        catalog: g.catalog.clone(),
        metadata: Default::default(),
        preferences: Default::default(),
        now: SystemClock.now(),
        defaults: Default::default(),
    };
    // A pre-existing mixed group can reach the planner without being edited.
    let saved = serde_json::from_value(json!({"groups":[
        {"id":"judges","members":["judge/unlisted","picked/manual"]},
        {"id":"legacy","routing":"order","members":["judge/unlisted","mixed/m"]},
        {"id":"classified","routing":"order","members":["mixed/m","chat/shared"],
         "classifier":"judge/unlisted","rules":[{"intent":"write code","use":"chat/shared"}]}
    ]}))
    .unwrap();
    g.groups = Arc::new(groups::Snapshot::build(inputs, saved));
    Arc::new(Frame::new(Arc::new(g), None))
}

async fn rig() -> (Rig, Arc<Scopes>) {
    let seen = RecordedRequests::default();
    let observer = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, body: Bytes| {
        observer.lock().unwrap().push((
            uri.path().to_owned(),
            serde_json::from_slice(&body).unwrap_or_default(),
        ));
        async { reply(OK) }
    });
    let (base, peer) = listen(app).await;
    let frame = frame(&base);
    let fixed = frame.clone();
    let scopes = Arc::new(Scopes::default());
    let mut services = Services::memory(Arc::new(SystemClock));
    services.accounts = Some(scopes.clone());
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let sockets = moepie_gateway::Sockets::default();
    let gateway = Gateway::listen(
        move || fixed.clone(),
        sockets.clone(),
        client.clone(),
        services,
    );
    let (url, server) = listen(moepie_gateway::routes(gateway.clone())).await;
    let r = Rig {
        url,
        client,
        gateway,
        frame,
        seen,
        sockets,
        tasks: vec![peer, server],
        home: TestSandbox::new(),
    };
    (r, scopes)
}

fn lane(r: &Rig, provider: &str) -> String {
    let p = r.frame.generation.providers.get(provider).unwrap();
    format!("{}#{}", provider, p.keys[0].id)
}

fn untouched(r: &Rig, scopes: &Scopes) {
    use moepie_gateway::trace::{Origin, Reader};
    r.idle();
    let reader = Reader {
        origin: Origin::Local,
        who: None,
    };
    let snapshot = r.gateway.trace().snapshot(reader, 0).unwrap();
    for route in &snapshot.routes {
        for attempt in &route.tries {
            assert!(!matches!(
                attempt.lane.provider.as_str(),
                "judge" | "picked"
            ));
        }
    }
    let admission = r.gateway.admission();
    for (provider, model) in [("judge", "unlisted"), ("picked", "manual")] {
        let key = lane(r, provider);
        assert_eq!(admission.rpm_used(&key), 0, "{provider}");
        assert!(!admission.lanes().contains_key(&key));
        r.gateway.services().with(|table, _| {
            let target = Target {
                key: &key,
                model,
                ..Default::default()
            };
            assert!(table.active(target, SystemClock.now()).is_none());
        });
        let reads = scopes.0.lock().unwrap();
        assert!(reads.iter().all(|set| !set.contains(provider)), "{reads:?}");
    }
}

#[tokio::test]
async fn qualified_decisions_and_their_group_reject_chat_before_count_estimation() {
    let (r, scopes) = rig().await;
    let listing = r.frame.generation.catalog.listing("judge").unwrap();
    assert!(listing.decision("unlisted").is_none());
    let listed = listing.decisions.first().unwrap();
    assert_eq!(listed.id, format!("judge/{}", listed.model.id));
    let mut unexpected = Vec::new();
    for id in [
        "judge/unlisted",
        "picked/manual",
        &listed.id,
        "group/judges",
    ] {
        for path in [CHAT, COUNT] {
            let response = r.post(path, request(id)).await;
            let status = response.status();
            let body = response.text().await.unwrap();
            if status != 400 || !body.contains("only decides") {
                unexpected.push((path, id, status, body));
            }
        }
    }
    assert!(unexpected.is_empty(), "unexpected replies: {unexpected:?}");
    assert!(r.keys().is_empty());
    untouched(&r, &scopes);
}

#[tokio::test]
async fn bare_decision_pick_is_unknown_and_counted_locally() {
    let (r, scopes) = rig().await;
    let generation = &r.frame.generation;
    let listed = &generation.catalog.listing("judge").unwrap().decisions[0];
    let name = listed.model.id.as_str();
    // Two sources make a bare name ambiguous even if the index admits decisions.
    let mut config = GatewayConfig::default();
    let judge = generation.providers.get("judge").unwrap().clone();
    config.providers.providers.push(judge);
    let solo = Frame::explicit(config).generation;
    assert_eq!(
        solo.groups.resolve(&listed.id),
        Some(("judge".into(), name.into()))
    );
    let catalog = solo.catalog.listing("judge").unwrap();
    assert!(catalog.decision(name).is_some());
    assert!(catalog.available.iter().any(|e| e.model.id == name));
    assert_eq!(solo.groups.resolve(name), None);

    let picked = generation.catalog.listing("picked").unwrap();
    assert!(picked.decision(name).is_some());
    assert!(picked.exposed.iter().any(|e| e.model.id == "manual"));
    for id in ["manual", name] {
        assert!(generation.groups.resolve(id).is_none(), "{id}");
        assert_eq!(r.post(CHAT, request(id)).await.status(), 404, "{id}");
        let count = r.post(COUNT, request(id)).await;
        assert_eq!(count.status(), 200, "{id}");
        let body = count.json::<Value>().await.unwrap();
        assert!(body["input_tokens"].as_u64().unwrap() > 0);
    }
    assert!(r.keys().is_empty());
    untouched(&r, &scopes);
}

#[tokio::test]
async fn chat_namesakes_exclude_the_decision_pick_from_auto_groups() {
    let (r, scopes) = rig().await;
    let groups = &r.frame.generation.groups;
    let (_, members) = groups.find("auto/shared").unwrap();
    assert_eq!(
        members
            .iter()
            .map(|m| m.provider.as_str())
            .collect::<Vec<_>>(),
        ["mixed", "chat"]
    );
    // mixed/m also belongs to the saved mixed group. Its fallback would
    // include that group's balance reads in this bare-name control.
    for model in ["shared", "auto/shared", "mixed/shared"] {
        assert_eq!(r.post(CHAT, request(model)).await.status(), 200);
    }
    let paths = r.keys();
    assert_eq!(paths.len(), 3);
    assert!(paths.iter().all(|p| matches!(
        p.as_str(),
        "/mixed/v1/chat/completions" | "/chat/v1/chat/completions"
    )));
    untouched(&r, &scopes);
}

#[tokio::test]
async fn saved_mixed_group_skips_decision_before_usage_and_admission() {
    let (r, scopes) = rig().await;
    let (_, members) = r.frame.generation.groups.find("group/legacy").unwrap();
    assert_eq!(members[0].provider, "judge");
    let reply = r.post(CHAT, request("group/legacy")).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(r.keys(), ["/mixed/v1/chat/completions"]);
    let trace = cases::route(&r);
    assert_eq!(trace.tries.len(), 1);
    assert_eq!(trace.tries[0].lane.provider, "mixed");
    assert_eq!(r.gateway.admission().rpm_used(&lane(&r, "mixed")), 1);
    assert!(scopes.0.lock().unwrap().iter().any(|s| s.contains("mixed")));
    untouched(&r, &scopes);
}

#[tokio::test]
async fn missing_decision_classifier_keeps_the_main_chat_available() {
    let (r, scopes) = rig().await;
    let reply = r.post(CHAT, request("group/classified")).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(r.keys(), ["/mixed/v1/chat/completions"]);
    untouched(&r, &scopes);
}

#[tokio::test]
async fn restricted_key_cannot_learn_an_unlisted_decision_name() {
    let (mut r, scopes) = rig().await;
    r.restricted([Edit::Accounts(credentials::only("chat", "seat"))])
        .await;
    for path in [CHAT, COUNT] {
        let response = r.post(path, request("judge/unlisted")).await;
        assert_eq!(response.status(), 403);
        let text = response.text().await.unwrap();
        for hidden in ["judge", "unlisted", "only decides"] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
    assert!(r.keys().is_empty());
    untouched(&r, &scopes);
}
