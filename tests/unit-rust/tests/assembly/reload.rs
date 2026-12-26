use super::*;
use crate::assembly::{GatewayServer, peers::home::TestSandbox};
use moepie_core::clock::SystemClock;
use std::net::TcpListener;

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
        assert!(restore_file(&r, &old, &rejected, &stale).is_ok());
        let pin = r.pin();
        assert_eq!(pin.generation.settings.classify_timeout, 8);
        assert_eq!(
            pin.generation.settings.port,
            if another_port { 14002 } else { old.port }
        );
    }
}

#[tokio::test]
async fn rollback_retains_both_errors_and_skips_the_same_failed_request() {
    let dir = TestSandbox::create();
    let r = create(&dir);
    let mut server = GatewayServer::open(
        r.clone(),
        Environment {
            metadata: Some("http://127.0.0.1:0/disabled".into()),
            wsl: Some(Arc::new(|| Ok(Default::default()))),
            ..Default::default()
        },
    )
    .await
    .unwrap();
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
