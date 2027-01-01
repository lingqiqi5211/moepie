use super::*;
use crate::{
    accounts::AccountKey,
    quotas::checkins::{Hook, LegacyAccount, Target, eligible, resolve},
};
use serde_json::json;
use std::fs;

fn now() -> Timestamp {
    "2026-10-21T01:00:00Z".parse().unwrap()
}

fn target(slot: &str, key: &str) -> Target {
    Target {
        key: AccountKey {
            provider: "workbuddy".into(),
            id: slot.into(),
        },
        user: "合成账号".into(),
        on: true,
        provider_on: true,
        automatic: true,
        hook: None,
        legacy: Some(LegacyAccount {
            site: LegacySite::WorkBuddy,
            tag: LegacyTag::of_old_key(key),
            runnable: true,
        }),
    }
}

fn claim(credit: f64) -> Answer {
    Answer {
        outcome: Outcome::Standard(CheckinOutcome::Claimed),
        credit,
        streak: 1,
        until: None,
        failure: None,
    }
}

fn run(store: &Store, candidate: &Candidate) -> Attempt {
    match store
        .begin(candidate, &Policy::default(), Mode::Automatic, now())
        .unwrap()
    {
        Begin::Run(attempt) => *attempt,
        _ => panic!("expected an attempt"),
    }
}

fn write_old(root: &Path, file: File, key: &str) -> Vec<u8> {
    let bytes = serde_json::to_vec(&json!({
        (key): {
            "day": "2026-10-21",
            "at": "2026-10-21T00:30:00Z",
            "outcome": "claimed",
            "credit": 7.0,
            "msg": "synthetic vendor text",
            "claimed": "0001-01-01T00:00:00Z"
        }
    }))
    .unwrap();
    fs::write(root.join(file.name()), &bytes).unwrap();
    bytes
}

#[test]
fn minimax_read_only_slot_does_not_hide_a_runnable_duplicate() {
    let mut active = target("active", "minimax-code|shared");
    active.key.provider = "minimax-code".into();
    active.legacy.as_mut().unwrap().site = LegacySite::MiniMaxCode;
    let mut passive = active.clone();
    passive.key.id = "passive".into();
    passive.legacy.as_mut().unwrap().runnable = false;
    let candidates = resolve(&[passive, active]);
    assert!(!candidates[0].supported());
    assert!(candidates[1].supported());
    for mode in [Mode::Manual, Mode::Automatic] {
        let rows = eligible(&candidates, &Policy::default(), mode);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target().key.id, "active");
    }
}

#[test]
fn old_utf8_keys_and_off_list_are_exact() {
    use sha2::{Digest, Sha256};

    let root = tempfile::tempdir().unwrap();
    let key = "workbuddy| 合成 ";
    let old_bytes = write_old(root.path(), File::WorkBuddy, key);
    let tag = format!(
        "{:x}",
        Sha256::digest("moepie legacy checkin key\nworkbuddy| 合成 ")
    );
    let mut exact = target("slot-a", "");
    exact.legacy.as_mut().unwrap().tag = LegacyTag::from_hex(&tag).unwrap();
    let mut other = target("slot-b", "workbuddy|合成");
    other.provider_on = false;
    let candidates = resolve(&[exact, other]);
    let store = Store::new(root.path(), root.path());

    let Begin::Cached(row) = store
        .begin(&candidates[0], &Policy::default(), Mode::Automatic, now())
        .unwrap()
    else {
        panic!("expected old claimed row");
    };
    assert_eq!(row.record.answer.credit, 7.0);
    assert!(!row.asked);
    assert!(store.shown(&candidates[1]).reading.is_none());

    let mut policy = Policy::default();
    policy.set_legacy_off(&[key.into()]);
    assert!(eligible(&candidates, &policy, Mode::Automatic).is_empty());
    assert_eq!(eligible(&candidates, &policy, Mode::Manual).len(), 1);
    policy.discovery_off = true;
    assert!(eligible(&candidates, &policy, Mode::Manual).is_empty());
    assert_eq!(
        fs::read(root.path().join(File::WorkBuddy.name())).unwrap(),
        old_bytes
    );
    assert!(!store.0.path.exists());
}

#[test]
fn plugin_display_row_has_one_heir_but_off_applies_to_all_namesakes() {
    let root = tempfile::tempdir().unwrap();
    let old_key = "synthetic|shared name";
    let old_bytes = write_old(root.path(), File::Plugin, old_key);
    let hook_target = |slot: &str| {
        let mut t = target(slot, "workbuddy|fallback");
        t.hook = Some(Hook {
            provider: "synthetic".into(),
            slot: LegacyTag::of_old_key(&format!("synthetic|{slot}")),
            display: Some(LegacyTag::of_old_key(old_key)),
        });
        t
    };
    let a = hook_target("slot-a");
    let b = hook_target("slot-b");
    let candidates = resolve(&[a.clone(), b.clone()]);
    let store = Store::new(root.path(), root.path());

    assert_eq!(candidates[0].route(), Route::Hook);
    let mut policy = Policy::default();
    policy.set_legacy_off(&[old_key.into()]);
    assert!(eligible(&candidates, &policy, Mode::Manual).is_empty());

    // B first reaches the store. A owns the old row based on inventory order.
    drop(run(&store, &candidates[1]));
    let reordered = resolve(&[b, a]);
    let reopened = Store::new(root.path(), root.path());
    assert!(reopened.shown(&reordered[0]).reading.is_none());
    assert_eq!(
        reopened
            .shown(&reordered[1])
            .reading
            .unwrap()
            .record
            .answer
            .credit,
        7.0
    );
    let saved = fs::read_to_string(&store.0.path).unwrap();
    assert!(!saved.contains("shared name"));
    assert!(!saved.contains("synthetic vendor text"));
    assert_eq!(
        fs::read(root.path().join(File::Plugin.name())).unwrap(),
        old_bytes
    );
}

