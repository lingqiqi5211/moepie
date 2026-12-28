use super::*;
use crate::assembly::{GatewayServer, peers::home::TestSandbox};
use moepie_core::clock::SystemClock;
use std::net::TcpListener;

#[test]
fn plugin_address_uses_the_bound_port_and_a_reachable_host() {
    for (setting, expected) in [
        ("", "127.0.0.1:42002"),
        (":0", "127.0.0.1:42002"),
        ("0.0.0.0:0", "127.0.0.1:42002"),
        ("[::]:0", "127.0.0.1:42002"),
        ("[::1]:0", "[::1]:42002"),
        ("localhost:0", "localhost:42002"),
        ("192.0.2.5:42002", "192.0.2.5:42002"),
    ] {
        let place = Place::new(setting, None).unwrap();
        assert_eq!(place.local_address(42002), expected);
    }
}

fn socket() -> TcpListener {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(!matches!(socket.local_addr().unwrap().port(), 3425 | 3430));
    socket
}
fn create(dir: &TestSandbox) -> Arc<Runtime> {
    let settings = GatewaySettings {
        port: socket().local_addr().unwrap().port(),
        ..Default::default()
    };
    Arc::new(Runtime::create(dir.home(), settings, Arc::new(SystemClock)).unwrap())
}
fn edit(r: &Runtime, change: impl FnOnce(&mut GatewaySettings)) {
    let file = GatewayFile::open(&r.root).unwrap();
    let old = file.snapshot();
    let mut s = old.settings.clone();
    change(&mut s);
    file.replace(&old.revision(), s).unwrap();
}
#[test]
fn conflict_preserves_newer_listener_or_unrelated_edit() {
    for another_port in [true, false] {
        let dir = TestSandbox::create();
        let r = create(&dir);
        let old = r.pin().generation.settings.clone();
        edit(&r, |s| s.port = 14001);
        r.reload().unwrap();
        let rejected = r.pin().generation.settings.clone();
        let stale = GatewayFile::open(dir.home()).unwrap();
        edit(&r, |s| {
            if another_port {
                s.port = 14002;
            }
            s.classify_timeout = 8;
        });
        assert!(restore_file(&r, &old, &rejected, &stale, |rev, s| stale.replace(rev, s)).is_ok());
        let pin = r.pin();
        assert_eq!(pin.generation.settings.classify_timeout, 8);
        assert_eq!(
            pin.generation.settings.port,
            if another_port { 14002 } else { old.port }
        );
    }
}

fn environment() -> Environment {
    Environment {
        metadata: Some("http://127.0.0.1:0/disabled".into()),
        wsl: Some(Arc::new(|| Ok(Default::default()))),
        ..Default::default()
    }
}

#[tokio::test]
async fn open_reports_the_occupied_loopback_port() {
    let dir = TestSandbox::create();
    let runtime = create(&dir);
    let busy = socket();
    let port = busy.local_addr().unwrap().port();
    edit(&runtime, |s| s.port = port);
    runtime.reload().unwrap();
    let err = GatewayServer::open(runtime, environment())
        .await
        .err()
        .expect("occupied listener");
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert_eq!(err.to_string(), Problem::Taken(port).to_string());
}

#[tokio::test]
async fn apply_keeps_a_newer_listener_and_follows_it() {
    let dir = TestSandbox::create();
    let r = create(&dir);
    let mut server = GatewayServer::open(r.clone(), environment()).await.unwrap();
    let mut owner = server.owner.take().unwrap();
    let control = server.control();
    let mut changes = control.changes();
    let before = control.address();
    let busy = socket();
    let blocked = busy.local_addr().unwrap().port();
    edit(&r, |s| s.port = blocked);
    r.reload().unwrap();
    let free = socket();
    let newer = free.local_addr().unwrap();
    edit(&r, |s| s.port = newer.port());
    owner.apply(&control).await;
    assert_eq!(*changes.borrow_and_update(), Err(Problem::Taken(blocked)));
    assert_eq!(control.address(), before);
    assert_eq!(r.pin().generation.settings.port, newer.port());
    drop(free);
    owner.apply(&control).await;
    assert_eq!(*changes.borrow_and_update(), Ok(newer));
    assert_eq!(control.address(), Some(newer));
    server.run(async {}).await.unwrap();
}

#[test]
fn fourth_conflicting_save_reports_failure() {
    let dir = TestSandbox::create();
    let r = create(&dir);
    let old = r.pin().generation.settings.clone();
    edit(&r, |s| s.port = 14001);
    let file = GatewayFile::open(dir.home()).unwrap();
    let rejected = file.snapshot();
    let mut attempts = 0;
    let result = restore_file(&r, &old, &rejected.settings, &file, |revision, settings| {
        attempts += 1;
        edit(&r, |s| s.classify_timeout = attempts + 5);
        file.replace(revision, settings)
    });
    assert_eq!(result, Err(Error::Conflict.to_string()));
    assert_eq!(attempts, 4);
    let current = file.reload().unwrap();
    assert_eq!(current.settings.classify_timeout, 9);
    assert_eq!(current.settings.port, 14001);
}

#[tokio::test]
async fn rollback_retains_both_errors_and_skips_the_same_failed_request() {
    let dir = TestSandbox::create();
    let r = create(&dir);
    let mut server = GatewayServer::open(r.clone(), environment()).await.unwrap();
    let mut owner = server.owner.take().unwrap();
    let control = server.control();
    let at = control.address().unwrap();
    let blocked = socket();
    let wanted = blocked.local_addr().unwrap();
    let mut changes = control.changes();
    edit(&r, |s| s.port = wanted.port());
    r.reload().unwrap();
    let path = GatewayFile::path(dir.home());
    let backup = dir.path("hold");
    std::fs::rename(&path, &backup).unwrap();
    owner.apply(&control).await;
    let error = changes.borrow_and_update().clone().unwrap_err().to_string();
    assert!(
        error.contains(&Problem::Taken(wanted.port()).to_string()),
        "{error}"
    );
    assert!(
        error.contains("restore") && error.contains("missing"),
        "{error}"
    );
    std::fs::rename(&backup, &path).unwrap();
    drop(blocked);
    edit(&r, |s| s.classify_timeout = 8);
    r.reload().unwrap();
    owner.apply(&control).await;
    assert!(!changes.has_changed().unwrap());
    assert_eq!(control.address(), Some(at));
    edit(&r, |s| s.allow_ips.push("192.0.2.1".into()));
    r.reload().unwrap();
    owner.apply(&control).await;
    assert_eq!(*changes.borrow_and_update(), Ok(wanted));
    server.run(async {}).await.unwrap();
}

#[test]
fn original_bind_error_survives_cleanup_failure() {
    let err = super::super::open_error(
        Problem::Taken(23456),
        Err(std::io::ErrorKind::TimedOut.into()),
    );
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert_eq!(err.to_string(), Problem::Taken(23456).to_string());
}
