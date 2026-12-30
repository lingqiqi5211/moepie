use super::{File, Issue, Outcome, Provider, claude_swap, file_text, run, sandbox, saved};
use moepie_unit_tests::TestSandbox;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::fs;

fn export(org: &str, mark: &str, expiry: i64) -> Value {
    claude_swap("seat@example.test", org, mark, expiry, "")
}

fn import(s: &TestSandbox, document: &Value) -> Outcome {
    let text = document.to_string();
    let mut rows = run(s, Provider::Claude, &[File::Content(&text)]).unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0).outcome
}

fn current_version() -> String {
    let hash = digest(&SHA256, b"fixture-access-old\0fixture-refresh-old");
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn lapsed_sign_in_accepts_a_replacement_without_a_newer_expiry() {
    for refused in [current_version(), String::new()] {
        for expires in [None, Some(1000)] {
            let s = sandbox();
            let old = export("a", "old", 5000);
            let Outcome::Added(key) = import(&s, &old) else {
                panic!("expected a saved account");
            };
            let mut records = saved(&s);
            records[0]["lapsed"] = json!("Sign in again");
            records[0]["refused"] = json!(refused);
            records[0]["on"] = json!(false);
            records[0]["custom"] = json!("keep");
            fs::write(s.path("logins.json"), json!(records).to_string()).unwrap();
            let original = file_text(&s, "logins.json");
            assert_eq!(import(&s, &old), Outcome::Exists(key.clone()));
            assert_eq!(file_text(&s, "logins.json"), original);
            let mut next = json!({"platform":"anthropic", "type":"oauth",
                "credentials":{"email_address":"seat@example.test", "access_token":"new-access",
                    "refresh_token":"new-refresh"}, "extra":{"account_uuid":"member", "org_uuid":"a"}});
            if let Some(at) = expires {
                next["credentials"]["expiresAt"] = json!(at);
            }
            assert_eq!(import(&s, &next), Outcome::Updated(key.clone()));
            assert_eq!(file_text(&s, "logins.json.bak"), original);
            let updated = saved(&s);
            assert_eq!(updated.len(), 1);
            let row = &updated[0];
            assert_eq!(row["id"], key.id);
            assert_eq!(row["user"], records[0]["user"]);
            assert_eq!(row["custom"], "keep");
            assert_eq!(row["on"], false);
            assert_eq!(row["lapsed"], "");
            assert_eq!(row["refused"], "");
            let oauth = &row["auth"]["claudeAiOauth"];
            assert_eq!(oauth["expiresAt"], expires.unwrap_or(1));
            assert_eq!(oauth["accessToken"], "new-access");
            assert_eq!(oauth["refreshToken"], "new-refresh");
        }
    }
}

#[test]
fn stale_refusal_and_local_ownership_do_not_allow_replacement() {
    for patch in [
        json!({"lapsed":"Sign in again", "refused":"another-version"}),
        json!({"refused":current_version()}),
        json!({"lapsed":"Sign in again", "held":true}),
        json!({"lapsed":"Sign in again", "home":"reserved"}),
    ] {
        let s = sandbox();
        assert!(matches!(
            import(&s, &export("a", "old", 5000)),
            Outcome::Added(_)
        ));
        let mut records = saved(&s);
        records[0]
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let before = json!(records).to_string();
        fs::write(s.path("logins.json"), &before).unwrap();
        for at in [0, 4900, 5000] {
            assert_eq!(
                import(&s, &export("a", "new", at)),
                Outcome::Refused(Issue::SavedSignIn)
            );
            assert_eq!(file_text(&s, "logins.json"), before);
        }
    }
}

#[test]
fn a_shared_token_cannot_choose_an_owner_by_file_order() {
    for field in ["accessToken", "refreshToken"] {
        let s = sandbox();
        let a = export("a", "one", 1000);
        let mut b = export("b", "two", 2000);
        b["credentials"]["claudeAiOauth"][field] = a["credentials"]["claudeAiOauth"][field].clone();
        let first = a.to_string();
        let second = b.to_string();
        let config = file_text(&s, "v2/providers.json");
        for pair in [[&first, &second], [&second, &first]] {
            let results = run(&s, Provider::Claude, &pair.map(|p| File::Content(p))).unwrap();
            assert_eq!(results.len(), 2);
            for (i, row) in results.iter().enumerate() {
                assert_eq!(row.file, i + 1);
                assert_eq!(row.outcome, Outcome::Refused(Issue::IdentityConflict));
            }
            assert!(!s.path("logins.json").exists());
            assert_eq!(file_text(&s, "v2/providers.json"), config);
        }
        assert!(matches!(import(&s, &a), Outcome::Added(_)));
        let before = file_text(&s, "logins.json");
        assert_eq!(import(&s, &b), Outcome::Refused(Issue::IdentityConflict));
        assert_eq!(file_text(&s, "logins.json"), before);
    }
}

#[test]
fn all_conflicting_claims_are_refused_without_blocking_unrelated_accounts() {
    let s = sandbox();
    let first = export("a", "first", 1000);
    let mut second = export("b", "second", 1000);
    second["credentials"]["claudeAiOauth"]["accessToken"] = json!("fixture-access-first");
    let mut third = export("c", "third", 1000);
    third["credentials"]["claudeAiOauth"]["refreshToken"] = json!("fixture-refresh-second");
    let other = export("d", "other", 1000);
    let batch = json!([first, first, second, third, other, other]).to_string();
    let results = run(&s, Provider::Claude, &[File::Content(&batch)]).unwrap();
    assert_eq!(results.len(), 6);
    assert!(
        results[..4]
            .iter()
            .all(|row| row.outcome == Outcome::Refused(Issue::IdentityConflict))
    );
    assert!(matches!(results[4].outcome, Outcome::Added(_)));
    assert_eq!(results[5].outcome, Outcome::Refused(Issue::Duplicate));
    let kept = saved(&s);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["profile"]["organizationUuid"], "d");
}

#[test]
fn the_same_seat_can_import_a_newer_refresh_with_unchanged_access() {
    let s = sandbox();
    let original = export("a", "old", 1000);
    let Outcome::Added(key) = import(&s, &original) else {
        panic!("expected a saved account");
    };
    let mut new = export("a", "new", 2000);
    new["credentials"]["claudeAiOauth"]["accessToken"] = json!("fixture-access-old");
    assert_eq!(import(&s, &new), Outcome::Updated(key.clone()));
    let kept = file_text(&s, "logins.json");
    assert_eq!(
        saved(&s)[0]["auth"]["claudeAiOauth"]["refreshToken"],
        "fixture-refresh-new"
    );
    assert_eq!(import(&s, &export("a", "new", 3000)), Outcome::Exists(key));
    assert_eq!(import(&s, &original), Outcome::Refused(Issue::SavedSignIn));
    assert_eq!(file_text(&s, "logins.json"), kept);
}
