use super::{
    Desktop, LEGACY, Location, Memory, OLD, PAYLOAD, Platform, SELECTOR, SYSTEM_SELECTOR, Slot,
    SwitchNotice, UNIFIED, put, scene,
};
use moepie_core::{accounts::antigravity::timeline, logins::Error};
use moepie_server::{
    management::account_switch::{Process, ProcessProbe, Processes, Status, SwitchHost},
    signin::Operation,
};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

struct Probe {
    desktop: Desktop,
    writer: Mutex<Option<Process>>,
}

impl Probe {
    fn new(desktop: Desktop) -> Arc<Self> {
        Arc::new(Self {
            desktop,
            writer: Mutex::new(Some(writer("old"))),
        })
    }
}

impl ProcessProbe for Probe {
    fn observe(&self) -> Operation<'_, Processes> {
        Box::pin(async {
            Ok(Processes {
                desktop: self.desktop,
                writers: self.writer.lock().unwrap().clone().into_iter().collect(),
            })
        })
    }
}

fn writer(started: &str) -> Process {
    Process {
        pid: 42,
        started: started.into(),
    }
}

fn login(user: &str, refresh: &str) -> String {
    PAYLOAD
        .replace("Seat@example.invalid", user)
        .replace("refresh-fixture", refresh)
}

#[tokio::test(start_paused = true)]
async fn guard_restores_only_displaced_login_and_records_the_external_selection() {
    let (home, runtime, key) = scene(true);
    let old = login("old@example.invalid", "old-unified");
    put(&home, UNIFIED, &old);
    put(&home, SELECTOR, "");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let mut status = host.status();
    let receipt = host.switch(key.clone()).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    let history = timeline::read(home.home(), None).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].user, "Seat@example.invalid");
    assert_eq!(history[0].prev, "old@example.invalid");

    let mut missing = key;
    missing.id = "absent".into();
    assert!(host.switch(missing).await.is_err());
    put(&home, UNIFIED, old);
    status.changed().await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(timeline::read(home.home(), None).unwrap().len(), 1);

    let external = login("other@example.invalid", "external-grant");
    put(&home, UNIFIED, &external);
    status.changed().await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Idle);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), external);
    let history = timeline::read(home.home(), None).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].user, "other@example.invalid");
    assert_eq!(history[1].prev, "Seat@example.invalid");
    host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_reused_pid_cannot_keep_a_guard_alive() {
    let (home, runtime, key) = scene(true);
    let old = login("old@example.invalid", "old-unified");
    put(&home, UNIFIED, &old);
    put(&home, SELECTOR, "");
    let probe = Probe::new(Desktop::Absent);
    let host = SwitchHost::selected(runtime, Location::files(home.home()), probe.clone());
    let mut status = host.status();
    assert!(host.switch(key.clone()).await.is_ok());
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    *probe.writer.lock().unwrap() = Some(writer("new"));
    put(&home, UNIFIED, &old);
    status.changed().await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Idle);
    assert_eq!(fs::read_to_string(home.path(UNIFIED)).unwrap(), old);
    assert_eq!(timeline::read(home.home(), None).unwrap().len(), 1);
    host.shutdown().await;
    assert!(matches!(host.switch(key).await, Err(Error::Unavailable)));
}

#[tokio::test(start_paused = true)]
async fn a_denied_guard_write_backs_off_then_rechecks_the_same_writer() {
    let (home, runtime, key) = scene(true);
    let old = login("old@example.invalid", "old-unified");
    let backend = Arc::new(Memory::default());
    backend.slots.lock().unwrap()[Slot::Unified as usize] = Some(old.as_bytes().to_vec());
    put(&home, SYSTEM_SELECTOR, "");
    let location = Location::keyring(home.home(), Platform::Linux, backend.clone());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let mut status = host.status();
    host.switch(key).await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    backend.slots.lock().unwrap()[Slot::Unified as usize] = Some(old.as_bytes().to_vec());
    *backend.fail.lock().unwrap() = Some(Error::Refused);
    timeout(Duration::from_secs(31), status.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        *status.borrow_and_update(),
        Status::BackingOff(Error::Refused)
    );
    *backend.fail.lock().unwrap() = None;
    assert!(
        timeout(Duration::from_secs(31), status.changed())
            .await
            .is_err()
    );
    assert_eq!(location.active().await.unwrap().unwrap().raw(), old);
    timeout(Duration::from_secs(600), status.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(timeline::read(home.home(), None).unwrap().len(), 1);
    host.shutdown().await;
}

#[tokio::test]
async fn desktop_can_keep_agy_on_its_actual_login() {
    let (home, runtime, key) = scene(false);
    let old = login("old@example.invalid", "old-unified");
    put(&home, LEGACY, OLD);
    put(&home, UNIFIED, &old);
    put(&home, SELECTOR, "");
    let active = Location::files(home.home());
    let probe = Probe::new(Desktop::PresentOrUnknown);
    let host = SwitchHost::selected(runtime, active.clone(), probe);
    let receipt = host.switch(key).await.unwrap();
    assert_eq!(
        receipt.notice,
        SwitchNotice::DesktopKeepsItsLogin {
            agy_also_keeps_its_login: true
        }
    );
    assert_eq!(active.active().await.unwrap().unwrap().raw(), old);
    assert!(timeline::read(home.home(), None).unwrap().is_empty());
    host.shutdown().await;
}

#[tokio::test]
async fn timeline_failure_does_not_reverse_a_verified_switch() {
    let (home, runtime, key) = scene(true);
    put(&home, "agy-active-history.json", "broken timeline");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let receipt = host.switch(key).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert!(receipt.timeline_error.is_some());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(
        fs::read_to_string(home.path("agy-active-history.json")).unwrap(),
        "broken timeline"
    );
    host.shutdown().await;
}
