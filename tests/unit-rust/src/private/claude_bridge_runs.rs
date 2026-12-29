use super::*;
use std::{future::pending, time::Duration};
use tokio::{sync::oneshot, time::timeout};

const LIMIT: Duration = Duration::from_secs(5);

impl Runs {
    pub(in crate::claude_bridge) fn start<F: Future<Output = ()> + Send + 'static>(
        &self,
        account: AccountKey,
        expires: Instant,
        work: impl FnOnce(Cancel) -> F + Send + 'static,
    ) -> Result<Ticket, Admission> {
        let (registration, cancel) = self.register(&account, 0)?;
        Ok(registration.spawn(cancel, expires, work))
    }
}

fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: "claude".into(),
        id: id.into(),
    }
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(LIMIT, future)
        .await
        .expect("worker failed to make progress")
}

#[tokio::test]
async fn disconnect_keeps_the_slot_until_the_worker_finishes_cleanup() {
    let runs = Runs::new(Some(1));
    let (stopped, stopping) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let ticket = runs
        .start(key("a"), Instant::now() + LIMIT * 2, |cancel| async move {
            let reason = cancel.wait().await;
            let _ = stopped.send(reason);
            released.await.unwrap();
        })
        .unwrap();
    drop(ticket);
    assert_eq!(within(stopping).await.unwrap(), Stop::Disconnected);
    assert!(matches!(
        runs.start(key("b"), Instant::now(), |_| async {}),
        Err(Admission::Full)
    ));
    let (done_tx, mut done_rx) = oneshot::channel();
    let shutdown = async {
        runs.shutdown().await;
        done_tx.send(()).unwrap();
    };
    tokio::pin!(shutdown);
    tokio::select! {
        biased;
        () = &mut shutdown => panic!("shutdown returned before the process and lease were gone"),
        () = async {} => {},
    }
    assert_eq!(done_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    assert!(matches!(
        runs.start(key("b"), Instant::now(), |_| async {}),
        Err(Admission::Closed)
    ));
    release.send(()).unwrap();
    within(shutdown).await;
    done_rx.try_recv().unwrap();
}

fn worker(
    runs: &Runs,
    name: &str,
    home: Option<bool>,
) -> (Ticket, oneshot::Receiver<()>, oneshot::Receiver<Stop>) {
    let (classified, ready) = oneshot::channel();
    let (stopped, why) = oneshot::channel();
    let ticket = runs
        .start(
            key(name),
            Instant::now() + LIMIT * 2,
            move |cancel| async move {
                if let Some(home) = home {
                    cancel.located(home);
                }
                classified.send(()).unwrap();
                stopped.send(cancel.wait().await).unwrap();
            },
        )
        .unwrap();
    (ticket, ready, why)
}

#[tokio::test]
async fn handover_stops_destination_home_and_unknown_but_not_other_isolated_runs() {
    let runs = Runs::new(Some(4));
    let (mut home, home_ready, home_why) = worker(&runs, "old", Some(true));
    let (mut next, next_ready, next_why) = worker(&runs, "next", Some(false));
    let (mut pending, pending_ready, pending_why) = worker(&runs, "unknown", None);
    let (mut other, other_ready, mut other_why) = worker(&runs, "other", Some(false));
    for ready in [home_ready, next_ready, pending_ready, other_ready] {
        within(ready).await.unwrap();
    }
    let (changes, rx) = broadcast::channel(1);
    changes.send(key("next")).unwrap();
    drop(changes);
    within(runs.watch(rx, || {})).await;
    for (ticket, why) in [
        (&mut home, home_why),
        (&mut next, next_why),
        (&mut pending, pending_why),
    ] {
        assert_eq!(within(why).await.unwrap(), Stop::Handover);
        within(ticket.finished()).await;
    }
    assert_eq!(
        other_why.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );
    let mut replacement = runs
        .start(key("next"), Instant::now() + LIMIT, |_| async {})
        .unwrap();
    within(replacement.finished()).await;
    within(runs.shutdown()).await;
    assert_eq!(within(other_why).await.unwrap(), Stop::Shutdown);
    within(other.finished()).await;
}

#[tokio::test]
async fn a_lagged_handover_stops_an_isolated_run_even_when_the_next_destination_differs() {
    let runs = Runs::new(Some(1));
    let (mut ticket, ready, why) = worker(&runs, "missed", Some(false));
    within(ready).await.unwrap();
    let (changes, rx) = broadcast::channel(1);
    changes.send(key("missed")).unwrap();
    changes.send(key("kept")).unwrap();
    drop(changes);
    within(runs.watch(rx, || {})).await;
    assert_eq!(within(why).await.unwrap(), Stop::Handover);
    within(ticket.finished()).await;
}

#[tokio::test]
async fn expiry_signals_cleanup_instead_of_aborting_it() {
    let runs = Runs::new(Some(1));
    let (finished, proof) = oneshot::channel();
    let mut ticket = runs
        .start(key("a"), Instant::now(), |cancel| async move {
            let before_wait = cancel.reason();
            let stopped = cancel.wait().await;
            finished.send((before_wait, stopped)).unwrap();
        })
        .unwrap();
    assert_eq!(
        within(proof).await.unwrap(),
        (Some(Stop::Expired), Stop::Expired)
    );
    within(ticket.finished()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_disconnected_ticket_is_done_after_the_process_tree_is_reaped() {
    use moepie_core::proc::Command;
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let runs = Runs::new(Some(1));
    let (ready_tx, ready) = oneshot::channel();
    let (reaped_tx, reaped) = oneshot::channel();
    let (allow_finish, allowed) = oneshot::channel();
    let (finished_tx, finished) = oneshot::channel();
    let ticket = runs
        .start(
            key("running"),
            Instant::now() + LIMIT * 3,
            |cancel| async move {
                let mut child = Command::new("/bin/sh")
                    .env_clear()
                    .args(["-c", "/bin/sleep 600 & printf 'started\\n'; wait"])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut read = BufReader::new(child.stdout.take().unwrap());
                let mut line = String::new();
                read.read_line(&mut line).await.unwrap();
                assert_eq!(line, "started\n");
                ready_tx.send(()).unwrap();
                assert_eq!(cancel.wait().await, Stop::Disconnected);
                assert!(!child.kill().await.unwrap().success());
                assert_eq!(
                    read.read_u8().await.unwrap_err().kind(),
                    std::io::ErrorKind::UnexpectedEof
                );
                reaped_tx.send(()).unwrap();
                allowed.await.unwrap();
                finished_tx.send(()).unwrap();
            },
        )
        .unwrap();
    within(ready).await.unwrap();
    drop(ticket);
    within(reaped).await.unwrap();
    assert!(matches!(
        runs.start(key("other"), Instant::now(), |_| async {}),
        Err(Admission::Full)
    ));
    allow_finish.send(()).unwrap();
    within(runs.shutdown()).await;
    within(finished).await.unwrap();
}

#[test]
fn default_limit_keeps_headroom_and_has_a_minimum_of_one() {
    let limit = super::super::native::default_limit;
    assert_eq!(limit(None), None);
    assert_eq!(limit(Some(0)), None);
    assert_eq!(limit(Some(128 << 20)), Some(1));
    assert_eq!(limit(Some(512 << 20)), Some(2));
    assert_eq!(limit(Some(1024 << 20)), Some(6));
}

#[tokio::test]
async fn a_waiter_starts_only_after_room_is_released_and_cancellation_leaves_no_slot() {
    let runs = Runs::new(Some(1));
    let until = Instant::now() + LIMIT;
    let (held, _) = runs.admit(&key("held"), 0, until).await.unwrap();
    let cancelled = key("cancelled");
    let mut waiting = Box::pin(runs.admit(&cancelled, 0, until));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    drop(waiting);
    let next = key("next");
    let mut waiting = Box::pin(runs.admit(&next, -1, until));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    drop(held);
    let (held, _) = within(waiting).await.unwrap();
    assert_eq!(runs.shared.lock().unwrap().entries.len(), 1);
    let fuller = key("override");
    let (higher, _) = runs.admit(&fuller, 2, until).await.unwrap();
    assert_eq!(runs.shared.lock().unwrap().entries.len(), 2);
    drop((held, higher));
    within(runs.shutdown()).await;
}

#[tokio::test]
async fn a_full_wait_expires_or_is_woken_by_shutdown_without_running() {
    let runs = Runs::new(None);
    let until = Instant::now() + LIMIT;
    let (held, _) = runs.admit(&key("held"), 1, until).await.unwrap();
    let next = key("next");
    let deadline = Instant::now() + Duration::from_millis(10);
    assert!(matches!(
        runs.admit(&next, 1, deadline).await,
        Err(Admission::Full)
    ));
    let mut waiting = Box::pin(runs.admit(&next, 1, until));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    let mut shutdown = Box::pin(runs.shutdown());
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    assert!(matches!(within(waiting).await, Err(Admission::Closed)));
    drop(held);
    within(shutdown).await;
}

#[tokio::test]
async fn shutdown_signals_existing_worker_before_waiting_for_its_exit() {
    let runs = Runs::new(Some(1));
    let (mut ticket, ready, why) = worker(&runs, "pending", None);
    within(ready).await.unwrap();
    within(runs.shutdown()).await;
    assert_eq!(within(why).await.unwrap(), Stop::Shutdown);
    within(ticket.finished()).await;
    assert!(matches!(
        runs.start(key("after"), Instant::now(), |_| pending()),
        Err(Admission::Closed)
    ));
}
