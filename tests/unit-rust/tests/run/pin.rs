use super::*;
use moepie_core::access::Edit;
use moepie_gateway::trace::{Origin, Reader};

pub(super) async fn send(r: &Rig, model: &str, pin: &str, status: u16) -> String {
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header(
            "x-magpie-account",
            reqwest::header::HeaderValue::from_bytes(pin.as_bytes()).unwrap(),
        )
        .json(&request(model))
        .send()
        .await
        .unwrap();
    let code = reply.status();
    assert!(!reply.headers().contains_key("x-magpie-account"));
    let text = reply.text().await.unwrap();
    assert_eq!(code, status, "{pin}: {text}");
    text
}
fn keys(r: &Rig) -> &[moepie_core::providers::ProviderKey] {
    &r.frame.generation.providers.get("a").unwrap().keys
}
fn stopped(p: &mut [ProviderSettings]) {
    p[0].keys[0].label = Some("main".into());
    p[0].keys[1].enabled = false;
    p[0].keys[1].label = Some("spare".into());
}

#[tokio::test]
async fn accounts_review_group_only_grant_reads_the_custom_source_once_after_auth() {
    let mut r = Rig::configured(&[], |p| p[0].name = "login-after-first".into(), false).await;
    let (keys, key) = r.credential([Edit::Models(vec!["group/team".into()])]);
    let url = r.keyed_url(keys.clone(), &key).await;
    let get = || {
        r.client
            .get(format!("{url}/v1/magpie/accounts?provider=a&models=full"))
    };
    assert_eq!(get().send().await.unwrap().status(), 403);
    keyed::edit(
        &keys,
        &key,
        Edit::Quotas(true),
        r.gateway.services().clock.now(),
    );
    for expected in ["key", "account"] {
        let body = get().send().await.unwrap().json::<Value>().await.unwrap();
        let rows = body["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{body}");
        for row in rows {
            assert_eq!(row["kind"], expected, "{body}");
            assert!(row.get("models").is_none());
        }
        if expected == "account" {
            assert_eq!(rows[0]["pin"], "a/listed");
            assert_eq!(rows[1]["pin"], "a/extra");
        }
    }
    assert!(r.keys().is_empty());
}

#[tokio::test]
async fn pin_wire_cooling_internal_key_never_uses_a_matching_label() {
    let r = Rig::configured(
        &[(429, "quota exceeded"), OK],
        |p| {
            p[0].keys[0].label = Some(format!("a#{}", p[0].keys[1].id));
        },
        false,
    )
    .await;
    let key = format!("a#{}", keys(&r)[1].id);
    send(&r, "a/m", &key, 429).await;
    assert!(r.resting(1) && !r.resting(0));
    send(&r, "a/m", &key, 429).await;
    assert_eq!(r.keys(), ["a2"]);
}

#[tokio::test]
async fn pin_wire_encoded_name_selects_only_the_decoded_label() {
    let r = Rig::configured(
        &[OK, OK],
        |p| {
            p[0].keys[0].label = Some("%6Eext".into());
            p[0].keys[1].label = Some("next".into());
        },
        false,
    )
    .await;
    for name in ["%6Eext", "%256Eext"] {
        send(&r, "a/m", name, 200).await;
        assert_eq!(cases::route(&r).order.len(), 1);
    }
    assert_eq!(r.keys(), ["a2", "a1"]);
}

#[tokio::test]
async fn pin_wire_malformed_escape_keeps_the_entire_label_literal() {
    let r = Rig::configured(
        &[OK],
        |p| {
            p[0].keys[0].label = Some("name+%ZZ".into());
            p[0].keys[1].label = Some("name%2B%ZZ".into());
        },
        false,
    )
    .await;
    send(&r, "a/m", "name%2B%ZZ", 200).await;
    assert_eq!(r.keys(), ["a2"]);
}

#[tokio::test]
async fn pin_wire_escapes_provider_segments_before_selection() {
    let r = Rig::configured(
        &[OK, OK, OK],
        |p| {
            p[0].id = "P%41é".into();
            p[1].id = "PAé".into();
            p[1].keys = vec![p[0].keys[0].clone()];
        },
        false,
    )
    .await;
    let data = r
        .client
        .get(format!("{}/v1/magpie/accounts", r.url))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let row = &data["data"][0];
    let pin = row["pin"].as_str().unwrap();
    assert_eq!(row["provider"], "P%41é");
    assert!(pin.starts_with("P%2541%C3%A9/"), "{pin}");
    send(&r, "PAé/m", pin, 404).await;
    assert!(r.keys().is_empty());
    send(&r, "P%41é/m", pin, 200).await;
    assert_eq!(r.keys(), ["a1"]);
}

