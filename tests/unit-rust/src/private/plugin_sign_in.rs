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
