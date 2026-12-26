use crate::support::*;
use moepie_server::tls::{Admitted, Files, Problem, Tls, WAITING};
use std::{
    collections::VecDeque,
    fs,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const FIRST: [&str; 2] = [
    include_str!("../../fixtures/tls/first.pem"),
    include_str!("../../fixtures/tls/first.key"),
];
const RENEWED: [&str; 2] = [
    include_str!("../../fixtures/tls/renewed.pem"),
    include_str!("../../fixtures/tls/renewed.key"),
];

struct Pair {
    dir: tempfile::TempDir,
}
impl Pair {
    fn new() -> Self {
        let pair = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        pair.write(FIRST, 0);
        pair
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    /// `later` keeps the time stamps apart on a coarse file system.
    fn write(&self, [cert, key]: [&str; 2], later: u64) {
        for (name, text) in [("cert.pem", cert), ("key.pem", key)] {
            fs::write(self.path(name), text).unwrap();
        }
        let at = SystemTime::now() + Duration::from_secs(later);
        self.stamp([at; 2]);
    }
    fn stamps(&self) -> [SystemTime; 2] {
        ["cert.pem", "key.pem"].map(|name| {
            let meta = fs::metadata(self.path(name)).unwrap();
            meta.modified().unwrap()
        })
    }
    fn stamp(&self, times: [SystemTime; 2]) {
        for (name, at) in ["cert.pem", "key.pem"].into_iter().zip(times) {
            let file = fs::File::options().write(true).open(self.path(name));
            file.unwrap().set_modified(at).unwrap();
        }
    }
    fn files(&self) -> Files {
        let path = |name| self.path(name).to_str().unwrap().to_owned();
        Files::given(&path("cert.pem"), &path("key.pem"))
            .unwrap()
            .unwrap()
    }
    fn load(&self) -> Arc<Tls> {
        Arc::new(Tls::load(self.files()).unwrap())
    }
}
fn trusting(cert: &str) -> reqwest::Client {
    trusting_from(cert, None)
}
fn trusting_from(cert: &str, source: impl Into<Option<IpAddr>>) -> reqwest::Client {
    reqwest::Client::builder()
        .local_address(source)
        .no_proxy()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(cert.as_bytes()).unwrap())
        .pool_max_idle_per_host(0)
        .build()
        .unwrap()
}
async fn fetch(client: &reqwest::Client, url: String) -> reqwest::Result<String> {
    client.get(url).send().await?.text().await
}
fn start(app: &App, tls: &Arc<Tls>) -> Running {
    let mut options = options();
    options.tls = Some(tls.clone());
    Running::start(app, options)
}

#[tokio::test]
async fn this_computer_may_speak_both() {
    let (app, _streams) = App::new("a");
    let pair = Pair::new();
    let mut server = start(&app, &pair.load());
    assert_eq!(within(quick(server.at)).await, "a");
    let client = trusting(FIRST[0]);
    let facts = within(fetch(&client, format!("https://{}/facts", server.at)));
    assert!(facts.await.unwrap().ends_with(" true"));
    let plain = within(Client::to(server.at)).await.get("/facts").await;
    assert!(plain.body.ends_with(" false"));
    server.stop();
    within(server.ended()).await.unwrap();
}

async fn pair_of_streams() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap());
    let (client, taken) = tokio::join!(client, listener.accept());
    (client.unwrap(), taken.unwrap().0)
}

/// Other computers can't be simulated with an address, so say so directly.
async fn from_elsewhere(tls: &Arc<Tls>) -> (TcpStream, tokio::task::JoinHandle<Option<Admitted>>) {
    let (client, stream) = pair_of_streams().await;
    (client, elsewhere(tls, stream))
}
fn elsewhere(tls: &Arc<Tls>, stream: TcpStream) -> tokio::task::JoinHandle<Option<Admitted>> {
    let tls = tls.clone();
    tokio::spawn(async move { tls.admit(stream, false).await })
}