#[tokio::test]
async fn pin_review_messages_count_and_gemini_strip_the_selector() {
    for (path, body, reply) in [
        ("/v1/messages", request("team"), OK),
        (
            "/v1/messages/count_tokens",
            request("team"),
            (200, r#"{"input_tokens":15}"#),
        ),
        (
            "/v1beta/models/team:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":"say hi"}]}]}),
            OK,
        ),
    ] {
        let r = Rig::configured(
            &[reply],
            |p| {
                if path.ends_with("count_tokens") {
                    p[0].endpoints.anthropic = p[0].endpoints.chat.clone();
                }
            },
            false,
        )
        .await;
        let pin = format!("a/{}", keys(&r)[1].legacy_fingerprint());
        let resp = r
            .client
            .post(format!("{}{path}", r.url))
            .header("x-magpie-account", pin)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{path}");
        assert!(!resp.headers().contains_key("x-magpie-account"));
        // The upstream fixture rejects every X-Magpie-* header before recording.
        assert_eq!(r.keys(), ["a2"], "{path}");
        r.idle();
    }
}

#[tokio::test]
async fn pin_review_stopped_obeys_the_remaining_image_route() {
    let r = Rig::configured(
        &[BUSY],
        |p| {
            stopped(p);
            p[1].add_key("b2", Some("spare".into())).unwrap();
            p[1].keys[1].enabled = false;
        },
        false,
    )
    .await;
    let input = json!({"model":"room","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,YQ=="}}]}]});
    let ask = |pin: &str| {
        r.client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-account", pin)
            .json(&input)
            .send()
    };
    let scoped = format!("a/{}", keys(&r)[1].legacy_fingerprint());
    assert_eq!(ask(&scoped).await.unwrap().status(), 404);
    assert!(r.keys().is_empty());
    assert_eq!(ask("spare").await.unwrap().status(), 503);
    assert_eq!(r.keys(), ["b2"]);
}

#[tokio::test]
async fn pin_review_left_rejects_the_first_incompatible_match_without_switching() {
    let r = Rig::configured(
        &[OK, OK],
        |p| {
            stopped(p);
            p[0].name = "pin-left-probe".into();
            p[0].keys[0].models = Some(vec!["m".into()]);
            p[1].keys[0].models = Some(vec!["n".into()]);
            p[1].add_key("b2", Some("spare".into())).unwrap();
            p[1].keys[1].enabled = false;
        },
        false,
    )
    .await;
    let image = json!({"model":"left-probe","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,YQ=="}}]}]});
    let ask = |pin: &str| {
        r.client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-account", pin)
            .json(&image)
            .send()
    };
    assert_eq!(ask("spare").await.unwrap().status(), 404);
    assert!(r.keys().is_empty());
    send(&r, "left-probe", "spare", 200).await;
    let b = &r.frame.generation.providers.get("b").unwrap().keys[1];
    assert_eq!(
        ask(&format!("b/{}", b.legacy_fingerprint()))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(r.keys(), ["a2", "b2"]);
}

#[tokio::test]
async fn pin_review_stopped_key_keeps_a_previous_hard_hold() {
    for (held, code) in [(false, 429), (true, 403)] {
        let r = Rig::configured(&[], stopped, false).await;
        review::seed_rests(&r, held);
        assert!(r.resting(1));
        send(&r, "a/m", "spare", code).await;
        assert!(r.resting(1) && r.keys().is_empty());
    }
}

#[tokio::test]
async fn pin_review_stopped_key_can_probe_an_ordinary_backoff_once() {
    use moepie_core::outage::{Reply, Target, classify};
    let r = Rig::configured(&[BUSY], stopped, false).await;
    let now = r.gateway.services().clock.now();
    let key = format!("a#{}", keys(&r)[1].id);
    r.gateway.services().with(|t, _| {
        let target = Target {
            key: &key,
            model: "m",
            ..Default::default()
        };
        let rest = classify(
            target,
            Reply {
                status: 429,
                headers: &Default::default(),
                body: b"rate limited",
                now,
            },
            &Default::default(),
            t,
        )
        .unwrap()
        .rest
        .unwrap();
        t.record(rest, now);
    });
    assert!(r.resting(1));
    send(&r, "a/m", "spare", 503).await;
    assert_eq!(r.keys(), ["a2"]);
    assert!(r.resting(1));
}

