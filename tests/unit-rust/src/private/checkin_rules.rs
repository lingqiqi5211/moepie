use super::*;

fn utc(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn after(at: Timestamp, minutes: u64) -> Timestamp {
    at.checked_add(Duration::from_secs(minutes * 60)).unwrap()
}

fn answer(outcome: CheckinOutcome) -> Answer {
    Answer {
        outcome: Outcome::Standard(outcome),
        credit: 0.0,
        streak: 0,
        until: None,
        failure: None,
    }
}

#[test]
fn midnight_noon_and_explicit_vendor_expiry() {
    let at = utc("2026-10-20T16:00:00Z");
    assert_eq!(day(utc("2026-10-20T15:59:59Z")), "2026-10-20");
    assert_eq!(day(at), "2026-10-21");

    let mut row = Record::from_attempt(at, answer(CheckinOutcome::Done), None);
    assert!(row.provisional());
    assert!(row.settled(after(at, 29), Mode::Automatic, Cadence::Daily));
    assert!(!row.settled(after(at, 30), Mode::Automatic, Cadence::Daily));
    assert!(!row.settled(at, Mode::Manual, Cadence::Daily));

    row.answer.until = Some(after(at, 60));
    assert!(row.settled(after(at, 59), Mode::Automatic, Cadence::Daily));
    assert!(!row.settled(after(at, 60), Mode::Automatic, Cadence::Daily));

    let noon = after(at, 12 * 60);
    let row = Record::from_attempt(noon, answer(CheckinOutcome::Ineligible), None);
    assert!(!row.provisional());
    assert!(row.settled(after(noon, 60), Mode::Automatic, Cadence::Daily));
    assert!(!row.settled(after(noon, 12 * 60), Mode::Automatic, Cadence::Daily));
}

#[test]
fn campaign_rechecks_even_after_claim_and_keeps_same_day_claim_marker() {
    let at = utc("2026-10-21T01:00:00Z");
    let claimed = Record::from_attempt(at, answer(CheckinOutcome::Claimed), None);
    assert!(claimed.settled(at, Mode::Manual, Cadence::Daily));
    assert!(!claimed.settled(at, Mode::Manual, Cadence::Campaign));
    assert!(claimed.settled(after(at, 29), Mode::Automatic, Cadence::Campaign));
    assert!(!claimed.settled(after(at, 30), Mode::Automatic, Cadence::Campaign));

    let done = Record::from_attempt(after(at, 30), answer(CheckinOutcome::Done), Some(&claimed));
    assert_eq!(done.claimed, Some(at));
    assert!(!done.provisional());
    assert!(done.settled(after(at, 45), Mode::Manual, Cadence::Daily));

    let next = Record::from_attempt(
        after(at, 24 * 60),
        answer(CheckinOutcome::Done),
        Some(&done),
    );
    assert_eq!(next.claimed, None);
    assert!(next.provisional());

    let mut app = answer(CheckinOutcome::Inactive);
    app.outcome = Outcome::App(OwnApp::Required);
    for result in [app, answer(CheckinOutcome::Captcha)] {
        let row = Record::from_attempt(at, result, None);
        assert!(row.settled(at, Mode::Manual, Cadence::Daily));
        assert!(!row.settled(at, Mode::Manual, Cadence::Campaign));
    }
}

#[test]
fn unanswered_backoff_caps_and_resets_after_response_or_new_day() {
    let at = utc("2026-10-21T01:00:00Z");
    let mut offline = answer(CheckinOutcome::Failed);
    offline.failure = Some(FailureReason::Unanswered);
    let mut previous = None;
    for (tries, delay) in [1, 2, 4, 8, 16, 30, 30].into_iter().enumerate() {
        let row = Record::from_attempt(at, offline.clone(), previous.as_ref());
        assert_eq!(row.tries, tries as u32);
        assert_eq!(row.next_automatic(Cadence::Daily), Some(after(at, delay)));
        assert!(!row.settled(at, Mode::Manual, Cadence::Daily));
        previous = Some(row);
    }

    let response = Record::from_attempt(at, answer(CheckinOutcome::Failed), previous.as_ref());
    assert_eq!(response.tries, 0);
    assert_eq!(response.next_automatic(Cadence::Daily), Some(after(at, 30)));
    let again = Record::from_attempt(at, offline.clone(), Some(&response));
    assert_eq!(again.tries, 0);
    let tomorrow = Record::from_attempt(after(at, 24 * 60), offline, previous.as_ref());
    assert_eq!(tomorrow.tries, 0);
}
