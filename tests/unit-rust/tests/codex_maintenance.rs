use moepie_core::{
    accounts::codex::maintenance::{
        Credits, Journal, ResetOutcome, ResetReason, ResetRequest, Settings, WarmState,
        expiry_allowance, next_expiry_read, spent_week,
    },
    allowance::Limit,
    clock::{TimeZone, Timestamp},
};
use moepie_unit_tests::TestSandbox;
use serde_json::json;
use std::{fs, path::Path, time::Duration};

const USER: &str = "fixture@example.invalid";
const ACCOUNT: &str = "test-workspace";
const NOW: &str = "2026-12-29T14:00:00Z";
const UNTIL: &str = "2026-12-30T14:00:00Z";
const MINUTE: Duration = Duration::from_secs(60);

fn fixture() -> TestSandbox {
    let home = TestSandbox::new();
    fs::create_dir(home.path("v2")).unwrap();
    home
}

fn reset<'a>(reason: ResetReason, card: &'a str, revision: Option<&'a str>) -> ResetRequest<'a> {
    ResetRequest {
        account: ACCOUNT,
        user: USER,
        card,
        until: UNTIL.parse().unwrap(),
        expires: Some(UNTIL.parse().unwrap()),
        reason,
        revision,
    }
}

fn short(used: f64, resets: Option<Timestamp>) -> Limit {
    Limit {
        used,
        resets,
        span: 300 * MINUTE,
        name: "5 hours".into(),
        ..Default::default()
    }
}

#[test]
fn codex_legacy_settings_and_expiring_boundaries() {
    let home = fixture();
    let root = home.path("");
    let settings = Settings::read(&root).unwrap();
    assert_eq!(settings.credits(USER), Credits::On);
    assert!(!settings.warms(USER));
    assert!(!settings.resets(USER, ResetReason::Week));
    assert_eq!(settings.lead(), 30 * MINUTE);
    fs::write(
        root.join("settings.json"),
        json!({
            "codexWarmAts":["10:00"], "codexWarmAtOf":{(USER):"9:00"},
            "codexAutoReset":[USER], "codexAutoResetOnly":{(USER):"expiring"},
            "codexResetLead":45, "codexCreditsLast":[USER, "paid-last"], "codexNoCredits":[USER],
            "unknownSetting":{"keep":true}
        })
        .to_string(),
    )
    .unwrap();
    let settings = Settings::read(&root).unwrap();
    assert_eq!(settings.credits(&USER.to_uppercase()), Credits::Off);
    assert_eq!(settings.credits("paid-last"), Credits::Last);
    assert!(settings.resets(USER, ResetReason::Expiring));
    assert!(!settings.resets(USER, ResetReason::Week));
    let now: Timestamp = NOW.parse().unwrap();
    let earlier = now.checked_sub(1 * MINUTE).unwrap();
    let zone = TimeZone::get("America/New_York").unwrap();
    assert!(settings.daily_start_passed(USER, &zone, earlier, now));
    assert!(!settings.daily_start_passed("other", &zone, earlier, now));
    let expiry = now.checked_add(45 * MINUTE).unwrap();
    let back = now.checked_add(20 * MINUTE).unwrap();
    assert_eq!(next_expiry_read(now, expiry, settings.lead()), 5 * MINUTE);
    assert_eq!(
        next_expiry_read(now, now.checked_add(80 * MINUTE).unwrap(), settings.lead()),
        5 * MINUTE
    );
    assert_eq!(
        next_expiry_read(now, now.checked_add(90 * MINUTE).unwrap(), settings.lead()),
        15 * MINUTE
    );
    assert_eq!(
        next_expiry_read(now, now.checked_add(180 * MINUTE).unwrap(), settings.lead()),
        30 * MINUTE
    );
    assert_eq!(
        expiry_allowance(
            vec![short(7., Some(back))],
            Some(expiry),
            settings.lead(),
            now
        )
        .restarts(now),
        Some(now)
    );
    assert_eq!(
        expiry_allowance(
            vec![short(100., Some(back))],
            Some(expiry),
            settings.lead(),
            now
        )
        .restarts(now),
        Some(now)
    );
    assert_eq!(
        expiry_allowance(vec![short(0., None)], Some(expiry), settings.lead(), now).restarts(now),
        None
    );
    assert_eq!(
        expiry_allowance(
            vec![short(100., Some(now))],
            Some(expiry),
            settings.lead(),
            now
        )
        .restarts(now),
        None
    );
    assert_eq!(spent_week(&[short(100., Some(back))], now), None);
}

