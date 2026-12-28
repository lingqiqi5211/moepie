use super::{super::runs::Runs, *};
use moepie_core::{
    accounts::{
        AccountKey, Library,
        claude::{Claude, Location, Purpose, View},
    },
    clock::SystemClock,
};
use serde_json::json;
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout},
};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn fixture() -> (Temp, Claude, AccountKey) {
    let root = std::env::temp_dir().join(format!(
        "claude-bridge-{}",
        moepie_core::logins::nonce().unwrap()
    ));
    fs::create_dir(&root).unwrap();
    let temp = Temp(root);
    fs::create_dir(temp.0.join("home")).unwrap();
    let key = AccountKey {
        provider: "claude".into(),
        id: "saved".into(),
    };
    fs::write(temp.0.join("logins.json"), serde_json::to_vec(&json!([{
        "agent":"claude", "id":key.id, "user":"test@example.invalid", "on":true, "plan":"pro",
        "profile":{"accountUuid":"synthetic-account", "emailAddress":"test@example.invalid"},
        "auth":{"claudeAiOauth":{"accessToken":"synthetic", "refreshToken":"synthetic-refresh", "expiresAt":100, "subscriptionType":"pro"}}
    }])).unwrap()).unwrap();
    let clock = Arc::new(SystemClock);
    let library = Library::new(&temp.0, clock.clone(), vec![Arc::new(View::default())]).unwrap();
    let home = Location::home(&temp.0, Some(&temp.0.join("home")), None).unwrap();
    let claude = Claude::new(Arc::new(library), home, clock).unwrap();
    (temp, claude, key)
}

#[tokio::test]
async fn duplicate_and_late_windows_do_not_replace_the_owned_reading() {
    let (_temp, claude, account) = fixture();
    let runs = Runs::new(Some(1));
    let (ready_tx, ready) = oneshot::channel();
    let (finished_tx, finished) = oneshot::channel();
    let key = account.clone();
    let host = claude.clone();
    let limit = Duration::from_secs(5);
    let ticket = runs
        .start(
            account.clone(),
            Instant::now() + limit * 2,
            |cancel| async move {
                let run = host.prepare_run(&key, Purpose::Reply).await.unwrap();
                cancel.located(run.active());
                let mut limits = Limits::default();
                limits.begin(1);
                let window = |used| {
                    [Limit {
                        kind: "five_hour",
                        used,
                        resets: None,
                    }]
                };
                let newer = Sample {
                    turn: 1,
                    sequence: 3,
                };
                let older = Sample {
                    turn: 1,
                    sequence: 2,
                };
                assert!(limits.observe(newer, &window(0.4), &cancel, &run).unwrap());
                assert!(!limits.observe(newer, &window(1.), &cancel, &run).unwrap());
                assert!(!limits.observe(older, &window(1.), &cancel, &run).unwrap());
                limits.finish();
                assert!(
                    !limits
                        .observe(
                            Sample {
                                turn: 1,
                                sequence: 4
                            },
                            &window(1.),
                            &cancel,
                            &run
                        )
                        .unwrap()
                );
                limits.begin(2);
                assert!(
                    !limits
                        .observe(
                            Sample {
                                turn: 1,
                                sequence: 5
                            },
                            &window(1.),
                            &cancel,
                            &run
                        )
                        .unwrap()
                );
                let next = Sample {
                    turn: 2,
                    sequence: 1,
                };
                assert!(limits.observe(next, &window(0.5), &cancel, &run).unwrap());
                ready_tx.send(()).unwrap();
                cancel.wait().await;
                assert!(
                    !limits
                        .observe(
                            Sample {
                                turn: 2,
                                sequence: 2
                            },
                            &window(1.),
                            &cancel,
                            &run
                        )
                        .unwrap()
                );
                run.finish(false).await.unwrap();
                finished_tx.send(()).unwrap();
            },
        )
        .unwrap();
    timeout(limit, ready).await.unwrap().unwrap();
    let accepted = claude.kept(&account).unwrap();
    assert_eq!(accepted.windows[0].used, 50.);
    drop(ticket);
    timeout(limit, finished).await.unwrap().unwrap();
    timeout(limit, runs.shutdown()).await.unwrap();
    let after = claude.kept(&account).unwrap();
    assert_eq!(after.sampled, accepted.sampled);
    assert_eq!(after.windows[0].used, 50.);
}
