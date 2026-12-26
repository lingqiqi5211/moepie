use super::{Files, Tls, WAITING, Waiting};
use std::{
    path::Path,
    task::{Context, Waker},
};
use tokio::sync::oneshot::error::TryRecvError;

#[test]
fn ipv6_hosts_share_a_slot_count_only_within_the_same_64() {
    let queue = Waiting::default();
    let mut other = queue.enter("2001:db8:0:1::1".parse().unwrap());
    let mut crowd: Vec<_> = (1..WAITING)
        .map(|i| queue.enter(format!("2001:db8:0:2::{i:x}").parse().unwrap()))
        .collect();
    let _new = queue.enter("192.0.2.1".parse().unwrap());
    assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(crowd[0].try_recv(), Err(TryRecvError::Closed));
    assert_eq!(crowd[1].try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn a_mapped_peer_counts_toward_its_ipv4_address() {
    let queue = Waiting::default();
    let mut other = queue.enter("192.0.2.1".parse().unwrap());
    let mut oldest = queue.enter("::ffff:192.0.2.2".parse().unwrap());
    let _rest: Vec<_> = (0..WAITING - 2)
        .map(|_| queue.enter("192.0.2.2".parse().unwrap()))
        .collect();
    let _new = queue.enter("192.0.2.3".parse().unwrap());
    assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(oldest.try_recv(), Err(TryRecvError::Closed));
}

#[test]
fn a_cancelled_handshake_leaves_the_reload_serialized() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/unit-rust/fixtures/tls");
    let tls = Tls::load(Files {
        cert: dir.join("first.pem"),
        key: dir.join("first.key"),
    })
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let blocked = tokio::task::spawn_blocking(move || gate.recv());
        // Cancel the caller while its job is queued. A later handshake must
        // still wait for that job before inspecting the files itself.
        let mut first = Box::pin(tls.current());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut cx).is_pending());
        drop(first);
        assert!(tls.loaded.try_lock().is_err());
        let mut next = Box::pin(tls.current());
        assert!(next.as_mut().poll(&mut cx).is_pending());
        drop(release);
        let _ = blocked.await.unwrap();
        let config = next.await.unwrap();
        assert_eq!(config.alpn_protocols, [b"http/1.1".to_vec()]);
    });
}
