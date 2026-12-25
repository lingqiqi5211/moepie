use super::*;

fn check(t: Target<'_>, status: u16, body: &str, h: &HeaderMap, o: &Options<'_>) -> Decision {
    classify(
        t,
        Reply {
            status,
            body: body.as_bytes(),
            headers: h,
            now: now(),
        },
        o,
        &RestTable::default(),
    )
    .unwrap()
}

#[test]
fn adapter_facts() {
    let mut h = HeaderMap::new();
    let mut o = Options {
        shared_pool: true,
        antigravity_turn: true,
        ..Default::default()
    };
    let free = Target {
        vendor: Vendor::OpenRouter,
        model: "alpha:free",
        ..target()
    };
    let d = check(free, 429, "too many requests", &h, &o);
    assert!(d.shared_pool);
    assert_eq!(d.class, FailureClass::Model);
    assert!(!check(target(), 429, "too many requests", &h, &o).shared_pool);
    let ag = Target {
        agent: "antigravity",
        vendor: Vendor::Antigravity,
        ..target()
    };
    let msg = "Resource has been exhausted. Check quota.";
    assert_eq!(check(ag, 429, msg, &h, &o).reason, Reason::Prompt);
    assert_eq!(check(target(), 429, msg, &h, &o).reason, Reason::Quota);
    o.antigravity_turn = false;
    let d = check(ag, 429, msg, &h, &o);
    assert!(d.no_allowance_reading);
    assert_eq!(d.reason, Reason::Quota);
    let relay = Target {
        vendor: Vendor::Remote,
        ..target()
    };
    h.insert("x-magpie-key-limit-there", 1.into());
    assert_eq!(check(relay, 429, msg, &h, &o).class, FailureClass::Account);
    h.clear();
    h.insert("x-magpie-answered-there", "p".parse().unwrap());
    h.insert("x-magpie-named-status", 429.into());
    h.insert("x-magpie-resets-at", (now().as_second() + 700).into());
    let d = check(target(), 502, "rate limit", &h, &o);
    assert_eq!(d.status, 429);
    assert_eq!(d.passing, None);
    assert!(d.vendor_said_when);
    let r = d.rest.unwrap();
    assert!(r.remote);
    assert_eq!(r.until, now() + secs(700));
    assert!(!r.vendor_timed());
    h.clear();
    h.insert("retry-after", 123.into());
    let d = check(target(), 503, "high demand", &h, &o);
    let r = d.rest.unwrap();
    assert!(r.vendor_time);
    assert_eq!(r.until, now() + secs(123));
    h.clear();
    h.insert("retry-after", 5.into());
    let d = check(target(), 429, "rate limit", &h, &o);
    assert!(d.vendor_said_when);
    assert!(!d.rest.unwrap().vendor_time);
}
#[test]
fn vendor_boundaries() {
    let h = HeaderMap::new();
    let o = Options::default();
    let claude = Target {
        vendor: Vendor::Claude,
        agent: "claude",
        model: "claude-sonnet-4",
        ..target()
    };
    for (t, status, s, reason) in [
        (
            claude,
            401,
            "Not logged in · Please run /login",
            Reason::Auth,
        ),
        (
            Target {
                vendor: Vendor::Gemini,
                agent: "gemini",
                ..target()
            },
            404,
            "NOT_FOUND",
            Reason::Unserved,
        ),
        (
            Target {
                vendor: Vendor::Zcode,
                plugin: true,
                model: "alpha-trial",
                ..target()
            },
            405,
            "request has been blocked",
            Reason::Unserved,
        ),
        (
            Target {
                vendor: Vendor::Zcode,
                plugin: true,
                model: "alpha-trial",
                ..target()
            },
            503,
            "405 Method Not Allowed — the provider's network firewall blocked requests from this IP; wait a while, or switch to another network or proxy",
            Reason::Unserved,
        ),
        (
            Target {
                agent: "codex",
                vendor: Vendor::Codex,
                user: "test",
                ..target()
            },
            401,
            "token_revoked",
            Reason::Auth,
        ),
    ] {
        assert_eq!(check(t, status, s, &h, &o).reason, reason);
        assert_ne!(one(status, s).reason, reason);
    }
    let codex = Target {
        agent: "codex",
        vendor: Vendor::Codex,
        ..target()
    };
    assert_eq!(
        check(codex, 402, "credits exhausted", &h, &o)
            .rest
            .unwrap()
            .until,
        now() + secs(18000)
    );
    assert_eq!(
        one(402, "credits exhausted").rest.unwrap().until,
        now() + secs(1800)
    );
    for (t, s) in [
        (claude, "you hit your sonnet limit"),
        (
            Target {
                vendor: Vendor::Zcode,
                plugin: true,
                model: "beta-trial",
                ..target()
            },
            "ZCode's limited quota for beta is exhausted or temporarily unavailable",
        ),
        (
            Target {
                vendor: Vendor::Antigravity,
                ..target()
            },
            "agy bridge: Antigravity quota reached: individual quota reached. Resets in 115h0m0s.",
        ),
    ] {
        assert_eq!(check(t, 429, s, &h, &o).class, FailureClass::Model);
        assert_eq!(one(429, s).class, FailureClass::Account)
    }
    assert_eq!(one(429, "Quota exceeded per minute").reason, Reason::Rate);
    assert_eq!(one(429, "Quota exceeded per day").reason, Reason::Quota);
    assert_eq!(one(429, "high demand").reason, Reason::Rate);
    assert_eq!(
        one(429, "high demand with insufficient balance").reason,
        Reason::Credit
    );
    assert_eq!(
        one(400, r#"{"error":{"message":"\u4f59\u989d\u4e0d\u8db3"}}"#).reason,
        Reason::Credit
    );
}
#[test]
fn local_policy_limits() {
    let h = HeaderMap::new();
    let o = Options {
        no_fail_rest: true,
        limit_rest_off: true,
        context: 1000,
        tokens: 1200,
        offline: true,
        ..Default::default()
    };
    for (status, msg, reason) in [
        (503, "down", Reason::Overflow),
        (502, "dial tcp failed", Reason::Offline),
        (429, "rate limited", Reason::Rate),
        (402, "insufficient credit", Reason::Credit),
        (400, "quota exceeded", Reason::Quota),
    ] {
        let d = check(target(), status, msg, &h, &o);
        assert_eq!(d.reason, reason);
        assert!(d.rest.is_none());
    }
    let o = Options { tokens: 1199, ..o };
    assert_eq!(check(target(), 503, "down", &h, &o).reason, Reason::Other);
    assert!(check(target(), 503, "down", &h, &o).rest.is_none());
    assert!(check(target(), 401, "denied", &h, &o).rest.is_some());
    let o = Options {
        quota_rest: Some(secs(7200)),
        ..Default::default()
    };
    let mut h = HeaderMap::new();
    h.insert("retry-after", 9999.into());
    assert_eq!(
        check(target(), 429, "quota exceeded", &h, &o)
            .rest
            .unwrap()
            .until,
        now() + secs(7200)
    );
    let t = Target {
        allowance_id: "meter",
        ..target()
    };
    let mut table = RestTable::default();
    table.record(
        check(t, 429, "quota reached", &HeaderMap::new(), &o)
            .rest
            .unwrap(),
        now(),
    );
    table.renewed("", "other", false, now());
    assert!(table.active(t, now()).is_some());
    table.renewed("", "meter", false, now());
    assert!(table.active(t, now()).is_none());
    let bare = one(
        400,
        r#"{"error":{"code":"invalid_request","message":"The request body did not arrive in time."}}"#,
    );
    assert_eq!(bare.passing, Some(secs(1)));
    assert!(bare.rest.is_none());
}