#[test]
fn legacy_rewards_follow_the_site_and_uid_across_slot_changes() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path(), root.path());
    let old = resolve(&[target("slot-a", "workbuddy|same-uid")]);
    let mut moved = target("slot-b", "workbuddy|same-uid");
    moved.user = "合成新名字".to_owned();
    let seats = resolve(&[target("slot-a", "workbuddy|other-uid"), moved]);
    let attempt = run(&store, &old[0]);
    for row in &seats {
        assert!(matches!(
            store.begin(row, &Policy::default(), Mode::Manual, now()),
            Err(Error::Busy)
        ));
    }
    attempt.finish(claim(19.0)).unwrap().saved.unwrap();
    let reopened = Store::new(root.path(), root.path());
    assert!(reopened.shown(&seats[0]).reading.is_none());
    let Begin::Cached(result) = reopened
        .begin(&seats[1], &Policy::default(), Mode::Automatic, now())
        .unwrap()
    else {
        panic!("the same UID must not claim twice after a move")
    };
    assert_eq!(result.user, "合成新名字");
    assert_eq!(result.record.answer.credit, 19.0);
    assert!(!result.asked);
    assert!(
        !fs::read_to_string(&reopened.0.path)
            .unwrap()
            .contains("same-uid")
    );
}

#[test]
fn corruption_blocks_attempts_and_preserves_last_read_for_display() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path(), root.path());
    let rows = resolve(&[target("slot-a", "workbuddy|old-a")]);
    let a = &rows[0];

    for malformed in [b"null".as_slice(), b"[]", b"{", b""] {
        let path = root.path().join(File::WorkBuddy.name());
        fs::write(&path, malformed).unwrap();
        assert!(matches!(
            store.begin(a, &Policy::default(), Mode::Manual, now()),
            Err(Error::Unreadable(File::WorkBuddy))
        ));
        assert_eq!(fs::read(&path).unwrap(), malformed);
        assert!(!store.0.path.exists());
    }

    fs::remove_file(root.path().join(File::WorkBuddy.name())).unwrap();
    run(&store, a).finish(claim(3.0)).unwrap().saved.unwrap();
    fs::write(&store.0.path, b"null").unwrap();
    let shown = store.shown(a);
    assert_eq!(shown.problem, Some(Error::Unreadable(File::Current)));
    assert_eq!(shown.reading.unwrap().record.answer.credit, 3.0);
    assert!(matches!(
        store.begin(a, &Policy::default(), Mode::Automatic, now()),
        Err(Error::Unreadable(File::Current))
    ));
    assert_eq!(fs::read(&store.0.path).unwrap(), b"null");
}

#[test]
fn reservations_release_and_disk_commit_merges_or_refuses_conflict() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path(), root.path());
    let another = Store::new(root.path(), root.path());
    let rows = resolve(&[
        target("slot-a", "workbuddy|old-a"),
        target("slot-b", "workbuddy|old-b"),
        target("slot-c", "workbuddy|old-c"),
    ]);
    let (a, b, c) = (&rows[0], &rows[1], &rows[2]);

    let reserved = run(&store, a);
    assert!(matches!(
        store.begin(a, &Policy::default(), Mode::Manual, now()),
        Err(Error::Busy)
    ));
    drop(reserved);

    let a_attempt = run(&store, a);
    let stale_a = run(&another, a);
    let b_attempt = run(&another, b);
    a_attempt.finish(claim(1.0)).unwrap().saved.unwrap();
    b_attempt.finish(claim(2.0)).unwrap().saved.unwrap();
    assert_eq!(
        stale_a.finish(claim(9.0)).unwrap().saved,
        Err(Error::Conflict)
    );
    assert_eq!(store.shown(a).reading.unwrap().record.answer.credit, 1.0);
    assert_eq!(store.shown(b).reading.unwrap().record.answer.credit, 2.0);

    let c_attempt = run(&store, c);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&store.0.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    fs::write(&store.0.path, b"{ broken").unwrap();
    let completed = c_attempt.finish(claim(3.0)).unwrap();
    assert!(completed.reading.asked);
    assert_eq!(completed.saved, Err(Error::Unreadable(File::Current)));
    assert_eq!(fs::read(&store.0.path).unwrap(), b"{ broken");
}
