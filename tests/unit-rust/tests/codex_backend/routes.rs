use super::{HeaderMap, Method, PIN};
use axum::http::StatusCode;
use moepie_gateway::codex::routes::*;

#[test]
fn paths() {
    let mut h = HeaderMap::new();
    for (m, path, want) in [
        (Method::GET, "/models", Endpoint::Models),
        (Method::POST, "/responses", Endpoint::Responses),
        (Method::POST, "/responses/compact", Endpoint::Compact),
        (Method::POST, "/alpha/search", Endpoint::Search),
        (Method::POST, "/models", Endpoint::Relay("/models")),
        (Method::GET, "/responses", Endpoint::Relay("/responses")),
    ] {
        assert_eq!(endpoint(&m, &format!("{PREFIX}{path}"), &h), Ok(want));
    }
    h.insert("upgrade", "WeBSocket".parse().unwrap());
    for rest in [
        "/responses/compact",
        "/models",
        "/alpha/search",
        "/responses/",
        "/",
    ] {
        assert_eq!(
            endpoint(&Method::GET, &format!("{PREFIX}{rest}"), &h)
                .unwrap_err()
                .0,
            426
        );
    }
    let p = format!("{PREFIX}/responses");
    assert_eq!(endpoint(&Method::GET, &p, &h), Ok(Endpoint::Socket));
    assert_eq!(endpoint(&Method::POST, &p, &h), Ok(Endpoint::Responses));
    h.insert("upgrade", "h2c".parse().unwrap());
    assert_eq!(
        endpoint(&Method::GET, &p, &h),
        Ok(Endpoint::Relay("/responses"))
    );
    for path in ["/v1/responses", "/backend-api/codexX/responses"] {
        assert_eq!(endpoint(&Method::GET, path, &h).unwrap_err().0, 404);
    }
}
#[test]
fn rewritten_paths_cannot_relay() {
    let h = HeaderMap::new();
    for (method, path) in [
        (Method::POST, "/./responses"),
        (Method::POST, "/a/../responses"),
        (Method::GET, "/%2e/models"),
        (Method::GET, "/models "),
    ] {
        assert_eq!(
            endpoint(&method, &format!("{PREFIX}{path}"), &h)
                .unwrap_err()
                .0,
            400
        );
    }
}
#[test]
fn route_native() {
    use Endpoint::{Compact, Responses, Search};
    let mut h = HeaderMap::new();
    let mut p = Pool::default();
    assert_eq!(p.decide(Responses, &h, "").unwrap_err().0, 400);
    assert_eq!(p.decide(Search, &h, ""), Ok(Decision::Relay));
    assert_eq!(p.decide(Endpoint::Models, &h, "m").unwrap_err().0, 400);
    assert_eq!(p.decide(Compact, &h, "group/m").unwrap_err().0, 400);
    assert_eq!(p.decide(Compact, &h, "m"), Ok(Decision::Compact));
    p.disabled = true;
    assert_eq!(p.decide(Responses, &h, "m").unwrap_err().0, 403);
    assert_eq!(p.decide(Search, &h, "m"), Ok(Decision::Relay));
    assert_eq!(
        p.decide(Responses, &h, "group/m"),
        Ok(Decision::Plan("group/m".into()))
    );
    p.disabled = false;
    let plan = || Ok(Decision::Plan("codex/m".into()));
    p.restricted = true;
    assert_eq!(p.decide(Responses, &h, "m"), plan());
    p.restricted = false;
    p.checkpoint = true;
    assert_eq!(p.decide(Responses, &h, "m"), Ok(Decision::Relay));
    p.resolved = true;
    assert_eq!(p.decide(Responses, &h, "m"), plan());
    assert_eq!(p.decide(Search, &h, "m"), Ok(Decision::Relay));
    p.checkpoint = false;
    assert_eq!(p.decide(Responses, &h, "m"), Ok(Decision::Relay));
    p.capped = true;
    assert_eq!(p.decide(Responses, &h, "m"), plan());
    p.capped = false;
    p.alternatives = true;
    assert_eq!(p.decide(Search, &h, "m"), plan());
    p.alternatives = false;
    p.held_known = true;
    p.signed_in = "a";
    for (id, use_pool) in [("a", true), ("", true), ("foreign", false)] {
        h.insert("chatgpt-account-id", id.parse().unwrap());
        assert_eq!(
            p.decide(Responses, &h, "m"),
            if use_pool {
                plan()
            } else {
                Ok(Decision::Relay)
            }
        );
    }
    h.insert(PIN, "one".parse().unwrap());
    assert_eq!(p.decide(Responses, &h, "m"), plan());
    h.insert("authorization", "Bearer sk-test".parse().unwrap());
    assert_eq!(
        p.decide(Responses, &h, "m").unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    p.masked_route = Some("local/m");
    assert_eq!(
        p.decide(Responses, &h, "m"),
        Ok(Decision::Plan("local/m".into()))
    );
    assert_eq!(p.decide(Search, &h, "m"), Ok(Decision::Relay));
}
#[test]
fn rescue_and_spares() {
    use Availability::*;
    let mut h = HeaderMap::new();
    let options = [Revoked, Resting, Ready, Ready];
    for (n, want) in [(0, None), (1, Some(0)), (2, Some(1)), (4, Some(2))] {
        assert_eq!(spare(&h, true, &options[..n]), want);
    }
    assert_eq!(spare(&h, false, &options), None);
    assert!(relay_allowed(&h, "m", false).is_ok());
    for (model, masking) in [("group/m", false), ("m", true)] {
        assert_eq!(relay_allowed(&h, model, masking).unwrap_err().0, 400);
    }
    h.insert(PIN, "a".parse().unwrap());
    assert_eq!(relay_allowed(&h, "m", false).unwrap_err().0, 400);
    assert_eq!(spare(&h, true, &options), None);
    h.remove(PIN);
    h.insert("authorization", "sk-test".parse().unwrap());
    assert_eq!(spare(&h, true, &options), None);
    for bits in 0..16 {
        let r = Rescue {
            local_codex: bits & 1 != 0,
            claimed: bits & 2 != 0,
            restricted: bits & 4 != 0,
            known_native: bits & 8 != 0,
        };
        assert_eq!(r.permits("m"), bits == 9);
        assert!(!r.permits("") && !r.permits("a/b"));
    }
}
