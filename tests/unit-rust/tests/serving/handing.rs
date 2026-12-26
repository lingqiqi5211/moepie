//! Two servers in one process stand for two processes. The copy of the socket
//! is the same kernel object either way.
use crate::support::*;
use moepie_server::{
    handover::Inherited,
    listen::{Problem, bind},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, pause, resume, sleep};

async fn heir(server: &Running, app: &App) -> (Running, Arc<AtomicBool>) {
    let acked = Arc::new(AtomicBool::new(false));
    let ack = acked.clone();
    let mut options = options();
    options.addresses = vec![server.at];
    options.inherited = Some(Inherited {
        listener: server.handle.share_listener().await.unwrap(),
        ack: Box::new(move || ack.store(true, Ordering::SeqCst)),
    });
    let next = Running::start(app, options);
    assert_eq!(next.at, server.at);
    within(async {
        while !acked.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    (next, acked)
}

#[tokio::test]
async fn a_stream_finishes_on_the_old_gateway_while_the_new_one_answers() {
    let (old, mut streams) = App::new("old");
    let (new, _new_streams) = App::new("new");
    let mut server = Running::start(&old, options());
    let mut client = Client::to(server.at).await;
    client.ask("/stream").await;
    client.until("first").await;
    let stream = streams.recv().await.unwrap();
    let (mut next, _) = heir(&server, &new).await;
    within(server.handle.hand_over()).await;
    server.stop();
    for _ in 0..5 {
        assert_eq!(within(quick(server.at)).await, "new");
    }
    assert_eq!((old.count(), new.count()), (0, 5));
    // Longer than an ordinary stop would have waited.
    sleep(Duration::from_millis(2300)).await;
    assert!(!server.end.is_finished());
    assert_eq!(*server.finished.lock().unwrap(), None);
    stream.send("last".into()).await.unwrap();
    drop(stream);
    within(client.until("last\r\n0\r\n\r\n")).await;
    // The connection was idle for a moment. Its next request is answered here
    // too, and told to go to the new gateway from then on.
    let reply = within(client.get("/")).await;
    assert_eq!((reply.body.as_str(), reply.closes()), ("old", true));
    assert_eq!(within(client.rest()).await, "");
    within(server.ended()).await.unwrap();
    assert_eq!(*server.finished.lock().unwrap(), Some(1));
    next.stop();
    within(next.ended()).await.unwrap();
}

#[tokio::test]
async fn a_connection_made_after_the_handover_waits_for_the_new_gateway() {
    let (old, _old_streams) = App::new("old");
    let (new, _new_streams) = App::new("new");
    let mut server = Running::start(&old, options());
    let listener = server.handle.share_listener().await.unwrap();
    within(server.handle.hand_over()).await;
    assert_eq!(server.handle.address(), None);
    let mut client = within(Client::to(server.at)).await;
    client.ask("/").await;
    let mut options = options();
    options.addresses = vec![server.at];
    options.inherited = Some(Inherited {
        listener,
        ack: Box::new(|| ()),
    });
    let _next = Running::start(&new, options);
    assert_eq!(within(client.reply()).await.body, "new");
    assert_eq!((old.count(), new.count()), (0, 1));
    // Its own end is still for the caller to signal.
    assert!(!server.end.is_finished());
    server.stop();
    within(server.ended()).await.unwrap();
}

#[tokio::test]
async fn connections_taken_before_the_handover_are_answered_after_it() {
    let (old, _streams) = App::new("old");
    let mut server = Running::start(&old, options());
    let mut unread = Client::to(server.at).await;
    let mut kept = Client::to(server.at).await;
    let before = within(kept.get("/")).await;
    assert!(!before.closes());
    let _copy = server.handle.share_listener().await.unwrap();
    within(server.handle.hand_over()).await;
    server.stop();
    sleep(Duration::from_millis(200)).await;
    for client in [&mut unread, &mut kept] {
        let reply = within(client.get("/")).await;
        assert_eq!((reply.body.as_str(), reply.closes()), ("old", true));
        assert_eq!(within(client.rest()).await, "");
    }
    let from = Instant::now();
    within(server.ended()).await.unwrap();
    // The end follows the last answer, not the longest wait.
    assert!(from.elapsed() < Duration::from_secs(1));
    assert_eq!(*server.finished.lock().unwrap(), Some(3));
}

#[tokio::test]
async fn the_waits_after_a_handover_end() {
    for (stuck, least) in [(false, 5), (true, 15 * 60)] {
        let (old, mut streams) = App::new("old");
        let mut server = Running::start(&old, options());
        let mut client = Client::to(server.at).await;
        if stuck {
            client.ask("/stream").await;
            client.until("first").await;
        } else {
            within(client.get("/")).await;
        }
        let _copy = server.handle.share_listener().await.unwrap();
        within(server.handle.hand_over()).await;
        pause();
        let from = Instant::now();
        server.stop();
        server.ended().await.unwrap();
        let took = from.elapsed();
        resume();
        let least = Duration::from_secs(least);
        assert!(
            (least..least + Duration::from_secs(2)).contains(&took),
            "{took:?}"
        );
        assert!(!within(client.rest()).await.contains("0\r\n\r\n"));
        drop(streams.try_recv());
    }
}

#[tokio::test]
async fn a_socket_for_another_address_is_not_served() {
    let (app, _streams) = App::new("a");
    let other = bind(&loopback(), false).unwrap();
    let elsewhere = other.local_addr().unwrap();
    let acked = Arc::new(AtomicBool::new(false));
    let ack = acked.clone();
    let free = free();
    let mut options = options();
    options.addresses = vec![free];
    options.inherited = Some(Inherited {
        listener: other,
        ack: Box::new(move || ack.store(true, Ordering::SeqCst)),
    });
    let mut server = Running::start(&app, options);
    assert_eq!(server.at, free);
    assert_eq!(within(quick(free)).await, "a");
    assert!(within(refused(elsewhere)).await);
    server.stop();
    within(server.ended()).await.unwrap();
    assert!(!acked.load(Ordering::SeqCst));
}

#[tokio::test]
async fn nothing_moves_or_is_shared_after_the_handover() {
    let (app, _streams) = App::new("a");
    let mut server = Running::start(&app, options());
    let _copy = server.handle.share_listener().await.unwrap();
    within(server.handle.hand_over()).await;
    let moved = within(server.handle.relisten(loopback())).await;
    assert_eq!(moved, Err(Problem::Stopping));
    assert!(server.handle.share_listener().await.is_err());
    server.stop();
    within(server.ended()).await.unwrap();
}

#[tokio::test]
async fn a_switch_of_protocols_is_left_alone() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    within(client.get("/")).await;
    within(server.handle.hand_over()).await;
    let reply = within(client.get("/upgrade")).await;
    assert_eq!(reply.status, 101);
    assert!(reply.head.contains("connection: upgrade"), "{}", reply.head);
    assert!(!reply.closes());
}

/// Without passing a socket, where both ask for it.
#[cfg(unix)]
#[tokio::test]
async fn two_gateways_beside_each_other_share_the_port() {
    let (old, _old_streams) = App::new("old");
    let (new, _new_streams) = App::new("new");
    let mut first = options();
    first.beside = true;
    let mut server = Running::start(&old, first);
    let mut kept = Client::to(server.at).await;
    within(kept.get("/")).await;
    assert_eq!(
        bind(&[server.at], false).unwrap_err(),
        Problem::Taken(server.at.port())
    );
    let mut second = options();
    second.addresses = vec![server.at];
    second.beside = true;
    let _next = Running::start(&new, second);
    server.stop();
    sleep(Duration::from_millis(200)).await;
    assert_eq!(within(quick(server.at)).await, "new");
    let reply = within(kept.get("/")).await;
    assert_eq!((reply.body.as_str(), reply.closes()), ("old", true));
    within(server.ended()).await.unwrap();
}
