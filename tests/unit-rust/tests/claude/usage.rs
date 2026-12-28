use jiff::{Timestamp, tz::TimeZone};
use moepie_core::accounts::claude::usage::{UsageError, parse};

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

#[test]
fn usage_scopes_overages_and_week_only() {
    let now = at("2026-10-01T04:00Z");
    let text = "\x1b[1mCurrent session: 100% used · resets Oct 1 at 3:30pm (Asia/Shanghai)\x1b[0m\n\
        Current week (all models): 4% used · resets Oct 3 at 2pm (Asia/Shanghai)\n\
        Current week (Opus): 12.5% used · resets Jan 2 at 2pm (Asia/Shanghai)\n\
        Current week (Sonnet only): 100% used · resets Oct 4, 2pm (UTC)\n\
        Current week (Sonnet): 55% used\nCurrent week (Fable 5.1): 0% used\nUsing your overages";
    let w = parse(text, now, &TimeZone::UTC).unwrap();
    assert_eq!(w.len(), 6);
    assert_eq!(w[0].name, "5 hours");
    assert_eq!(w[0].resets_at, Some(at("2026-10-01T07:30Z")));
    assert_eq!(w[1].name, "7 days");
    assert_eq!(w[1].span.as_secs(), 604800);
    assert_eq!(w[1].used, 4.0);
    assert_eq!(w[2].used, 12.5);
    assert_eq!(w[2].resets_at, Some(at("2026-01-02T06:00Z")));
    assert_eq!(w[3].model, "sonnet");
    assert_eq!(w[3].used, 100.0);
    assert_eq!(w[4].model, "fable-5-1");
    assert_eq!(w[4].resets_at, None);
    assert_eq!(w[5].display, Some("In use"));
    assert_eq!(w[5].resets_at, Some(at("2026-10-04T14:00Z")));
    let only = parse("Current week: 75% used", now, &TimeZone::UTC).unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].name, "7 days");
    for text in [
        "",
        "You are currently using your subscription to power your Claude Code usage.",
    ] {
        assert_eq!(parse(text, now, &TimeZone::UTC), Err(UsageError::Temporary));
    }
    for message in ["401", "hit your limit", "Not logged in", "forbidden"] {
        assert_eq!(
            parse(&format!("{text}\n{message}"), now, &TimeZone::UTC),
            Err(UsageError::Denied)
        );
    }
    assert_eq!(
        parse("permission denied", now, &TimeZone::UTC),
        Err(UsageError::Invalid)
    );
}

#[test]
fn resets_follow_the_reported_zone_window_and_clock_changes() {
    for (when, window, reset, expected) in [
        ("2026-10-05T12:00Z", "session", "11am", "2026-10-05T11:00Z"),
        (
            "2026-10-05T12:00Z",
            "week",
            "11am (UTC)",
            "2026-10-06T11:00Z",
        ),
        ("2026-10-05T12:00Z", "session", "7pm", "2026-10-05T19:00Z"),
        (
            "2026-10-05T12:00Z",
            "session",
            "7:01pm",
            "2026-10-04T19:01Z",
        ),
        (
            "2026-10-05T12:00Z",
            "session",
            "Oct 5, 7:01pm",
            "2025-10-05T19:01Z",
        ),
        (
            "2026-10-05T12:00Z",
            "week",
            "Jan 2, 2027 at 9AM",
            "2027-01-02T09:00Z",
        ),
        (
            "2027-01-01T00:00:05Z",
            "week",
            "Dec 31, 11:59pm",
            "2026-12-31T23:59Z",
        ),
        (
            "2026-12-31T22:00Z",
            "week",
            "Jan 1 at 3pm",
            "2027-01-01T15:00Z",
        ),
        (
            "2026-11-01T05:20Z",
            "week",
            "1:30am (America/New_York)",
            "2026-11-01T05:30Z",
        ),
        (
            "2026-11-01T06:20Z",
            "week",
            "Nov 1, 1:30am (America/New_York)",
            "2026-11-01T06:30Z",
        ),
        (
            "2026-04-04T15:10Z",
            "week",
            "Apr 5, 1:45am (Australia/Lord_Howe)",
            "2026-04-04T15:15Z",
        ),
        (
            "2026-09-06T03:31Z",
            "week",
            "12:30am (America/Santiago)",
            "2026-09-07T03:30Z",
        ),
    ] {
        let line = format!("Current {window}: 2% used · resets {reset}");
        let got = parse(&line, at(when), &TimeZone::UTC).unwrap();
        assert_eq!(got[0].resets_at, Some(at(expected)), "{line}");
    }
}