#[test]
fn codex_warmup_recovers_after_empty_and_full_samples() {
    let home = fixture();
    let root = home.path("");
    let now: Timestamp = NOW.parse().unwrap();
    let end = now.checked_add(5 * MINUTE).unwrap();
    fs::write(root.join("settings.json"), r#"{"codexWarmup":"all"}"#).unwrap();
    let settings = Settings::read(&root).unwrap();
    let state = WarmState::new(&root);
    let plan = |limits: &[Limit], t: Timestamp| {
        state.plan_observed(
            state.observe(USER).unwrap(),
            limits,
            &settings,
            (t, &TimeZone::UTC),
        )
    };
    assert!(state.reserve(plan(&[], now)).unwrap().is_none());
    assert!(!root.join("codex-warmup.json").exists());
    let week = Limit {
        name: "7 days".into(),
        span: 7 * 24 * 60 * MINUTE,
        ..short(100., Some(end))
    };
    assert!(!plan(&[short(0., None), week], now).is_due());
    assert!(
        state
            .reserve(plan(&[short(100., Some(end))], now))
            .unwrap()
            .is_none()
    );
    assert!(state.reserve(plan(&[], end)).unwrap().is_none());
    let elapsed: Timestamp = end.checked_sub(MINUTE).unwrap();
    assert!(!plan(&[short(100., Some(end))], elapsed).is_due());
    let a = plan(&[short(100., Some(end))], end);
    let delayed = plan(&[short(100., Some(end))], end);
    let attempt = state.reserve(a).unwrap().unwrap();
    assert!(state.reserve(delayed).unwrap().is_none());
    assert!(!plan(&[short(0., None)], end.checked_add(MINUTE).unwrap()).is_due());
    state.finish(attempt, Some(true)).unwrap();
    assert!(!plan(&[short(0., None)], end.checked_add(14 * MINUTE).unwrap()).is_due());
    assert!(plan(&[short(0., None)], end.checked_add(15 * MINUTE).unwrap()).is_due());
}

#[test]
fn codex_legacy_warm_state_and_daily_slot_survive_restart() {
    let home = fixture();
    let root = home.path("");
    fs::write(
        root.join("settings.json"),
        r#"{"codexWarmAts":["9:00","10:00"]}"#,
    )
    .unwrap();
    let state = WarmState::new(&root);
    let zone = TimeZone::get("America/New_York").unwrap();
    let settings = Settings::read(&root).unwrap();
    fs::write(
        root.join("codex-warmup.json"),
        json!({(USER):{"5 hours":{
            "used":0,"resetsAt":"0001-01-01T00:00:00Z","daily":"2026-12-28"
        }}})
        .to_string(),
    )
    .unwrap();
    let plan = |now: &str| {
        state.plan_observed(
            state.observe(USER).unwrap(),
            &[short(0., None)],
            &settings,
            (now.parse().unwrap(), &zone),
        )
    };
    assert!(!plan("2026-12-29T13:59:59Z").is_due());
    let at = state.reserve(plan(NOW)).unwrap().unwrap();
    assert!(!plan(NOW).is_due());
    state.finish(at, Some(true)).unwrap();
    assert!(!plan(NOW).is_due());
    assert!(plan("2026-12-29T15:00:00Z").is_due());
    let disk: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("codex-warmup.json")).unwrap()).unwrap();
    assert_eq!(disk[USER]["5 hours"]["daily"], "2026-12-29 09:00");
}

