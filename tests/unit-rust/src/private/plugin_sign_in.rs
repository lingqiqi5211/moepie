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
fn plugin_sign_in_retry_waits_and_keeps_its_original_deadline() {
    let mut pending = Notices::default();
    let now = Instant::now();
    let old = notice("bound", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    assert_eq!(pending.take_at(|_| true, now).len(), 1);
    pending.retry(&old, "bound", now);
    assert!(pending.take_at(|_| true, now).is_empty());
    let later = now + Duration::from_secs(2);
    assert_eq!(pending.take_at(|_| true, later).len(), 1);
    pending.retry(&old, "bound", later);
    assert!(
        pending
            .take_at(|_| true, now + Duration::from_secs(3))
            .is_empty()
    );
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
fn listener_move_freezes_only_admitted_retries_at_the_original_deadline() {
    let mut pending = Notices::default();
    let now = Instant::now();
    let old = notice("bound", 1, SignIn::Expired);
    assert!(pending.note(old.clone()));
    assert_eq!(pending.take_at(|_| true, now).len(), 1);
    pending.retry(&old, "bound", now);
    let moved = pending.take_for_move(now, |n, _| n.binding() == "bound");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].1, now + Duration::from_secs(3));
    assert!(!pending.current(&old, "bound"));
    assert!(!pending.note(notice("bound", 2, SignIn::Renewed)));

    for discard in ["untried", "expired", "rebound", "superseded"] {
        let mut pending = Notices::default();
        assert!(pending.note(old.clone()));
        if discard != "untried" {
            assert_eq!(pending.take_at(|_| true, now).len(), 1);
            pending.retry(&old, "bound", now);
        }
        if discard == "rebound" {
            pending.bind(&old.provider, &old.account, "new-binding");
        }
        if discard == "superseded" {
            assert!(pending.note(notice("bound", 2, SignIn::Renewed)));
        }
        let cutover = if discard == "expired" {
            now + Duration::from_secs(3)
        } else {
            now
        };
        assert!(
            pending.take_for_move(cutover, |_, _| true).is_empty(),
            "{discard}"
        );
    }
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
    pending.bind("local", &account.key, "changed");
    assert!(!pending.accepts_moved("local", &account));
    pending.bind("local", &account.key, &account.binding);
    assert!(pending.accepts_moved("local", &account));
    assert!(pending.note(notice(&account.binding, 1, SignIn::Expired)));
    assert_eq!(pending.take(|_| true).len(), 1);
    assert!(!pending.accepts_moved("local", &account));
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
