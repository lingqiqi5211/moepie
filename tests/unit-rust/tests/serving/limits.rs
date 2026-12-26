//! How long a connection may stay quiet, on a clock that skips ahead.
use crate::support::*;

#[tokio::test]
async fn headers_have_half_a_minute() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut silent = Client::to(server.at).await;
    let mut slow = Client::to(server.at).await;
    slow.send("GET / HTTP/1.1\r\n").await;
    // Both have been taken by now.
    within(quick(server.at)).await;
    closes_after(&mut silent, 30).await;
    within(slow.rest()).await;
    assert_eq!(app.count(), 1);
}

#[tokio::test]
async fn a_kept_connection_may_rest_for_five_minutes() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    within(client.get("/")).await;
    skip(280).await;
    assert_eq!(within(client.get("/")).await.body, "a");
    closes_after(&mut client, 300).await;
}

#[tokio::test]
async fn the_next_request_has_half_a_minute_once_it_begins() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    within(client.get("/")).await;
    client.send("GET / HTTP/1.1\r\n").await;
    within(quick(server.at)).await;
    closes_after(&mut client, 30).await;
}

#[tokio::test]
async fn a_reply_has_no_limit_of_its_own() {
    let (app, mut streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    client.ask("/stream").await;
    client.until("first").await;
    let stream = streams.recv().await.unwrap();
    skip(3600).await;
    stream.send("last".into()).await.unwrap();
    drop(stream);
    within(client.until("last\r\n0\r\n\r\n")).await;
    // The five minutes start with its end.
    closes_after(&mut client, 300).await;
}

#[tokio::test]
async fn every_request_carries_its_sockets_facts() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    let peer = client.io.local_addr().unwrap();
    client
        .send("GET /facts HTTP/1.1\r\nHost: example.com\r\nX-Forwarded-For: 192.0.2.1\r\n\r\n")
        .await;
    let reply = within(client.reply()).await;
    assert_eq!(reply.body, format!("{peer} {} false", server.at));
}

#[tokio::test]
async fn a_slow_client_gets_the_whole_of_a_large_reply() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    client.ask("/large").await;
    client.until("\r\n\r\n").await;
    // The reply is one piece and has left the handler. Minutes pass while
    // the client takes a part of it now and then.
    for _ in 0..4 {
        skip(200).await;
        within(client.take(LARGE / 4)).await;
    }
}

#[test]
fn this_computer_is_loopback_or_its_own_address() {
    use moepie_server::serve::from_here;
    for (peer, local, want) in [
        ("127.0.0.1", "127.0.0.1", true),
        ("127.0.0.9", "127.0.0.1", true),
        ("::1", "::1", true),
        ("192.168.1.5", "192.168.1.5", true),
        ("::ffff:127.0.0.9", "127.0.0.1", true),
        ("192.168.1.5", "::ffff:192.168.1.5", true),
        ("::ffff:192.168.1.5", "192.168.1.5", true),
        ("192.168.1.6", "192.168.1.5", false),
    ] {
        let here = from_here(peer.parse().unwrap(), local.parse().unwrap());
        assert_eq!(here, want, "{peer} {local}");
    }
}

/// A socket on every interface reports IPv4 clients in IPv6 notation. Windows
/// has no such socket on loopback alone.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn ipv4_clients_of_an_ipv6_socket_keep_their_address() {
    let (app, _streams) = App::new("a");
    let mut options = options();
    options.addresses = vec!["[::ffff:127.0.0.1]:0".parse().unwrap()];
    let server = Running::start(&app, options);
    let at = std::net::SocketAddr::from(([127, 0, 0, 1], server.at.port()));
    let mut client = Client::to(at).await;
    let peer = client.io.local_addr().unwrap();
    let reply = within(client.get("/facts")).await;
    assert_eq!(reply.body, format!("{peer} {at} false"));
}