#[test]
fn codex_late_read_and_pending_delivery_do_not_spend_again() {
    let home = fixture();
    let root = home.path("");
    let now = NOW.parse().unwrap();
    let journal = Journal::new(&root);
    let delayed = journal.revision(ACCOUNT, now).unwrap();
    let sent = journal
        .reserve(reset(ResetReason::Week, "first", None), now)
        .unwrap()
        .unwrap();
    let reopened = Journal::new(&root);
    assert!(
        reopened
            .reserve(
                reset(ResetReason::Expiring, "next", delayed.as_deref()),
                now
            )
            .unwrap()
            .is_none()
    );
    assert!(
        reopened
            .reserve(reset(ResetReason::Expiring, "next", Some(&sent.id)), now)
            .unwrap()
            .is_none()
    );
    reopened.finish(&sent, Some(ResetOutcome::Reset)).unwrap();
    assert!(
        reopened
            .reserve(
                reset(ResetReason::Expiring, "next", delayed.as_deref()),
                now
            )
            .unwrap()
            .is_none()
    );
    assert!(
        reopened
            .reserve(reset(ResetReason::Week, "next", Some(&sent.id)), now)
            .unwrap()
            .is_none()
    );
    assert!(
        reopened
            .reserve(reset(ResetReason::Expiring, "first", Some(&sent.id)), now)
            .unwrap()
            .is_none()
    );
}

#[test]
fn codex_legacy_reset_journals_preserve_spends_and_refuse_unknown_state() {
    let home = fixture();
    let root = home.path("");
    let now = NOW.parse().unwrap();
    let journal = Journal::new(&root);
    fs::write(
        root.join("codex-resets-used.json"),
        json!([{"user":USER,"why":"week","at":NOW}]).to_string(),
    )
    .unwrap();
    assert!(
        journal
            .reserve(reset(ResetReason::Week, "card", None), now)
            .unwrap()
            .is_none()
    );
    fs::write(
        root.join("codex-autoreset.json"),
        json!({"*":{"until":UNTIL}}).to_string(),
    )
    .unwrap();
    assert!(
        journal
            .reserve(reset(ResetReason::Week, "card", None), now)
            .unwrap()
            .is_none()
    );
    fs::write(root.join("codex-resets-used.json"), "{").unwrap();
    assert!(
        journal
            .reserve(reset(ResetReason::Expiring, "card", None), now)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(root.join("codex-resets-used.json")).unwrap(),
        "{"
    );
    let archived = fs::read_dir(&root)
        .unwrap()
        .filter_map(Result::ok)
        .find(|file| {
            file.file_name()
                .to_string_lossy()
                .starts_with("codex-resets-used.json.bad-")
        })
        .unwrap();
    assert_eq!(fs::read_to_string(archived.path()).unwrap(), "{");
}

#[test]
fn codex_unreadable_week_file_uses_readable_history_and_leaves_a_private_copy() {
    let home = fixture();
    let root = home.path("");
    let now = NOW.parse().unwrap();
    let journal = Journal::new(&root);
    let old = root.join("codex-autoreset.json");
    fs::write(&old, "{").unwrap();
    assert!(
        journal
            .reserve(reset(ResetReason::Week, "unknown", None), now)
            .is_err()
    );
    fs::write(
        root.join("codex-resets-used.json"),
        json!([{"user":USER,"why":"week","at":NOW}]).to_string(),
    )
    .unwrap();
    assert!(
        journal
            .reserve(reset(ResetReason::Week, "blocked", None), now)
            .unwrap()
            .is_none()
    );
    let mut other = reset(ResetReason::Week, "unused", None);
    other.user = "other@example.invalid";
    other.account = "other@example.invalid\nworkspace";
    assert!(journal.reserve(other, now).unwrap().is_some());
    let archived = fs::read_dir(&root)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("codex-autoreset.json.bad-")
        })
        .unwrap();
    assert_eq!(fs::read_to_string(archived.path()).unwrap(), "{");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            archived.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(fs::read_to_string(old).unwrap(), "{");
}

