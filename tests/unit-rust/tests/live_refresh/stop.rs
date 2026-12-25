use super::*;
use std::sync::mpsc;

pub(super) struct Pause {
    pub(super) owner: std::thread::ThreadId,
    pub(super) gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}
impl Clock for Pause {
    fn now(&self) -> Timestamp {
        if self.owner != std::thread::current().id()
            && let Some((enter, resume)) = self.gate.lock().unwrap().take()
        {
            enter.send(()).unwrap();
            resume.recv_timeout(SECOND * 10).unwrap();
        }
        Timestamp::UNIX_EPOCH
    }
}
#[tokio::test(start_paused = true)]
async fn shutdown_during_blocking_reload_prevents_publication() {
    let dir = tempfile::tempdir().unwrap();
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let clock = Arc::new(Pause {
        owner: std::thread::current().id(),
        gate: Mutex::new(Some((enter, wait))),
    });
    let runtime = Arc::new(Runtime::create(dir.path(), Default::default(), clock).unwrap());
    let before = runtime.pin();
    let file = GatewayFile::open(dir.path()).unwrap();
    file.replace(
        &file.snapshot().revision(),
        GatewaySettings {
            proxy: "direct".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let (tcp, base) = listener().await;
    let workers = Workers::with_metadata(runtime.clone(), base);
    workers.changed();
    wait_for("blocking reload", || entered.try_recv().is_ok()).await;
    let shutdown = workers.shutdown();
    tokio::pin!(shutdown);
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    resume.send(()).unwrap();
    shutdown.await.unwrap();
    assert!(Arc::ptr_eq(&before, &runtime.pin()));
    assert_eq!(runtime.current().settings.proxy, "");
    assert!(runtime.reload().unwrap());
    assert_eq!(runtime.current().settings.proxy, "direct");
    drop(tcp);
}