#[tokio::test]
async fn pin_review_unnamed_hint_is_a_reusable_scoped_pin() {
    let mut r = Rig::new(&[OK]).await;
    let target = format!("a/{}", keys(&r)[0].legacy_fingerprint());
    let allowed = credentials::only("a", &keys(&r)[0].id);
    let hidden = keys(&r)[1].legacy_fingerprint();
    r.restricted([Edit::Accounts(allowed), Edit::Quotas(true)])
        .await;
    let msg = send(&r, "a/m", "absent", 404).await;
    assert!(msg.contains(&format!("its accounts are {target}")), "{msg}");
    assert!(!msg.contains(&hidden) && !msg.contains('•'));
    send(&r, "a/m", &target, 200).await;
    assert_eq!(r.keys(), ["a1"]);
}

#[tokio::test]
async fn pin_off_key_alone_never_retries_or_rests() {
    let r = Rig::configured(
        &[
            OK,
            OK,
            OK,
            (401, "Incorrect API key a2"),
            (429, "quota for two hours"),
            BUSY,
            OK,
            OK,
        ],
        stopped,
        false,
    )
    .await;
    let key = &keys(&r)[1];
    let id = key.legacy_fingerprint();
    let scoped = format!("a/{id}");
    for pin in [&scoped, &id, "SPARE"] {
        send(&r, "team", pin, 200).await;
        let route = cases::route(&r);
        assert_eq!(route.order.len(), 1);
        let raw = format!("a#{}", key.id);
        let lane = moepie_gateway::trace::Lane::new("a", "m", &raw);
        assert_eq!(route.order[0].id(), lane.id());
        assert!(!serde_json::to_string(&route).unwrap().contains(&raw));
        assert!(route.left.is_empty());
        assert_eq!(route.tries.len(), 1);
    }
    for (code, reason) in [
        (401, "Incorrect API key"),
        (429, "quota for two hours"),
        (503, "high demand"),
    ] {
        let body = send(&r, "a/m", &scoped, code).await;
        assert!(body.contains(reason) && !body.contains("a2"), "{body}");
        assert!(!r.resting(1) && !r.resting(0));
    }
    send(&r, "a/m", "spare", 200).await;
    send(&r, "a/m", "absent", 404).await;
    assert_eq!(r.keys(), ["a2"; 7]);
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 200);
    assert_eq!(r.keys().last().unwrap(), "a1");
    r.idle();
}

#[tokio::test]
async fn pin_fingerprint_scopes_same_key_and_label_to_a_provider() {
    let r = Rig::configured(
        &[],
        |p| {
            p[1].keys = vec![p[0].keys[1].clone()];
            p[0].keys[1].label = Some("北冥".into());
            p[1].keys[0].label = Some("北冥".into());
            p[0].keys[0].label = Some("invalid%FF+literal".into());
        },
        false,
    )
    .await;
    let id = keys(&r)[1].legacy_fingerprint();
    for p in ["a", "b"] {
        send(&r, "team", &format!("{p}/{id}").to_uppercase(), 200).await;
        let route = cases::route(&r);
        assert!(route.order.iter().all(|l| l.provider == p));
        assert_eq!(route.tries[0].lane.provider, p);
    }
    send(&r, "b/m", &id, 200).await;
    send(&r, "b/m", "b", 200).await;
    send(&r, "a/m", "%E5%8C%97%E5%86%A5", 200).await;
    send(&r, "a/m", "invalid%FF+literal", 200).await;
    send(&r, "a/m", &format!("a#{}", keys(&r)[0].id), 200).await;
    let msg = send(&r, "a/m", "%E5%8D%97%E6%B5%B7", 404).await;
    assert!(msg.contains("南海") && msg.contains("北冥"), "{msg}");
    assert_eq!(r.keys(), ["a2", "a2", "a2", "a2", "a2", "a1", "a1"]);
    send(&r, "a/m", "invalid%25FF+literal", 200).await;
    assert_eq!(r.keys().last().unwrap(), "a1");
}