#[test]
fn codex_distinct_seats_can_reserve_cards_in_the_same_workspace() {
    let home = fixture();
    let root = home.path("");
    let now = NOW.parse().unwrap();
    let journal = Journal::new(&root);
    let mut first = reset(ResetReason::Week, "card", None);
    first.account = "first@example.invalid\nworkspace";
    let first = journal.reserve(first, now).unwrap().unwrap();
    let mut second = reset(ResetReason::Week, "card", None);
    second.account = "other@example.invalid\nworkspace";
    second.user = "other@example.invalid";
    assert_eq!(journal.revision(second.account, now).unwrap(), None);
    let second = journal.reserve(second, now).unwrap().unwrap();
    assert_ne!(first.id, second.id);
}

#[test]
fn codex_workspace_only_reservations_still_protect_each_seat_after_upgrade() {
    let home = fixture();
    let root = home.path("");
    let now = NOW.parse().unwrap();
    let journal = Journal::new(&root);
    let prior = journal
        .reserve(reset(ResetReason::Week, "old", None), now)
        .unwrap()
        .unwrap();
    let seat = format!("{USER}\n{ACCOUNT}");
    assert_eq!(
        journal.revision(&seat, now).unwrap(),
        Some(prior.id.clone())
    );
    let mut request = reset(ResetReason::Week, "next", Some(&prior.id));
    request.account = &seat;
    assert!(journal.reserve(request, now).unwrap().is_none());
}

#[test]
fn codex_confirmed_reset_preserves_legacy_history() {
    let home = fixture();
    let root = home.path("");
    let now: Timestamp = NOW.parse().unwrap();
    let file = root.join("codex-resets-used.json");
    fs::write(&file, json!([{"user":"manual@example.invalid","at":NOW,"why":"hand","windows":1,"foreign":"keep"}]).to_string()).unwrap();
    let journal = Journal::new(&root);
    let claim = journal
        .reserve(reset(ResetReason::Week, "first", None), now)
        .unwrap()
        .unwrap();
    let history_before_spend = fs::read(&file).unwrap();
    fs::write(&file, "{").unwrap();
    assert!(journal.confirm_used(&claim, USER, now, 2).is_err());
    fs::write(&file, history_before_spend).unwrap();
    let journal = Journal::new(&root);
    assert!(
        journal
            .reserve(reset(ResetReason::Expiring, "next", Some(&claim.id)), now)
            .unwrap()
            .is_none()
    );
    journal.confirm_used(&claim, USER, now, 2).unwrap();
    journal.confirm_used(&claim, USER, now, 2).unwrap();
    let history: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(
        history,
        json!([
            {"user":"manual@example.invalid","at":NOW,"why":"hand","windows":1,"foreign":"keep"},
            {"user":USER,"at":NOW,"why":"week","windows":2}
        ])
    );
    let later = UNTIL.parse().unwrap();
    let mut next = reset(ResetReason::Week, "next", None);
    next.until = now.checked_add(48 * 60 * MINUTE).unwrap();
    next.expires = Some(next.until);
    assert!(journal.reserve(next, later).unwrap().is_some());
}

#[test]
fn codex_two_starting_processes_share_one_reservation() {
    const WORKER: &str = "MOEPIE_CODEX_MAINTENANCE_WORKER";
    if let Ok(worker) = std::env::var(WORKER) {
        let root = Path::new(".");
        let now = NOW.parse().unwrap();
        let journal = Journal::new(root);
        let rev = journal.revision(ACCOUNT, now).unwrap();
        fs::write(format!("ready-{worker}"), "").unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(12);
        while !(root.join("ready-one").is_file() && root.join("ready-two").is_file()) {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        if journal
            .reserve(reset(ResetReason::Week, "card", rev.as_deref()), now)
            .unwrap()
            .is_some()
        {
            fs::write(format!("spent-{worker}"), "").unwrap();
        }
        return;
    }
    let home = fixture();
    let run = |worker| {
        home.command(std::env::current_exe().unwrap())
            .args([
                "codex_two_starting_processes_share_one_reservation",
                "--exact",
            ])
            .env(WORKER, worker)
            .output(Duration::from_secs(15))
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (a, b) = runtime.block_on(async { tokio::join!(run("one"), run("two")) });
    for child in [a, b] {
        let child = child.unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
    }
    let claims = ["spent-one", "spent-two"]
        .iter()
        .filter(|name| home.path(name).exists())
        .count();
    assert_eq!(claims, 1);
}