#[tokio::test]
async fn other_computers_get_https_alone() {
    let pair = Pair::new();
    let tls = pair.load();
    let (io, admitted) = from_elsewhere(&tls).await;
    let mut client = Client::on(io);
    client.ask("/").await;
    let reply = within(client.rest()).await;
    assert!(reply.starts_with("HTTP/1.0 400 "), "{reply}");
    assert!(reply.ends_with("Client sent an HTTP request to an HTTPS server.\n"));
    assert!(within(admitted).await.unwrap().is_none());

    // Neither HTTP nor TLS gets no words.
    let (io, admitted) = from_elsewhere(&tls).await;
    let mut client = Client::on(io);
    client.send("\u{1}").await;
    assert_eq!(within(client.rest()).await, "");
    assert!(within(admitted).await.unwrap().is_none());

    // A handshake goes through.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let client = trusting(FIRST[0]);
    let asked = tokio::spawn(async move { fetch(&client, url).await });
    let (stream, _) = within(listener.accept()).await.unwrap();
    let ready = within(tls.admit(stream, false)).await;
    assert!(matches!(ready, Some(Admitted::Secure(_))));
    asked.abort();
}

// Pausing alone still lets Tokio jump to a deadline while waiting for socket
// I/O. A blocking task inhibits that jump. Its real-time watchdog only fails
// the test on a stall, it never serves as evidence that a peer was evicted.
async fn frozen<T>(work: impl Future<Output = T>) -> T {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(20)));
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let result = tokio::select! {
        _ = watchdog => panic!("socket setup stalled"),
        result = work => result,
    };
    assert_eq!(start.elapsed(), Duration::ZERO, "handshake clock advanced");
    tokio::time::resume();
    drop(release);
    result
}

#[tokio::test]
async fn quiet_and_stalled_clients_have_a_deadline() {
    let (app, _streams) = App::new("a");
    let pair = Pair::new();
    let tls = pair.load();
    let server = start(&app, &tls);
    let mut silent = frozen(async {
        let silent = Client::to(server.at).await;
        // It holds up nobody else. Neither request spends its ten seconds.
        assert_eq!(quick(server.at).await, "a");
        let client = trusting(FIRST[0]);
        let url = format!("https://{}/", server.at);
        assert_eq!(fetch(&client, url).await.unwrap(), "a");
        silent
    })
    .await;
    closes_after(&mut silent, 10).await;
    // A handshake that begins and never ends.
    let mut stalled = frozen(async {
        let mut stalled = Client::to(server.at).await;
        stalled.send("\u{16}\u{3}\u{1}").await;
        assert_eq!(quick(server.at).await, "a");
        stalled
    })
    .await;
    closes_after(&mut stalled, 30).await;
    let (io, _admitted) = from_elsewhere(&tls).await;
    closes_after(&mut Client::on(io), 30).await;
}

