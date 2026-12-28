use super::*;
use serde_json::json;
use tokio::io::BufReader;

#[tokio::test]
async fn cli_records_are_read_individually_and_diagnostics_do_not_contain_child_text() {
    let raw =
        b"\n{\"type\":\"system\"}\r\n{\"type\":\"assistant\",\"message\":{}}\nsynthetic-secret";
    let mut reader = BufReader::new(raw.as_slice());
    let mut buffer = Vec::new();
    assert!(matches!(
        next(&mut reader, &mut buffer).await.unwrap(),
        Some(Record::Housekeeping)
    ));
    assert!(matches!(
        next(&mut reader, &mut buffer).await.unwrap(),
        Some(Record::Assistant {
            sidechain: false,
            ..
        })
    ));
    let Err(error) = next(&mut reader, &mut buffer).await else {
        panic!("accepted malformed CLI output")
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(!error.to_string().contains("synthetic-secret"));
    assert!(next(&mut reader, &mut buffer).await.unwrap().is_none());
}

#[test]
fn restricted_cli_accounts_are_classified_without_forwarding_private_diagnostics() {
    for (status, diagnostic) in [
        (400, "This organization has been disabled"),
        (403, "This organization has been disabled"),
        (
            403,
            "Your account can't receive replies from Claude right now",
        ),
        (
            403,
            "Your account can’t receive replies from Claude right now",
        ),
        (
            403,
            "Your account cannot receive responses from Claude right now",
        ),
    ] {
        let diagnostic = format!("{diagnostic}. synthetic-private-detail");
        let failure = Failure::new(Some(status), [&diagnostic].into_iter());
        assert_eq!(failure.status.as_u16(), 403, "{diagnostic}");
        assert_eq!(
            failure.message,
            "This organization has been disabled for Claude Code"
        );
    }
    for (status, diagnostic) in [
        (400, "Invalid arguments. synthetic-private-detail"),
        (400, "Your account can't receive replies from Claude"),
        (502, "This organization has been disabled"),
        (503, "Your account cannot receive responses from Claude"),
    ] {
        let failure = Failure::new(Some(status), [diagnostic].into_iter());
        assert_eq!(failure.status.as_u16(), status);
        assert_eq!(
            failure.message,
            "Claude Code reported a model request failure"
        );
    }
}

#[test]
fn cli_windows_keep_reported_usage_without_inventing_missing_samples() {
    let Record::RateLimitEvent { rate_limit_info } = serde_json::from_value(json!({
        "type":"rate_limit_event", "rate_limit_info":{
            "rateLimitType":"five_hour", "utilization":0.4, "resetsAt":1900000000,
            "unifiedWindows":{
                "seven_day":{"utilization":0.1,"resetsAt":1900000001},
                "seven_day_opus":{"status":"rejected","resetsAt":1900000002},
                "seven_day_sonnet":{"status":"allowed","resetsAt":1900000003}
            }
        }
    }))
    .unwrap() else {
        panic!("expected windows")
    };
    let limits = rate_limit_info.limits();
    assert_eq!(
        limits
            .iter()
            .map(|v| (v.kind, v.used, v.resets.unwrap().as_second()))
            .collect::<Vec<_>>(),
        [
            ("seven_day", 0.1, 1900000001),
            ("seven_day_opus", 1.0, 1900000002),
            ("five_hour", 0.4, 1900000000),
        ]
    );
}
