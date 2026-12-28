use super::accounts::{key, put, row};
use moepie_core::{
    accounts::{
        Library,
        claude::{Claude, Location, View},
    },
    clock::{Clock, Timestamp},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};

struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        Timestamp::UNIX_EPOCH
    }
}

// Build both expectations from the input, independently of the Rust reader.
// The reference compares all fields it knows, including raw auth and profile.
#[tokio::test]
#[ignore = "requires the offline 0.1.17 reader"]
async fn handover_legacy_readback() {
    let oracle = std::env::var_os("MOEPIE_ACCOUNT_ORACLE").unwrap();
    let h = TestSandbox::new();
    fs::create_dir(h.path("home")).unwrap();
    let mut personal = row("a");
    personal["held"] = true.into();
    let mut target = row("b");
    let mut sibling = row("c");
    sibling["paused"] = true.into();
    sibling["order"] = 1.into();
    put(h.path("logins.json"), &json!([personal, target, sibling]));
    personal["auth"]["claudeAiOauth"]["refreshToken"] = "synthetic-new".into();
    personal["auth"]["claudeAiOauth"]["expiresAt"] = 500.into();
    put(h.path("home/.credentials.json"), &personal["auth"]);
    put(
        h.path("home/.claude.json"),
        &json!({"oauthAccount":personal["profile"]}),
    );
    let clock = Arc::new(Fixed);
    let db = Library::new(h.home(), clock.clone(), vec![Arc::new(View::default())]).unwrap();
    let home = Location::home(h.home(), Some(&h.path("home")), None).unwrap();
    let host = Claude::new(Arc::new(db), home, clock).unwrap();
    host.switch(&key("b")).await.unwrap();

    personal["held"] = false.into();
    personal["seen"] = "1970-01-01T00:00:00Z".into();
    let staged = json!([personal, target, sibling]);
    target["held"] = true.into();
    let cases = json!([
        {"Before":staged,"After":h.path("logins.json.bak")},
        {"Before":[personal, target, sibling],"After":h.path("logins.json")}
    ]);
    put(h.path("cases.json"), &cases);
    let output = h
        .command(oracle)
        .arg("cases.json")
        .output(Duration::from_secs(30))
        .await
        .unwrap();
    assert!(output.status.success());
    let result: Vec<Vec<Value>> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.len(), 2);
    for seats in result {
        assert_eq!(seats.len(), 3);
        for (seat, expected) in seats.iter().zip([&sibling, &personal, &target]) {
            assert_eq!(seat[0], expected["id"]);
            assert_eq!(seat[1], expected["user"]);
            assert_eq!(seat[5], expected["plan"]);
        }
        assert_eq!(seats[0][3], true);
    }
}
