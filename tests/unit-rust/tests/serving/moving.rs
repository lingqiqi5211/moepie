use crate::support::*;
use moepie_server::listen::{Problem, bind};
use std::{io::ErrorKind, net::SocketAddr};

#[tokio::test]
async fn another_port_is_served_before_the_old_one_is_let_go() {
    let (app, mut streams) = App::new("a");
    let mut server = Running::start(&app, options());
    let mut client = Client::to(server.at).await;
    client.ask("/stream").await;
    client.until("first").await;
    let to = free();
    assert_eq!(within(server.handle.relisten(vec![to])).await, Ok(to));
    assert_eq!(server.handle.address(), Some(to));
    assert_eq!(within(quick(to)).await, "a");
    assert!(within(refused(server.at)).await);
    // The request in flight ends where it began.
    let stream = streams.recv().await.unwrap();
    stream.send("last".into()).await.unwrap();
    within(client.until("last")).await;
    drop(stream);
    within(client.until("0\r\n\r\n")).await;
    // Its connection goes on, too: only the listener has moved.
    assert_eq!(within(client.get("/")).await.body, "a");
    server.stop();
    within(server.ended()).await.unwrap();
}

#[tokio::test]
async fn a_port_in_use_leaves_the_gateway_where_it_was() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let other = bind(&loopback(), false).unwrap();
    let to = other.local_addr().unwrap();
    // While a copy of the old socket lives, it could not be opened again.
    let _copy = server.handle.share_listener().await.unwrap();
    let problem = within(server.handle.relisten(vec![to])).await.unwrap_err();
    assert_eq!(problem, Problem::Taken(to.port()));
    assert_eq!(
        problem.to_string(),
        format!(
            "port {} is in use by another program, pick another one",
            to.port()
        )
    );
    assert_eq!(std::io::Error::from(problem).kind(), ErrorKind::AddrInUse);
    assert_eq!(server.handle.address(), Some(server.at));
    assert_eq!(within(quick(server.at)).await, "a");
}

#[tokio::test]
async fn the_same_place_is_not_reopened() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    // A connection still waiting to be accepted would be lost.
    let at = server.at;
    let _copy = server.handle.share_listener().await.unwrap();
    assert_eq!(within(server.handle.relisten(vec![at])).await, Ok(at));
    assert_eq!(within(quick(at)).await, "a");
}

#[tokio::test]
async fn another_address_on_the_same_port_replaces_the_old_one() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let mut kept = Client::to(server.at).await;
    assert_eq!(within(kept.get("/")).await.body, "a");
    let to = SocketAddr::new("127.0.0.2".parse().unwrap(), server.at.port());
    assert_eq!(within(server.handle.relisten(vec![to])).await, Ok(to));
    assert_eq!(within(quick(to)).await, "a");
    assert!(within(refused(server.at)).await);
    assert_eq!(within(kept.get("/")).await.body, "a");
}

#[tokio::test]
async fn an_address_that_cannot_be_had_puts_the_old_one_back() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let to = SocketAddr::new("127.0.0.2".parse().unwrap(), server.at.port());
    let other = bind(&[to], false).unwrap();
    let moved = within(server.handle.relisten(vec![to])).await;
    assert_eq!(moved, Err(Problem::Taken(to.port())));
    assert_eq!(server.handle.address(), Some(server.at));
    assert_eq!(within(quick(server.at)).await, "a");
    // Once it is free the same request succeeds.
    drop(other);
    assert_eq!(within(server.handle.relisten(vec![to])).await, Ok(to));
    assert_eq!(within(quick(to)).await, "a");
}

/// Another process may take the old address in between. Then nothing listens,
/// and the server ends with the reason instead of running on unreachable.
#[cfg(unix)]
#[tokio::test]
async fn losing_both_addresses_ends_the_server() {
    use moepie_server::handover::Inherited;
    let (app, _streams) = App::new("a");
    let ours = bind(&loopback(), true).unwrap();
    let at = ours.local_addr().unwrap();
    let _squatter = bind(&[at], true).unwrap();
    let mut options = options();
    options.addresses = vec![at];
    options.inherited = Some(Inherited {
        listener: ours,
        ack: Box::new(|| ()),
    });
    let mut server = Running::start(&app, options);
    let to = SocketAddr::new("127.0.0.2".parse().unwrap(), at.port());
    let _other = bind(&[to], false).unwrap();
    let problem = within(server.handle.relisten(vec![to])).await.unwrap_err();
    assert_eq!(problem, Problem::Lost(Box::new(Problem::Taken(at.port()))));
    assert_eq!(server.handle.address(), None);
    let error = within(server.ended()).await.unwrap_err();
    assert!(
        error.to_string().contains("could not be taken back"),
        "{error}"
    );
    assert_eq!(*server.finished.lock().unwrap(), Some(0));
}

#[tokio::test]
async fn a_caller_that_goes_away_does_not_stop_the_move_halfway() {
    let (app, _streams) = App::new("a");
    let server = Running::start(&app, options());
    let to = SocketAddr::new("127.0.0.2".parse().unwrap(), server.at.port());
    let handle = server.handle.clone();
    let mut asked = Box::pin(async move { handle.relisten(vec![to]).await });
    assert!(futures_util::poll!(asked.as_mut()).is_pending());
    drop(asked);
    let handle = server.handle.clone();
    within(async {
        while handle.address() != Some(to) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(within(quick(to)).await, "a");
}
