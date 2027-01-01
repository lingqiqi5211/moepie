use super::*;

fn id(n: u32) -> Id {
    Id::new(n).unwrap()
}

fn request() -> Save {
    Save {
        id: id(1),
        serial: id(1),
        kind: Kind::Renew,
        change: Box::new(Change {
            key: "demo".into(),
            body: Some("{}".into()),
            expected: [("demo".into(), Some("{}".into()))].into(),
            markers: [("demo".into(), "synthetic-marker".into())].into(),
            reconnect: false,
            observed: None,
        }),
        before: u64::MAX,
        binding: Some("seat".into()),
        index: None,
        ticket: Some(id(1)),
    }
}

fn selected(gens: &SeatGens) -> Scope {
    let mut scope = Scope::default();
    scope.providers.insert("demo".into(), 0);
    begin_usage(&mut scope, gens);
    scope
}

fn begin_usage(scope: &mut Scope, gens: &SeatGens) {
    let request = ToHost::Usage {
        v: Version::V1,
        id: id(1),
        params: rpc::Target {
            provider: "demo".into(),
            account: "demo".into(),
            binding: "seat".into(),
            proxy: "direct".into(),
            global: None,
        },
    };
    scope.begin(
        id(1),
        &request,
        Instant::now() + Duration::from_secs(10),
        gens,
    );
}

fn reserve_req(id: Id, ticket: Id, key: &str, binding: Option<String>) -> Reserve {
    Reserve {
        id,
        ticket,
        key: key.into(),
        binding,
    }
}

#[test]
fn reservations_belong_to_one_session_call_and_binding() {
    let gens = SeatGens::default();
    let mut scope = selected(&gens);
    let mut save = request();
    assert!(scope.permit(&save, &gens).is_err());
    scope
        .reserve(
            reserve_req(id(1), id(1), "demo", save.binding.clone()),
            &gens,
        )
        .unwrap();
    assert!(selected(&gens).permit(&save, &gens).is_err());
    save.id = id(2);
    assert!(scope.permit(&save, &gens).is_err());
    save.id = id(1);
    save.binding = Some("other".into());
    assert!(scope.permit(&save, &gens).is_err());
    save.binding = Some("seat".into());
    save.change.expected.insert("other".into(), None);
    assert!(scope.permit(&save, &gens).is_err());
    save.change.expected.remove("other");
    scope.retire();
    assert!(scope.permit(&save, &gens).is_ok());
    assert!(scope.permit(&save, &gens).is_err());
    scope.complete(save.id, save.ticket, false, Status::Unknown);
    assert!(scope.permit(&save, &gens).is_err());
}

#[test]
fn two_busy_results_consume_the_renewal_ticket() {
    let gens = SeatGens::default();
    let mut scope = selected(&gens);
    let mut save = request();
    scope
        .reserve(
            reserve_req(id(1), id(1), "demo", save.binding.clone()),
            &gens,
        )
        .unwrap();
    save.before = 1_000;
    assert!(scope.permit(&save, &gens).is_ok());
    scope.complete(save.id, save.ticket, false, Status::Busy);
    save.serial = id(2);
    save.before = 1_001;
    assert!(matches!(scope.permit(&save, &gens), Err(Status::Changed)));
    save.before = 1_000;
    assert!(scope.permit(&save, &gens).is_ok());
    scope.complete(save.id, save.ticket, false, Status::Busy);
    save.serial = id(3);
    assert!(matches!(scope.permit(&save, &gens), Err(Status::Changed)));
}