#[tokio::test]
async fn a_crowd_without_a_handshake_loses_its_oldest() {
    // The other tests of this process hold sockets too. Keep the higher limit
    // for all of them: 1024 is a common default.
    #[cfg(unix)]
    std::mem::forget(moepie_server::serve::raise_file_limit(Some(4096)).unwrap());
    let (app, _streams) = App::new("a");
    let pair = Pair::new();
    let tls = pair.load();
    let server = start(&app, &tls);
    frozen(async {
        let (client, stream) = pair_of_streams().await;
        let mut oldest = Box::pin(tls.admit(stream, true));
        assert!(futures_util::poll!(&mut oldest).is_pending());
        let mut crowd = vec![Client::on(client)];
        // Those that are finished do not count, even after the oldest entered.
        for _ in 0..WAITING + 2 {
            assert_eq!(quick(server.at).await, "a");
        }
        // Nor do those of other computers. They share a listener, as taking a
        // port each can use up the watchdog's time.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut others = Vec::new();
        for _ in 0..=WAITING {
            let (client, taken) = tokio::join!(TcpStream::connect(at), listener.accept());
            others.push((client.unwrap(), elsewhere(&tls, taken.unwrap().0)));
        }
        assert!((&mut others[0].1).await.unwrap().is_none());
        assert!(
            futures_util::poll!(&mut oldest).is_pending(),
            "evicted before the local queue filled"
        );
        // Both crowds at once would come near a limit of 1024 open files.
        drop(others);
        while crowd.len() < WAITING {
            crowd.push(Client::to(server.at).await);
        }
        // One more, which is served all the same, at the expense of the first.
        assert_eq!(quick(server.at).await, "a");
        assert!(
            matches!(
                futures_util::poll!(&mut oldest),
                std::task::Poll::Ready(None)
            ),
            "oldest not evicted"
        );
        assert_eq!(crowd[0].rest().await, "");
        // The others can still speak.
        for i in [1, WAITING / 2, WAITING - 1] {
            assert_eq!(crowd[i].get("/").await.body, "a", "{i}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_busy_source_cannot_evict_another_sources_handshake() {
    frozen(busy_source()).await;
}

async fn busy_source() {
    let pair = Pair::new();
    let tls = pair.load();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut crowd = Vec::new();
    let mut clients = VecDeque::new();
    let mut other = None;
    let mut request = None;
    // Fill every slot, start a real HTTPS handshake from a second IP, then
    // turn over the entire queue before polling that handshake again.
    for i in 0..=2 * WAITING {
        if i == WAITING {
            // Only this one asks for its address, which can be slow.
            let client = trusting_from(FIRST[0], beside(at).ip());
            request = Some(tokio::spawn(async move {
                fetch(&client, format!("https://{at}/")).await
            }));
        } else {
            clients.push_back(TcpStream::connect(at).await.unwrap());
        }
        let (stream, peer) = listener.accept().await.unwrap();
        assert_eq!(peer.ip() != at.ip(), i == WAITING);
        let mut pending = Box::pin(tls.admit(stream, false));
        assert!(futures_util::poll!(&mut pending).is_pending());
        if i == WAITING {
            other = Some(pending);
        } else {
            crowd.push(pending);
        }
        // Finish the evicted one at once, which also frees its socket.
        if let Some(evicted) = i.checked_sub(WAITING) {
            assert!(futures_util::poll!(&mut crowd[evicted]).is_ready());
            clients.pop_front();
        }
    }
    let ready = other.unwrap().await;
    let asked = request.unwrap();
    asked.abort();
    let _ = asked.await;
    assert!(matches!(ready, Some(Admitted::Secure(_))));
    assert!(futures_util::poll!(&mut crowd[WAITING + 1]).is_pending());
}

#[tokio::test]
async fn a_failed_read_is_retried_even_with_the_same_file_stamp() {
    let (app, _streams) = App::new("a");
    let pair = Pair::new();
    let mut server = start(&app, &pair.load());
    let url = || format!("https://{}/", server.at);
    let first = trusting(FIRST[0]);
    let renewed = trusting(RENEWED[0]);
    let bad = "!".repeat(RENEWED[1].len());
    pair.write([RENEWED[0], &bad], 60);
    let stamps = pair.stamps();
    frozen(async {
        assert_eq!(fetch(&first, url()).await.unwrap(), "a");
        pair.write(RENEWED, 60);
        pair.stamp(stamps);
        assert_eq!(fetch(&first, url()).await.unwrap(), "a");
    })
    .await;
    skip(6).await;
    assert_eq!(within(fetch(&renewed, url())).await.unwrap(), "a");
    server.stop();
    within(server.ended()).await.unwrap();
}

// One worker lets a marker queued behind a file read tell us when that read
// would have completed. No sleep or file-system timing is needed.
fn single_worker() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
}

#[test]
fn a_partial_hello_does_not_select_the_certificate() {
    single_worker().block_on(async {
        let pair = Pair::new();
        let tls = pair.load();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let client = trusting(RENEWED[0]);
        let asked = tokio::spawn(async move { fetch(&client, format!("https://{at}/")).await });
        let (mut front, _) = within(listener.accept()).await.unwrap();
        let first = within(front.read_u8()).await.unwrap();
        assert_eq!(first, 0x16);
        let mut relay = TcpStream::connect(at).await.unwrap();
        let (back, _) = listener.accept().await.unwrap();
        relay.write_u8(first).await.unwrap();
        assert_eq!(back.peek(&mut [0]).await.unwrap(), 1);
        let mut handshake = Box::pin(tls.admit(back, false));
        assert!(futures_util::poll!(&mut handshake).is_pending());
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        pair.write(RENEWED, 60);
        let copy =
            tokio::spawn(
                async move { tokio::io::copy_bidirectional(&mut front, &mut relay).await },
            );
        let ready = within(handshake).await;
        copy.abort();
        asked.abort();
        let _ = tokio::join!(copy, asked);
        assert!(matches!(ready, Some(Admitted::Secure(_))));
    });
}

#[test]
fn waiting_for_certificate_io_uses_the_handshake_budget() {
    single_worker().block_on(async {
        let pair = Pair::new();
        let tls = pair.load();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let client = trusting(FIRST[0]);
        let asked = tokio::spawn(async move { fetch(&client, format!("https://{at}/")).await });
        let (stream, _) = within(listener.accept()).await.unwrap();
        let mut hello = [0; 8192];
        within(async {
            loop {
                let n = stream.peek(&mut hello).await.unwrap();
                if n >= 5 && n >= 5 + usize::from(u16::from_be_bytes([hello[3], hello[4]])) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let blocked = tokio::task::spawn_blocking(move || gate.recv());
        let mut handshake = Box::pin(tls.admit(stream, false));
        assert!(futures_util::poll!(&mut handshake).is_pending());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::resume();
        let result = timeout(Duration::from_secs(1), handshake).await;
        drop(release);
        let _ = blocked.await.unwrap();
        asked.abort();
        let _ = asked.await;
        assert!(
            matches!(result, Ok(None)),
            "handshake outlived its deadline"
        );
    });
}

#[tokio::test]
async fn a_renewed_certificate_is_served_without_a_restart() {
    let (app, _streams) = App::new("a");
    let pair = Pair::new();
    let server = start(&app, &pair.load());
    let url = || format!("https://{}/", server.at);
    let (first, renewed) = (trusting(FIRST[0]), trusting(RENEWED[0]));
    assert!(within(fetch(&first, url())).await.is_ok());
    assert!(within(fetch(&renewed, url())).await.is_err());
    // The pair before is put back from a copy, time stamps and all.
    let stamps = pair.stamps();
    pair.write(RENEWED, 30);
    assert!(within(fetch(&renewed, url())).await.is_ok());
    pair.write(FIRST, 0);
    pair.stamp(stamps);
    assert!(within(fetch(&first, url())).await.is_ok());
    // The certificate is there and its key is not yet.
    pair.write([RENEWED[0], FIRST[1]], 60);
    assert!(within(fetch(&first, url())).await.is_ok());
    fs::write(pair.path("key.pem"), "not a key").unwrap();
    assert!(within(fetch(&first, url())).await.is_ok());
    fs::remove_file(pair.path("cert.pem")).unwrap();
    assert!(within(fetch(&first, url())).await.is_ok());
    pair.write(RENEWED, 120);
    assert_eq!(within(fetch(&renewed, url())).await.unwrap(), "a");
    assert!(within(fetch(&first, url())).await.is_err());
}

#[tokio::test]
async fn moving_keeps_tls() {
    let (app, _streams) = App::new("a");
    let pair = Pair::new();
    let server = start(&app, &pair.load());
    let to = free();
    assert_eq!(within(server.handle.relisten(vec![to])).await, Ok(to));
    let client = trusting(FIRST[0]);
    assert_eq!(
        within(fetch(&client, format!("https://{to}/")))
            .await
            .unwrap(),
        "a"
    );
}

#[test]
fn only_a_usable_pair_is_taken() {
    assert!(Files::given("", " ").unwrap().is_none());
    let pair = Pair::new();
    let cert = pair.path("cert.pem");
    let key = pair.path("key.pem");
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    let alone = Files::given(&text(&cert), "").unwrap_err().to_string();
    assert!(
        alone.contains("--tls-key") && alone.contains(&text(&cert)),
        "{alone}"
    );
    let alone = Files::given("", &text(&key)).unwrap_err().to_string();
    assert!(
        alone.contains("--tls-cert") && alone.contains(&text(&key)),
        "{alone}"
    );
    // Paths are kept for another working directory.
    let relative = Files::given(" cert.pem ", "key.pem").unwrap().unwrap();
    let here = std::path::absolute("cert.pem").unwrap();
    assert!(format!("{relative:?}").contains(&format!("{here:?}")));

    let refused = |cert: &Path, key: &Path| {
        let files = Files::given(&text(cert), &text(key)).unwrap().unwrap();
        match Tls::load(files) {
            Err(Problem::Unusable { reason, .. }) => reason,
            _ => panic!("served {cert:?} and {key:?}"),
        }
    };
    assert_eq!(
        refused(&key, &key),
        "no certificate in the certificate file"
    );
    assert_eq!(refused(&cert, &cert), "no usable key in the key file");
    assert!(refused(&pair.path("gone.pem"), &key).ends_with("gone.pem is missing"));
    // Both are valid and don't belong together.
    pair.write([RENEWED[0], FIRST[1]], 0);
    assert!(!refused(&cert, &key).is_empty());
    pair.write(RENEWED, 0);
    assert!(Tls::load(pair.files()).is_ok());
}
