use super::*;

fn notice(binding: &str, order: u64, said: SignIn) -> SignInNotice {
    SignInNotice {
        provider: "local".into(),
        account: "local#a".into(),
        said,
        proof: SignInProof {
            binding: binding.into(),
            seat: String::new(),
            order: NonZeroU64::new(order).unwrap(),
            version: AuthVersion {
                modified: "1000000".into(),
                size: 1,
                created: None,
                inode: Some("2".into()),
            },
        },
    }
}

#[test]
fn plugin_sign_in_discards_usage_started_before_definitive_request_evidence() {
    let mut pending = Notices::default();
    let earlier_read = notice("bound", 1, SignIn::Renewed);
    let refusal = notice("bound", 2, SignIn::Expired);
    assert!(pending.note(refusal));
    let [expired]: [SignInNotice; 1] = pending.take(|_| true).try_into().ok().unwrap();
    assert_eq!(expired.said, SignIn::Expired);
    assert!(!pending.note(earlier_read));
    assert!(pending.take(|_| true).is_empty());
    assert!(pending.current(&expired, "bound"));
}

#[test]
fn plugin_sign_in_throttles_retries_without_discarding_slow_writes() {
    let mut pending = Notices::default();
    let now = Instant::now();
    let old = notice("bound", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    assert_eq!(pending.take_at(|_| true, now).len(), 1);
    pending.retry(&old, "bound", now);
    assert!(pending.take_at(|_| true, now).is_empty());
    let later = now + Duration::from_millis(50);
    assert!(
        pending
            .take_at(|_| true, later - Duration::from_millis(1))
            .is_empty()
    );
    assert_eq!(pending.take_at(|_| true, later).len(), 1);
    pending.retry(&old, "bound", later);
    let delayed = now + Duration::from_secs(120);
    let [retry]: [_; 1] = pending.take_at(|_| true, delayed).try_into().ok().unwrap();
    assert_eq!(retry.said, SignIn::Expired);
    assert!(pending.current(&retry, "bound"));
    assert!(pending.take_at(|_| true, delayed).is_empty());
}

#[test]
fn plugin_sign_in_retry_yields_to_newer_evidence_and_bindings() {
    let mut pending = Notices::default();
    let now = Instant::now();
    let old = notice("before", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    assert_eq!(pending.take_at(|_| true, now).len(), 1);
    pending.retry(&old, "before", now);
    assert!(pending.note(notice("before", 2, SignIn::Renewed)));
    pending.retry(&old, "before", now);
    let [new]: [_; 1] = pending.take_at(|_| true, now).try_into().ok().unwrap();
    assert_eq!(new.said, SignIn::Renewed);
    pending.retry(&new, "before", now);
    pending.bind(&new.provider, &new.account, "after");
    pending.retry(&new, "before", now);
    assert!(
        pending
            .take_at(|_| true, now + Duration::from_secs(1))
            .is_empty()
    );
}

#[test]
fn listener_move_freezes_only_admitted_notices_with_the_same_binding() {
    let mut pending = Notices::default();
    let now = Instant::now();
    let old = notice("bound", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    assert_eq!(pending.take_at(|_| true, now).len(), 1);
    pending.retry(&old, "bound", now);
    let moved = pending.take_for_move(|n, _| (n.binding() == "bound").then_some("fixture"));
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].said, SignIn::Expired);
    assert!(!pending.current(&old, "bound"));
    assert!(!pending.note(notice("bound", 2, SignIn::Renewed)));

    for discard in ["rebound", "not-admitted"] {
        let mut pending = Notices::default();
        assert!(pending.note(old.clone()));
        assert_eq!(pending.take_at(|_| true, now).len(), 1);
        pending.retry(&old, "bound", now);
        if discard == "rebound" {
            pending.bind(&old.provider, &old.account, "new-binding");
        }
        assert!(
            pending
                .take_for_move(|n, binding| {
                    (discard != "not-admitted" && binding.is_none_or(|bound| bound == n.binding()))
                        .then_some("fixture")
                })
                .is_empty(),
            "{discard}"
        );
    }
}

#[test]
fn listener_move_delivers_a_new_notice_that_arrived_after_the_last_drain() {
    let mut pending = Notices::default();
    let now = Instant::now();
    let old = notice("bound", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    assert_eq!(pending.take_at(|_| true, now).len(), 1);
    pending.retry(&old, "bound", now);
    assert!(pending.note(notice("bound", 2, SignIn::Renewed)));
    let moved = pending.take_for_move(|_, _| Some("fixture"));
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].said, SignIn::Renewed);
    assert_eq!(moved[0].version.modified, "1000000");
    assert!(!pending.note(notice("bound", 3, SignIn::Expired)));
}

