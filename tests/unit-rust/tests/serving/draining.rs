use crate::support::*;
use std::time::Duration;
use tokio::time::{Instant, pause, resume};

#[tokio::test]
async fn an_ordinary_stop_finishes_a_reply_and_then_saves() {
    let (app, mut streams) = App::new("a");
    let mut server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    client.ask("/stream").await;
    client.until("first").await;
    let stream = streams.recv().await.unwrap();
    server.stop();
    within(async {
        while server.handle.address().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    // Not saved while a request is still going.
    assert_eq!(*server.finished.lock().unwrap(), None);
    assert!(!server.end.is_finished());
    stream.send("last".into()).await.unwrap();
    drop(stream);
    assert!(within(client.rest()).await.ends_with("last\r\n0\r\n\r\n"));
    within(server.ended()).await.unwrap();
    assert_eq!(*server.finished.lock().unwrap(), Some(0));
    assert!(within(refused(server.at)).await);
}

#[tokio::test]
async fn idle_and_silent_connections_do_not_hold_up_an_ordinary_stop() {
    let (app, _streams) = App::new("a");
    let mut server = Running::start(&app, options());
    let mut silent = Client::to(server.at).await;
    let mut idle = Client::to(server.at).await;
    assert!(!within(idle.get("/")).await.closes());
    let from = Instant::now();
    server.stop();
    within(server.ended()).await.unwrap();
    assert!(
        from.elapsed() < Duration::from_secs(1),
        "{:?}",
        from.elapsed()
    );
    assert_eq!(within(silent.rest()).await, "");
    assert_eq!(within(idle.rest()).await, "");
}

#[tokio::test]
async fn an_ordinary_stop_waits_two_seconds_at_most() {
    let (app, mut streams) = App::new("a");
    let mut server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    client.ask("/stream").await;
    client.until("first").await;
    let stream = streams.recv().await.unwrap();
    pause();
    let from = Instant::now();
    server.stop();
    server.ended().await.unwrap();
    let took = from.elapsed();
    resume();
    assert!(
        (Duration::from_secs(2)..Duration::from_millis(2500)).contains(&took),
        "{took:?}"
    );
    // The handler is gone, and what it read from upstream with it.
    assert!(stream.is_closed());
    assert_eq!(*server.finished.lock().unwrap(), Some(0));
    assert!(!within(client.rest()).await.contains("0\r\n\r\n"));
}

#[tokio::test]
async fn a_request_that_has_begun_to_arrive_is_answered_during_a_stop() {
    let (app, _streams) = App::new("a");
    let mut server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    client.send("GET / HTTP/1.1\r\n").await;
    // The other connection's answer shows that the first bytes were read.
    assert_eq!(within(quick(server.at)).await, "a");
    server.stop();
    within(async {
        while server.handle.address().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    client.send("Host: localhost\r\n\r\n").await;
    let reply = within(client.reply()).await;
    assert_eq!((reply.status, reply.closes()), (200, true));
    within(server.ended()).await.unwrap();
    assert_eq!(app.count(), 2);
}

#[tokio::test]
async fn a_failed_save_is_reported() {
    use moepie_server::serve::Server;
    let (app, _streams) = App::new("a");
    let server = Server::open(app.router(), options()).unwrap();
    let saved = async { Err(std::io::Error::other("disk full")) };
    let error = within(server.run(async {}, saved)).await.unwrap_err();
    assert_eq!(error.to_string(), "disk full");
}
