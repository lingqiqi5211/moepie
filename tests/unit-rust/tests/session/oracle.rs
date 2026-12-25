//! Replay synthetic 0.1.17 records. Compare the partition of conversations in
//! both directions since the opaque digest formats intentionally differ.
use super::*;
use moepie_gateway::{
    affinity::{Affinity, Policy},
    session::SessionKey,
};
use moepie_protocol::ir::Usage;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct Row {
    protocol: String,
    body: String,
    headers: HashMap<String, Vec<String>>,
    kind: String,
    parent: String,
    turnid: String,
    id: String,
    ruled: Option<String>,
    prompt: String,
    preset: String,
    url: String,
    eligible: bool,
    mode: String,
    routing: String,
    fallback: bool,
    busy: bool,
    age: i64,
    cache: u64,
    owner: String,
    turn: usize,
    within: bool,
    why: String,
    kept: bool,
    first: String,
    count: usize,
}
impl Row {
    fn identify(&self) -> Session {
        let protocol = match self.protocol.as_str() {
            "chat" => Protocol::Chat,
            "responses" => Protocol::Responses,
            "anthropic" => Protocol::Messages,
            "gemini" => Protocol::Gemini,
            _ => panic!("unexpected protocol"),
        };
        let mut headers = HeaderMap::new();
        for (name, values) in &self.headers {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                values[0].parse().unwrap(),
            );
        }
        let req = parse(protocol, self.body.as_bytes()).unwrap();
        let s = Session::identify(&headers, self.body.as_bytes(), &req);
        assert_eq!(s.kind, self.kind);
        assert_eq!(s.title_parent.as_deref().unwrap_or_default(), self.parent);
        assert_eq!(s.turn_id, self.turnid);
        assert_eq!(
            s.turn,
            Turn {
                number: self.turn,
                within: self.within
            }
        );
        let mut c = route("p");
        assert_eq!(s.prompt_cache_key(&c, &req).unwrap(), self.prompt);
        let p = Arc::make_mut(&mut c.provider);
        p.preset = Some(self.preset.clone());
        p.endpoints.chat = Some(self.url.clone());
        assert_eq!(s.prompt_cache_key(&c, &req).is_some(), self.eligible);
        s
    }
    fn check_policy(&self, key: SessionKey, turn: Turn) {
        let t = Affinity::default();
        if !self.owner.is_empty() {
            let u = Usage {
                cache_read: Some(self.cache),
                ..Default::default()
            };
            t.remember(key, &route(&self.owner), completion(0, &u, false, 0));
        }
        let mut cs = vec![route("a"), route("b")];
        cs[1].fallback = self.fallback;
        cs[1].row.busy = self.busy;
        let policy = Policy {
            turn,
            mode: &self.mode,
            routing: &self.routing,
            ..Default::default()
        };
        let decision = t.decide(key, policy, &cs, (self.age * 1000, Mode::Advance));
        assert_eq!(decision.why, self.why);
        assert_eq!(decision.kept.is_some(), self.kept);
        decision.apply(&mut Scheduler::default(), &mut cs);
        assert_eq!(cs[0].row.key, self.first);
        assert_eq!(cs.len(), self.count);
    }
}

#[test]
fn session_reference() {
    let data = match std::env::var_os("MOEPIE_SESSION_REFERENCE") {
        Some(path) => std::fs::read_to_string(path).unwrap(),
        None => include_str!("go-53919.jsonl").to_owned(),
    };
    let mut forward = HashMap::new();
    let mut reverse = HashMap::new();
    for line in data.lines() {
        let r: Row = serde_json::from_str(line).unwrap();
        let mut s = r.identify();
        let key = s.routing_key("", "p", false);
        // The old ID ignored helper metadata. Verify that partition too,
        // then require a one-to-one match for (old ID, helper kind).
        let kind = std::mem::take(&mut s.kind);
        let plain = s.key("", "p");
        let routed = s.routing_key("", "group/root", true);
        s.kind = kind;
        for (id, base, actual) in std::iter::once((&r.id, plain, key)).chain(
            r.ruled
                .as_ref()
                .map(|id| (id, routed, s.routing_key("", "group/root", true))),
        ) {
            for (kind, value) in [("", base), (r.kind.as_str(), actual)] {
                let pair = (id.clone(), kind.to_owned());
                assert_eq!(*forward.entry(pair.clone()).or_insert(value), value);
                assert_eq!(reverse.entry(value).or_insert_with(|| pair.clone()), &pair);
            }
        }
        r.check_policy(key, s.turn);
    }
    assert!(forward.len() > 1);
}
