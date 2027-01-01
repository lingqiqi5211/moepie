use super::*;
use crate::access::oidc::transport::Transport;
use tokio::{net::TcpStream, sync::mpsc, time::advance};

pub(super) const DISCOVERY: &str = "/.well-known/openid-configuration";

fn discovery() -> String {
    json!({"issuer":ISSUER,"jwks_uri":format!("{ISSUER}/keys")}).to_string()
}

async fn finish(mut peer: TcpStream, body: String) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    // Cancellation may close this socket. The client's verified result is the assertion.
    let _ = peer.write_all(format!("{head}{body}").as_bytes()).await;
}

pub(super) async fn respond(rig: &Rig, peer: TcpStream) {
    finish(peer, discovery()).await;
    rig.reply("/keys", 200, json!({"keys":[jwk("one")]}).to_string())
        .await;
}

#[tokio::test]
async fn cancelled_key_read_serves_a_later_request() {
    timeout(Duration::from_secs(5), async {
        let rig = Rig::new().await;
        let token = signed("one");
        let policy = policy();
        let keys = tokio::select! {
            _ = rig.issuers.verify(&token,&policy,&[]) => panic!("missing key request"),
            peer = async {
                rig.reply(DISCOVERY, 200, discovery()).await;
                rig.receive("/keys").await
            } => peer,
        };
        finish(keys, json!({"keys":[jwk("one")]}).to_string()).await;
        let result = rig
            .issuers
            .verify_via(&token, &policy, &[], |_| panic!("second fetch"))
            .await;
        assert_eq!(result.as_ref().map(|v| &v["aud"]), Some(&json!("ci")));
    })
    .await
    .unwrap();
}

struct Pending(mpsc::UnboundedSender<&'static str>);
impl Drop for Pending {
    fn drop(&mut self) {
        let _ = self.0.send("finished");
    }
}

fn tracked() -> (Issuers, mpsc::UnboundedReceiver<&'static str>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let transport = Transport(Box::new(move |url, _, _| {
        assert_eq!(url.path(), DISCOVERY);
        let signal = Pending(tx.clone());
        Box::pin(async move {
            signal.0.send("started").unwrap();
            let result = std::future::pending().await;
            drop(signal);
            result
        })
    }));
    (
        Issuers {
            transport: Arc::new(transport),
            ..Default::default()
        },
        rx,
    )
}

async fn leave(cache: &Issuers, events: &mut mpsc::UnboundedReceiver<&'static str>) {
    let token = signed("one");
    let policy = policy();
    tokio::select! {
        _ = cache.verify(&token, &policy, &[]) => panic!("unexpected response"),
        event = events.recv() => assert_eq!(event, Some("started")),
    }
}

#[tokio::test(start_paused = true)]
async fn last_waiter_leaving_preserves_the_document_deadline() {
    let (cache, mut events) = tracked();
    leave(&cache, &mut events).await;
    let start = Instant::now();
    advance(Duration::from_secs(9)).await;
    assert_eq!(events.try_recv().ok(), None);
    assert_eq!(
        timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap(),
        Some("finished")
    );
    assert_eq!(start.elapsed(), Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_listener_stops_its_unattended_fetch() {
    let (cache, mut events) = tracked();
    leave(&cache, &mut events).await;
    assert_eq!(events.try_recv().ok(), None);
    drop(cache);
    assert_eq!(
        timeout(Duration::from_secs(1), events.recv())
            .await
            .ok()
            .flatten(),
        Some("finished")
    );
    assert_eq!(events.recv().await, None);
}

#[tokio::test]
async fn fresh_key_is_available_while_another_key_loads() {
    timeout(Duration::from_secs(5), async {
        let rig = Rig::new().await;
        let cache = &rig.issuers;
        let p = policy();
        let first = signed("one");
        let other = signed("other");
        let (seed, ()) = tokio::join!(cache.verify(&first, &p, &[]), rig.keys("one"));
        assert!(seed.is_some());
        rig.age(Duration::from_secs(11)).await;
        let refreshing = cache.verify(&other, &p, &[]);
        tokio::pin!(refreshing);
        let peer = tokio::select! {
            _ = &mut refreshing => panic!("no discovery"),
            peer = rig.receive(DISCOVERY) => peer,
        };
        let known = tokio::select! {
            biased;
            result = cache.verify(&first, &p, &[]) => result,
            () = std::future::ready(()) => None,
        };
        assert_eq!(known.as_ref().map(|v| &v["aud"]), Some(&json!("ci")));
        finish(peer, "{}".to_owned()).await;
        assert!(refreshing.await.is_none());
        assert!(cache.verify(&first, &p, &[]).await.is_some());
        assert!(
            cache
                .verify_via(&other, &p, &[], |_| panic!("retry"))
                .await
                .is_none()
        );
    })
    .await
    .unwrap();
}