fn late_save() -> Save {
    Save {
        id: id(1),
        serial: id(1),
        kind: Kind::Late,
        change: Box::new(Change {
            key: "demo".into(),
            body: Some(r#"{"type":"oauth","access":"next","refresh":"rot"}"#.into()),
            expected: [(
                "demo".into(),
                Some(r#"{"type":"oauth","access":"old","refresh":"ref"}"#.into()),
            )]
            .into(),
            markers: Default::default(),
            reconnect: false,
            observed: Some(rpc::AuthVersion {
                modified: "100".into(),
                size: 42,
                created: None,
                inode: Some("1".into()),
            }),
        }),
        before: u64::MAX,
        binding: Some("seat".into()),
        index: Some(0),
        ticket: None,
    }
}

fn discarded_scope(gens: &SeatGens) -> Scope {
    let mut scope = selected(gens);
    scope.discard(id(1));
    scope
}

#[test]
fn owner_and_late_permits_match_the_host_cases() {
    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        specs: Vec<String>,
        winner: usize,
        prefer: Option<String>,
        failed: Option<usize>,
        #[serde(default)]
        excluded: Vec<usize>,
    }

    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../../plugin-host/ownership.json")).unwrap();
    assert_eq!(cases.len(), 20);
    let mut mismatches = Vec::new();
    for case in cases {
        let plugins = case
            .specs
            .into_iter()
            .enumerate()
            .map(|(i, spec)| {
                let ok = Some(i) != case.failed;
                let eligible = ok && !case.excluded.contains(&i);
                crate::plugins::Outcome {
                    spec,
                    provides: eligible.then(|| "demo".into()).into_iter().collect(),
                    ok,
                    reason: (!ok).then(|| "fixture config".into()),
                    pi_incompatibility: None,
                }
            })
            .collect::<Vec<_>>();
        let prefer = case
            .prefer
            .into_iter()
            .map(|s| ("demo".into(), s))
            .collect();
        let gens = SeatGens::default();
        let mut allowed = Vec::new();
        for i in 0..plugins.len() {
            // Each candidate gets a fresh discarded call. A successful permit consumes it.
            let mut scope = Scope::default();
            scope.initialized(&plugins, &prefer);
            begin_usage(&mut scope, &gens);
            scope.discard(id(1));
            let mut save = late_save();
            save.index = Some(i);
            match scope.permit(&save, &gens) {
                Ok(_) => allowed.push(i),
                Err(Status::Changed) => (),
                Err(_) => panic!("unexpected permit error for {}", case.name),
            }
        }
        if allowed != [case.winner] {
            mismatches.push((case.name, allowed, case.winner));
        }
    }
    assert!(mismatches.is_empty(), "incorrect owners: {mismatches:?}");
}

#[test]
fn late_rejects_expired_window() {
    let gens = SeatGens::default();
    let mut scope = discarded_scope(&gens);
    scope.recent[0].end = Instant::now() - Duration::from_secs(1);
    assert!(matches!(
        scope.permit(&late_save(), &gens),
        Err(Status::Changed)
    ));
}

#[test]
fn late_rejects_reuse() {
    let gens = SeatGens::default();
    let mut scope = discarded_scope(&gens);
    let save = late_save();
    assert!(scope.permit(&save, &gens).is_ok());
    scope.complete(save.id, save.ticket, true, Status::Ok);
    assert!(scope.permit(&save, &gens).is_err());
}

#[test]
fn late_allows_one_retry_on_busy_or_changed_only() {
    for retryable in [Status::Busy, Status::Changed] {
        let gens = SeatGens::default();
        let mut scope = discarded_scope(&gens);
        let save = late_save();
        assert!(scope.permit(&save, &gens).is_ok());
        // Cannot run two concurrent late commits on the same call.
        assert!(matches!(scope.permit(&save, &gens), Err(Status::Changed)));
        scope.complete(save.id, save.ticket, true, retryable);
        // Exactly one retry is permitted after an unapplied result.
        assert!(scope.permit(&save, &gens).is_ok());
        scope.complete(save.id, save.ticket, true, retryable);
        assert!(matches!(scope.permit(&save, &gens), Err(Status::Cancelled)));
    }
}

#[test]
fn late_rejects_wrong_plugin_index() {
    let gens = SeatGens::default();
    let mut scope = discarded_scope(&gens);
    let mut save = late_save();
    save.index = Some(1);
    assert!(matches!(scope.permit(&save, &gens), Err(Status::Changed)));
}

#[test]
fn late_rejects_wrong_binding() {
    let gens = SeatGens::default();
    let mut scope = discarded_scope(&gens);
    let mut save = late_save();
    save.binding = Some("other".into());
    assert!(matches!(scope.permit(&save, &gens), Err(Status::Changed)));
}

#[test]
fn late_rejects_missing_body() {
    let gens = SeatGens::default();
    let mut scope = discarded_scope(&gens);
    let mut save = late_save();
    save.change.body = None;
    assert!(matches!(scope.permit(&save, &gens), Err(Status::Changed)));
}

#[test]
fn late_rejects_after_retire() {
    let gens = SeatGens::default();
    let mut scope = discarded_scope(&gens);
    scope.retire();
    assert!(matches!(
        scope.permit(&late_save(), &gens),
        Err(Status::Changed)
    ));
}

#[test]
fn non_streaming_reserve_rejects_after_deadline_while_fetch_allows() {
    let past = Instant::now() - Duration::from_secs(1);
    let target = rpc::Target {
        provider: "demo".into(),
        account: "demo".into(),
        binding: "seat".into(),
        proxy: "direct".into(),
        global: None,
    };
    let cases = [
        (
            "usage",
            ToHost::Usage {
                v: Version::V1,
                id: id(1),
                params: target.clone(),
            },
            Some("seat".into()),
            false,
        ),
        (
            "checkin",
            ToHost::Checkin {
                v: Version::V1,
                id: id(1),
                params: target,
            },
            Some("seat".into()),
            false,
        ),
        (
            "listing",
            ToHost::Providers {
                v: Version::V1,
                id: id(1),
                proxies: Default::default(),
                bindings: None,
                global: None,
                inventory: false,
            },
            None,
            false,
        ),
        (
            "fetch",
            ToHost::Fetch {
                v: Version::V1,
                id: id(1),
                window: rpc::WINDOW,
                params: Box::new(rpc::Fetch {
                    provider: "demo".into(),
                    account: "demo".into(),
                    binding: "seat".into(),
                    model: "m".into(),
                    path: "/".into(),
                    method: "GET".into(),
                    proxy: "direct".into(),
                    ..Default::default()
                }),
                body: None,
                body_bytes: None,
            },
            Some("seat".into()),
            true,
        ),
    ];
    for (label, request, binding, want) in cases {
        let gens = SeatGens::default();
        let mut scope = Scope::default();
        scope.providers.insert("demo".into(), 0);
        scope.begin(id(1), &request, past, &gens);
        assert_eq!(
            scope
                .reserve(reserve_req(id(1), id(1), "demo", binding), &gens)
                .unwrap(),
            want,
            "unexpected reserve verdict for {label}"
        );
    }
}

#[test]
fn seat_generation_isolated_per_seat_for_reserved_and_late_permits() {
    let gens = SeatGens::default();
    let mut scope = selected(&gens);
    let save = request();
    scope
        .reserve(
            reserve_req(id(1), id(1), "demo", save.binding.clone()),
            &gens,
        )
        .unwrap();
    // Bumping an unrelated seat does not invalidate "demo".
    gens.bump(["demo#peer"]);
    let Ok(permit) = scope.permit(&save, &gens) else {
        panic!("unrelated seat bump must not reject permit");
    };
    assert_eq!(permit.seat_gen, Some(0));

    // Bumping "demo" invalidates both reserved and late permits on "demo".
    let mut scope2 = selected(&gens);
    scope2
        .reserve(
            reserve_req(id(1), id(1), "demo", save.binding.clone()),
            &gens,
        )
        .unwrap();
    gens.bump(["demo"]);
    assert!(matches!(scope2.permit(&save, &gens), Err(Status::Changed)));

    let mut late = discarded_scope(&gens);
    gens.bump(["demo"]);
    assert!(matches!(
        late.permit(&late_save(), &gens),
        Err(Status::Changed)
    ));
    assert!(!late.has_recent());
}

#[test]
fn reserve_rejects_stale_seat_generation_and_allows_unrelated_or_fresh() {
    let gens = SeatGens::default();
    let mut scope = selected(&gens);
    // Bumping an unrelated seat still grants reservation on "demo".
    gens.bump(["demo#peer"]);
    assert!(
        scope
            .reserve(
                reserve_req(id(1), id(1), "demo", Some("seat".into())),
                &gens
            )
            .unwrap()
    );
    scope.release(id(1), id(1)).unwrap();

    // Bumping "demo" rejects reservation at reserve() and still advances latest_ticket.
    gens.bump(["demo"]);
    assert!(
        !scope
            .reserve(
                reserve_req(id(1), id(2), "demo", Some("seat".into())),
                &gens
            )
            .unwrap()
    );
    scope.release(id(1), id(2)).unwrap();

    // A fresh call begun after the bump sees seat_gen == 1 and is granted.
    let mut fresh = selected(&gens);
    assert!(
        fresh
            .reserve(
                reserve_req(id(1), id(1), "demo", Some("seat".into())),
                &gens
            )
            .unwrap()
    );

    // Separate Book instances own independent SeatGens tables (no cross-host sharing).
    let book_a = Book::new(None);
    let book_b = Book::new(None);
    assert!(!Arc::ptr_eq(&book_a.gens, &book_b.gens));
}