fn busy_retry(now: Instant) -> Vec<MovedLapse> {
    let mut first = Notices::default();
    let retry = notice("first-session", 1, SignIn::Renewed);
    assert!(first.note(retry.clone()));
    assert_eq!(first.take_at(|_| true, now).len(), 1);
    first.retry(&retry, "first-session", now);
    first.take_for_move(|_, _| Some("fixture"))
}

fn middle_binding(moved: &MovedLapse) -> Option<&'static str> {
    (moved.spec == "fixture" && moved.account == "local#a").then_some("middle-session")
}

#[test]
fn busy_retry_survives_two_moves_with_or_without_an_intermediate_listing() {
    let now = Instant::now();
    for directory in [
        Some(middle_binding as fn(&MovedLapse) -> Option<&'static str>),
        None,
    ] {
        let mut carried = busy_retry(now);
        let mut middle = Notices::default();
        if directory.is_some() {
            middle.bind("local", "local#a", "middle-session");
        }
        middle.carry_for_move(&mut carried, directory, |_, _| None);
        assert_eq!(
            carried.len(),
            1,
            "empty replacement queue lost a busy retry"
        );
        assert_eq!(carried[0].said, SignIn::Renewed);
        assert_eq!(carried[0].version.modified, "1000000");
        assert!(!middle.note(notice("middle-session", 1, SignIn::Expired)));

        let mut last = Notices::default();
        last.carry_for_move(&mut carried, directory, |_, _| None);
        assert_eq!(carried.len(), 1);
        assert_eq!(carried[0].said, SignIn::Renewed);
        assert_eq!(carried[0].account, "local#a");
        assert_eq!(carried[0].version.inode.as_deref(), Some("2"));
    }
}

#[test]
fn intermediate_observation_supersedes_old_retry_even_when_already_consumed() {
    let now = Instant::now();
    let cutover = now + Duration::from_secs(1);
    for (answered, retry) in [(true, false), (true, true), (false, false)] {
        let mut carried = busy_retry(now);
        let mut middle = Notices::default();
        let newer = notice("middle-session", 1, SignIn::Expired);
        assert!(middle.note(newer.clone()));
        if answered {
            assert_eq!(middle.take_at(|_| true, cutover).len(), 1);
        }
        if retry {
            middle.retry(&newer, "middle-session", cutover);
        }
        middle.carry_for_move(&mut carried, answered.then_some(middle_binding), |_, _| {
            answered.then_some("fixture")
        });
        if retry {
            assert_eq!(carried.len(), 1);
            assert_eq!(carried[0].said, SignIn::Expired);
            assert_eq!(carried[0].spec, "fixture");
        } else {
            assert!(carried.is_empty(), "an older renewal could be replayed");
        }
    }
}

#[test]
fn a_removed_seat_or_changed_binding_cannot_carry_a_retry() {
    let now = Instant::now();
    for listed in [None, Some("middle-session")] {
        let mut carried = busy_retry(now);
        let mut middle = Notices::default();
        if listed.is_some() {
            middle.bind("local", "local#a", "rebound-in-middle");
        }
        middle.carry_for_move(&mut carried, Some(|_: &MovedLapse| listed), |_, _| None);
        assert!(carried.is_empty());
    }
}

#[test]
fn carried_retries_leave_room_for_newer_retries_at_the_slot_limit() {
    let now = Instant::now();
    let mut first = Notices::default();
    let mut middle = Notices::default();
    for i in 0..SIGN_IN_SLOTS {
        let mut old = notice("first-session", 1, SignIn::Renewed);
        old.account = format!("local#seat{i}");
        assert!(first.note(old.clone()));
        first.retry(&old, "first-session", now);
    }
    let mut carried = first.take_for_move(|_, _| Some("fixture"));
    assert_eq!(carried.len(), SIGN_IN_SLOTS);
    let newer = notice("middle-session", 1, SignIn::Expired);
    assert!(middle.note(newer.clone()));
    middle.retry(&newer, "middle-session", now);
    middle.carry_for_move(
        &mut carried,
        Some(|_: &MovedLapse| Some("middle-session")),
        |_, _| Some("fixture"),
    );
    assert_eq!(carried.len(), SIGN_IN_SLOTS);
    assert_eq!(
        carried
            .iter()
            .filter(|item| item.said == SignIn::Expired)
            .count(),
        1
    );
}

#[test]
fn replacement_session_keeps_priority_after_consuming_its_own_notice() {
    let mut pending = Notices::default();
    let account = Account {
        key: "local#a".into(),
        binding: "new-session".into(),
        ..Default::default()
    };
    assert!(pending.accepts_moved("local", &account));
    assert!(pending.accepts_carried("local", &account.key, None));
    pending.bind("local", &account.key, "changed");
    assert!(!pending.accepts_moved("local", &account));
    pending.bind("local", &account.key, &account.binding);
    assert!(pending.accepts_moved("local", &account));
    assert!(!pending.accepts_carried("local", &account.key, None));
    assert!(pending.note(notice(&account.binding, 1, SignIn::Expired)));
    assert_eq!(pending.take(|_| true).len(), 1);
    assert!(!pending.accepts_moved("local", &account));

    let mut unlisted = Notices::default();
    assert!(unlisted.note(notice(&account.binding, 1, SignIn::Expired)));
    assert!(!unlisted.accepts_carried("local", &account.key, None));
    assert!(unlisted.accepts_carried("local", "local#other", None));
}

#[test]
fn full_queue_keeps_the_latest_evidence_for_an_admitted_slot() {
    let now = Instant::now();
    let mut pending = Notices::default();
    for i in 0..SIGN_IN_SLOTS {
        let mut busy = notice("bound", 1, SignIn::Expired);
        busy.account = format!("local#seat{i}");
        assert!(pending.note(busy.clone()));
        pending.retry(&busy, "bound", now);
    }
    assert!(!pending.note(notice("bound", 2, SignIn::Expired)));
    let mut newer = notice("bound", 3, SignIn::Renewed);
    newer.account = "local#seat0".into();
    assert!(pending.note(newer.clone()));
    let mut late = notice("bound", 2, SignIn::Expired);
    late.account.clone_from(&newer.account);
    assert!(!pending.note(late.clone()));
    pending.retry(&late, "bound", now);
    let [only]: [_; 1] = pending.take_at(|_| true, now).try_into().ok().unwrap();
    assert_eq!(only.said, SignIn::Renewed);
    assert_eq!(only.account, newer.account);
    assert!(pending.current(&newer, "bound"));
    let rest = pending.take_at(|_| true, now + Duration::from_secs(120));
    assert_eq!(rest.len(), SIGN_IN_SLOTS - 1);
    assert!(
        rest.iter()
            .all(|n| n.account != newer.account && n.said == SignIn::Expired)
    );
}

#[test]
fn a_full_notice_table_cannot_vouch_for_an_untracked_seat() {
    let mut pending = Notices::default();
    let unknown = notice("bound", 1, SignIn::Expired);
    for i in 0..SIGN_IN_SLOTS {
        pending.bind("local", &format!("local#seat{i}"), "bound");
    }
    assert!(!pending.note(unknown.clone()));
    assert!(!pending.accepts_carried("local", &unknown.account, Some("bound")));
    assert!(pending.accepts_carried("local", "local#seat0", Some("bound")));
}

#[test]
fn f1c_r4_checkin_requires_the_same_slot_notice_before_or_after_relisting() {
    let target = Target {
        provider: "local".into(),
        account: "local#a".into(),
        binding: "old".into(),
        proxy: String::new(),
        global: None,
    };
    let mut notices = Notices::default();
    let rotated = Some("renewed");
    assert!(notices.confirms_checkin(&target, "old", None));
    assert!(!notices.confirms_checkin(&target, "renewed", None));
    notices.bind("local", "local#b", "renewed");
    assert!(!notices.confirms_checkin(&target, "old", rotated));
    notices.bind("local", "local#a", "renewed");
    assert!(notices.confirms_checkin(&target, "old", rotated));
    assert!(notices.confirms_checkin(&target, "renewed", rotated));
    assert!(!notices.confirms_checkin(&target, "other", rotated));
    assert!(!notices.confirms_checkin(&target, "old", None));
    notices.bind("local", "local#a", "replacement");
    assert!(!notices.confirms_checkin(&target, "renewed", rotated));
    assert!(!notices.confirms_checkin(&target, "old", rotated));
    notices.moving = true;
    assert!(!notices.confirms_checkin(&target, "old", Some("replacement")));
}

#[test]
fn plugin_sign_in_new_refresh_binding_supersedes_old_notices_before_relisting() {
    let mut pending = Notices::default();
    let old = notice("before", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    pending.bind(&old.provider, &old.account, "after");
    assert!(pending.take(|_| true).is_empty());
    assert!(!pending.current(&old, "before"));
    assert!(pending.note(notice("after", 2, SignIn::Renewed)));
    assert!(!pending.note(notice("before", 3, SignIn::Expired)));
    assert!(pending.take(|_| false).is_empty());
    let [renewed]: [SignInNotice; 1] = pending.take(|_| true).try_into().ok().unwrap();
    assert_eq!(renewed.said, SignIn::Renewed);
    assert!(pending.current(&renewed, "before"));
}
