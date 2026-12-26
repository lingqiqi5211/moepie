//! Subscribe before binding the listener. Continue listening through every save.
use crate::output::stopped;
use std::io;
use tokio::sync::{mpsc, oneshot};

#[cfg(unix)]
async fn next(stream: &mut Option<tokio::signal::unix::Signal>) {
    match stream {
        Some(s) => {
            s.recv().await;
        }
        None => std::future::pending().await,
    }
}

pub(crate) fn subscribe() -> io::Result<mpsc::Receiver<u8>> {
    #[cfg(unix)]
    use tokio::signal::unix::{SignalKind, signal};
    #[cfg(unix)]
    let watch = |kind: SignalKind| {
        (!moepie_core::proc::signal_ignored(kind.as_raw_value() as u8))
            .then(|| signal(kind))
            .transpose()
    };
    #[cfg(unix)]
    let (mut term, mut interrupt, mut hangup) = (
        watch(SignalKind::terminate())?,
        watch(SignalKind::interrupt())?,
        watch(SignalKind::hangup())?,
    );
    #[cfg(windows)]
    use tokio::signal::windows;
    #[cfg(windows)]
    let (mut close, mut interrupt, mut shutdown, mut logoff, mut brk) = (
        windows::ctrl_close()?,
        windows::ctrl_c()?,
        windows::ctrl_shutdown()?,
        windows::ctrl_logoff()?,
        windows::ctrl_break()?,
    );
    let (send, recv) = mpsc::channel(2);
    tokio::spawn(async move {
        for _ in 0..2 {
            #[cfg(unix)]
            let code = tokio::select! {
                _ = next(&mut term) => 143,
                _ = next(&mut interrupt) => 130,
                _ = next(&mut hangup) => 129,
            };
            #[cfg(windows)]
            let code = tokio::select! {
                _ = close.recv() => 143,
                _ = shutdown.recv() => 143,
                _ = logoff.recv() => 143,
                _ = interrupt.recv() => 130,
                _ = brk.recv() => 130,
            };
            if send.send(code).await.is_err() {
                break;
            }
        }
    });
    Ok(recv)
}

pub async fn watch<F: Future<Output = io::Result<()>>>(
    catalog: bool,
    serve: impl FnOnce(oneshot::Receiver<()>) -> F,
) -> io::Result<()> {
    drain(catalog, subscribe()?, serve).await
}

#[doc(hidden)]
pub async fn drain<F: Future<Output = io::Result<()>>>(
    catalog: bool,
    mut signals: mpsc::Receiver<u8>,
    serve: impl FnOnce(oneshot::Receiver<()>) -> F,
) -> io::Result<()> {
    let (send, recv) = oneshot::channel();
    let run = serve(recv);
    tokio::pin!(run);
    let code = tokio::select! { result = &mut run => return result, code = signals.recv() => code.unwrap_or(1) };
    let _ = send.send(());
    tokio::select! {
        result = &mut run => result?,
        Some(code) = signals.recv() => std::process::exit(code.into()),
    }
    if catalog {
        Ok(())
    } else {
        Err(stopped(code, "gateway stopped"))
    }
}