#[tokio::test]
async fn pin_scope_never_enumerates_hidden_peers() {
    for quotas in [false, true] {
        let mut r = Rig::configured(
            &[OK],
            |p| {
                p[0].keys[0].label = Some("public".into());
                p[0].keys[1].label = Some("private".into());
            },
            false,
        )
        .await;
        let public = &keys(&r)[0];
        let id = public.legacy_fingerprint();
        let allowed = credentials::only("a", &public.id);
        let hidden = keys(&r)[1].legacy_fingerprint();
        let who = r
            .restricted([Edit::Accounts(allowed), Edit::Quotas(quotas)])
            .await;
        send(&r, "a/m", &format!("a/{id}"), 200).await;
        let route = cases::route(&r);
        assert_eq!(route.order.len(), 1);
        assert!(route.left.is_empty());
        assert!(
            r.gateway
                .trace()
                .snapshot(
                    Reader {
                        origin: Origin::Local,
                        who: Some(&who)
                    },
                    0
                )
                .is_err()
        );
        let none = send(&r, "a/m", "nobody", 404).await;
        assert_eq!(none.contains("its accounts are public"), quotas, "{none}");
        assert!(!none.contains("private") && !none.contains(&hidden));
        for pin in ["private", &hidden, &format!("a/{hidden}")] {
            let msg = send(&r, "a/m", pin, 404).await;
            assert_eq!(msg.matches(pin).count(), usize::from(quotas));
            assert_eq!(msg.replace(pin, "nobody"), none);
        }
        assert_eq!(r.keys(), ["a1"]);
    }
}

#[tokio::test]
async fn pin_off_denied_or_barred_never_reaches_a_peer() {
    let mut r = Rig::configured(
        &[],
        |p| {
            stopped(p);
            p[0].keys[1].models = Some(vec!["n".into()]);
        },
        false,
    )
    .await;
    let msg = send(&r, "a/m", "spare", 400).await;
    assert!(msg.contains("account-models") && !msg.contains("plan doesn't list"));
    for limit in [credentials::tokens(100), Edit::Models(vec!["a/*".into()])] {
        // A token-limited caller must reach planning through the real budget ledger.
        let mut held = Rig::configured(&[], stopped, true).await;
        held.restricted([limit]).await;
        let msg = send(&held, "a/m", "spare", 403).await;
        assert!(msg.contains("turned off") && !msg.contains("spare"));
        assert!(held.keys().is_empty());
        held.gateway.services().shutdown().await.unwrap();
    }
    r.restricted([Edit::Models(vec!["a/*".into()])]).await;
    let msg = send(&r, "a/n", "spare", 403).await;
    assert!(msg.contains("turned off") && !msg.contains("spare"));
    assert!(r.keys().is_empty());
}

#[tokio::test]
async fn pin_cannot_restore_a_provider_with_no_regular_lane() {
    let r = Rig::configured(
        &[],
        |p| {
            stopped(p);
            p[0].keys[0].enabled = false;
        },
        false,
    )
    .await;
    let ordinary = r.post(CHAT, request("a/m")).await;
    assert_eq!(ordinary.status(), 404);
    let error = ordinary.text().await.unwrap();
    assert_eq!(send(&r, "a/m", "spare", 404).await, error);
    assert!(!error.contains("spare") && r.keys().is_empty());
}

#[tokio::test]
async fn pin_cooldown_discloses_only_the_permitted_label() {
    for quotas in [false, true] {
        let mut r = Rig::configured(
            &[],
            |p| {
                p[0].keys[0].label = Some("shown".into());
                p[0].keys[1].label = Some("hidden-peer".into());
            },
            false,
        )
        .await;
        let id = keys(&r)[0].legacy_fingerprint();
        let account = credentials::only("a", &keys(&r)[0].id);
        r.restricted([Edit::Accounts(account), Edit::Quotas(quotas)])
            .await;
        review::seed_rests(&r, false);
        let msg = send(&r, "a/m", &id, 429).await;
        assert!(
            msg.contains("rests until") && msg.contains("no other account is tried"),
            "{msg}"
        );
        assert_eq!(msg.contains("shown"), quotas);
        assert!(!msg.contains("hidden-peer"));
        assert!(!msg.contains("quota exceeded") && !msg.contains("a#") && !msg.contains(&id));
        assert!(r.keys().is_empty());
    }
}

#[tokio::test]
async fn pin_caps_keep_other_accounts_private() {
    let mut r = Rig::configured(&[OK], |p| p[0].name = "cap-after-first".into(), false).await;
    r.restricted([Edit::Models(vec!["group/keep".into()])])
        .await;
    send(&r, "keep", "a/listed", 200).await;
    let msg = send(&r, "keep", "listed", 429).await;
    assert!(
        msg.contains("past the cap") && !msg.contains("listed") && !msg.contains("extra"),
        "{msg}"
    );
    assert_eq!(r.keys(), ["a1"]);
}
