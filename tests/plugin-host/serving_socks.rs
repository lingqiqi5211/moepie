//! The SOCKS peers terminate every connection locally. Neither resolves a name.
use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
};

async fn field(socket: &mut TcpStream) -> Vec<u8> {
    let mut bytes = vec![0; usize::from(socket.read_u8().await.unwrap())];
    socket.read_exact(&mut bytes).await.unwrap();
    bytes
}

async fn accept(socket: &mut TcpStream, name: &str) -> u16 {
    assert_eq!(socket.read_u8().await.unwrap(), 5);
    assert!(field(socket).await.contains(&2));
    socket.write_all(&[5, 2]).await.unwrap();
    assert_eq!(socket.read_u8().await.unwrap(), 1);
    assert_eq!(field(socket).await, name.as_bytes());
    assert!(field(socket).await == b"fixture:only");
    socket.write_all(&[1, 0]).await.unwrap();
    let mut header = [0; 4];
    socket.read_exact(&mut header).await.unwrap();
    assert_eq!(header, [5, 1, 0, 3]);
    assert_eq!(field(socket).await, b"vendor.invalid");
    let port = socket.read_u16().await.unwrap();
    socket
        .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
        .await
        .unwrap();
    port
}

async fn request_head(socket: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    while !raw.ends_with(b"\r\n\r\n") {
        assert!(raw.len() < 8192);
        raw.push(socket.read_u8().await.unwrap());
    }
    let head = String::from_utf8(raw).unwrap().to_ascii_lowercase();
    assert!(!head.contains("proxy-") && !head.contains("fixture:only"));
    assert!(head.contains("\r\nhost: vendor.invalid:8080\r\n"));
    head
}

async fn chat_body(socket: &mut TcpStream, head: &str) -> Value {
    assert!(head.starts_with("post /chat/completions http/1.1\r\n"));
    let n = head
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!(n < 8192);
    let mut bytes = vec![0; n];
    socket.read_exact(&mut bytes).await.unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(request["messages"][0]["content"], "test");
    request
}

async fn http(socket: &mut TcpStream, name: &str) {
    let head = request_head(socket).await;
    let body = if head.starts_with("get /list?q=1 http/1.1\r\n") {
        name.to_owned()
    } else {
        chat_body(socket, &head).await;
        json!({"id":"response","object":"chat.completion","created":1,"model":name,
            "choices":[{"index":0,"message":{"role":"assistant","content":name},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}).to_string()
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(reply.as_bytes()).await.unwrap();
}

struct Peer {
    proxy: String,
    stop: watch::Sender<bool>,
    job: JoinHandle<usize>,
}

impl Peer {
    async fn start(scheme: &str, name: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        assert!(!matches!(address.port(), 3425 | 3430));
        let proxy = format!("{scheme}://{name}:fixture%3Aonly@{address}");
        let (stop, mut end) = watch::channel(false);
        let job = tokio::spawn(async move {
            let mut hellos = 0;
            loop {
                let (mut socket, peer) = tokio::select! {
                    _ = end.changed() => return hellos,
                    result = listener.accept() => result.unwrap(),
                };
                assert!(peer.ip().is_loopback());
                timeout(Duration::from_secs(5), async {
                    match accept(&mut socket, name).await {
                        443 => {
                            // TLS ClientHello through CONNECT. Drop before any certificate exchange.
                            assert_eq!(socket.read_u8().await.unwrap(), 22);
                            hellos += 1;
                        }
                        8080 => http(&mut socket, name).await,
                        _ => panic!("unexpected SOCKS destination"),
                    }
                })
                .await
                .unwrap();
            }
        });
        Self { proxy, stop, job }
    }
    async fn close(self) {
        let _ = self.stop.send(true);
        assert!(self.job.await.unwrap() > 0, "missing TLS through CONNECT");
    }
}

#[tokio::test]
async fn live_bun_routes_socks_by_seat_for_plain_http_and_connect() {
    let sandbox = TestSandbox::new();
    let account = Peer::start("socks5", "account").await;
    let global = Peer::start("socks5h", "global").await;
    fs::write(
        sandbox.path("fixture.ts"),
        r#"
        const baseURL = 'http://vendor.invalid:8080';
        async function checkChildCallback() {
          const child = Bun.spawn([process.execPath, '--no-install', '--no-env-file', '-e', `
            const { HTTP_PROXY, HTTPS_PROXY, MAGPIE_ADDR } = process.env;
            if (!HTTP_PROXY || HTTP_PROXY !== HTTPS_PROXY || !MAGPIE_ADDR) process.exit(2);
            const reply = await fetch('http://' + MAGPIE_ADDR + '/api/hello', { signal: AbortSignal.timeout(4000) });
            if (reply.status !== 200) process.exit(3);
            await reply.arrayBuffer();
          `], { stdout:'ignore', stderr:'ignore' });
          if (await child.exited !== 0) throw Error('local callback failed');
        }
        export default () => ({
          provider: { id:'example-local', async models() {
            await checkChildCallback();
            const name = await fetch(baseURL + '/list?q=1').then(r => r.text());
            await fetch('https://vendor.invalid/tls').catch(() => {});
            return { [name]: {} };
          } },
          auth: { provider:'example-local', methods:[{type:'oauth', async authorize() {
            const via = () => fetch(baseURL + '/list?q=1').then(r => r.text());
            if (await via() !== 'global') throw Error('wrong authorization route');
            return {method:'auto', async callback() {
              if (await via() !== 'global') throw Error('wrong callback route');
              return {type:'success', accountId:'new', refresh:'synthetic-new'};
            }};
          }}], loader(){return {baseURL};} },
        });
    "#,
    )
    .unwrap();
    install(&sandbox, 1, false);
    fs::write(
        sandbox.path("plugin-auth.json"),
        json!({
            "example-local":{"type":"api","accountId":"alpha","key":"synthetic-alpha"},
            "example-local#beta":{"type":"api","accountId":"beta","key":"synthetic-beta"}
        })
        .to_string(),
    )
    .unwrap();
    Inputs::initialize(
        sandbox.home(),
        GatewaySettings {
            proxy: global.proxy.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut channel = ProviderSettings::new("example-local");
    channel.account_only = true;
    channel.accounts = serde_json::from_value(json!({
        "accountProxies": {"alpha":account.proxy}, "accountProxySources":{"beta":"global"}
    }))
    .unwrap();
    ProviderFile::open(&sandbox.path("v2/providers.json"))
        .unwrap()
        .insert(channel)
        .unwrap();
    let keys = KeyStore::create(&sandbox.path("v2").join(access::FILE_NAME)).unwrap();
    let key = keys.add("client", NewKey::Generated).unwrap();
    let service = Service::open(&sandbox, key.secret().to_owned()).await;
    for name in ["account", "global"] {
        wait_for_fixture_model(&service, name).await;
        let reply = service.ask(name).await;
        assert_eq!(reply.status(), 200);
        let body: Value = reply.json().await.unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], name);
    }
    let mut login = service
        .runtime
        .plugin_login(
            PluginLoginTarget::New("example-local".into()),
            &provider_revision(&service),
            0,
        )
        .await
        .unwrap();
    login.authorize(Default::default()).await.unwrap();
    login.callback(None).await.unwrap();
    login.cancel().await.unwrap();
    service.close().await;
    account.close().await;
    global.close().await;
}

async fn start_routed(sandbox: &TestSandbox, listener: &TcpListener) -> Service {
    fs::write(
        sandbox.path("fixture.ts"),
        r#"
        const baseURL = 'http://vendor.invalid:8080';
        export default (_, opts) => ({
          provider: {id:'example-local', models(){return {[`live-${opts.version}`]:{}};}},
          auth: {provider:'example-local', loader(){return {baseURL};},
            methods:[{type:'oauth', async authorize() {
              const reply = await fetch(baseURL + '/authorize');
              if (reply.status !== 502 || await reply.text() !== 'vendor') throw Error('not a vendor reply');
              return {method:'auto', async callback(){return {type:'failed'};}};
            }}]},
        });
    "#,
    )
    .unwrap();
    install(sandbox, 1, false);
    fs::write(
        sandbox.path("plugin-auth.json"),
        json!({"example-local":{"type":"api","accountId":"alpha","key":"synthetic-alpha"}})
            .to_string(),
    )
    .unwrap();
    let token = Service::initialize(sandbox);
    let file = GatewayFile::open(sandbox.home()).unwrap();
    let original = file.snapshot();
    let mut settings = original.settings.clone();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    settings.proxy = format!("socks5h://peer:fixture%3Aonly@{address}");
    file.replace(&original.revision(), settings).unwrap();
    let service = Service::open(sandbox, token).await;
    wait_for_fixture_model(&service, "live-1").await;
    service
}

async fn incoming(listener: &TcpListener) -> TcpStream {
    let (mut socket, remote) = listener.accept().await.unwrap();
    assert!(remote.ip().is_loopback());
    assert_eq!(accept(&mut socket, "peer").await, 8080);
    socket
}

#[tokio::test]
async fn failed_socks_handshake_is_a_proxy_error_but_a_vendor_502_is_a_reply() {
    let sandbox = TestSandbox::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = start_routed(&sandbox, &listener).await;
    for refused in [true, false] {
        let mut login = service
            .runtime
            .plugin_login(
                PluginLoginTarget::New("example-local".into()),
                &provider_revision(&service),
                0,
            )
            .await
            .unwrap();
        let peer = async {
            if refused {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert_eq!(socket.read_u8().await.unwrap(), 5);
                assert!(field(&mut socket).await.contains(&2));
                socket.write_all(&[5, 255]).await.unwrap();
            } else {
                let mut socket = incoming(&listener).await;
                assert!(
                    request_head(&mut socket)
                        .await
                        .starts_with("get /authorize ")
                );
                socket
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 6\r\n\r\nvendor")
                    .await
                    .unwrap();
            }
        };
        let result = timeout(Duration::from_secs(10), async {
            tokio::join!(login.authorize(Default::default()), peer).0
        })
        .await
        .unwrap();
        if refused {
            assert_eq!(result.err(), Some(moepie_core::logins::Error::Proxy));
        } else {
            result.unwrap();
        }
        login.cancel().await.unwrap();
    }
    service.close().await;
}

#[tokio::test]
async fn admitted_stream_finishes_through_the_retiring_socks_relay() {
    let sandbox = TestSandbox::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = start_routed(&sandbox, &listener).await;
    let first = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"before\"},\"finish_reason\":null}]}\n\n";
    let last = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"after\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let peer = async {
        let mut socket = incoming(&listener).await;
        let head = request_head(&mut socket).await;
        let body = chat_body(&mut socket, &head).await;
        assert_eq!(body["model"], "live-1");
        assert_eq!(body["stream"], true);
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
            first.len() + last.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
        socket.write_all(first).await.unwrap();
        socket
    };
    let (reply, mut socket) = timeout(Duration::from_secs(10), async {
        tokio::join!(service.post("live-1", true).send(), peer)
    })
    .await
    .unwrap();
    let mut stream = reply.unwrap();
    assert_eq!(stream.status(), 200);
    let start = stream.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&start).contains("before"));
    install(&sandbox, 2, false);
    wait_for_fixture_model(&service, "live-2").await;
    socket.write_all(last).await.unwrap();
    let tail = stream.text().await.unwrap();
    assert!(tail.contains("after") && tail.contains("[DONE]"));
    service.close().await;
}

async fn relay_socket(service: &Service, version: usize) -> TcpStream {
    let prefix = format!("example-local/relay-{version}-");
    let mut last = Vec::new();
    timeout(Duration::from_secs(15), async {
        loop {
            let rows = service.list("models", &service.token).await;
            last = rows
                .iter()
                .filter_map(|row| row["id"].as_str()?.strip_prefix("example-local/relay-"))
                .map(str::to_owned)
                .collect();
            if let Some(port) = rows
                .iter()
                .find_map(|row| row["id"].as_str()?.strip_prefix(&prefix))
            {
                let port: u16 = port.parse().unwrap();
                assert!(!matches!(port, 0 | 3425 | 3430));
                return TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
                    .await
                    .unwrap();
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("relay {version} not published, last relay IDs: {last:?}"))
}

async fn assert_retired(mut socket: TcpStream, stage: &str) {
    let address = socket.peer_addr().unwrap();
    let result = timeout(Duration::from_secs(5), socket.read_u8())
        .await
        .unwrap_or_else(|_| panic!("relay {address} kept an idle client open after {stage}"));
    assert!(
        matches!(result, Err(e) if matches!(e.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted))
    );
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn retired_socks_listener_and_idle_clients_close_even_with_a_pinned_frame() {
    let sandbox = TestSandbox::new();
    // Read just the temporary port inside the test host. No real fetch, no
    // credentials in the model listing, and no proxy-side connection needed.
    fs::write(sandbox.path("fixture.ts"), r#"
        import {pathToFileURL} from 'node:url';
        // Use the host's spelling of the path. A differently cased Windows
        // temp directory can give a relative import its own routing scope.
        const {routedFetch} = await import(new URL('./route.ts', pathToFileURL(Bun.main)).href);
        const port = routedFetch((_url, opts) => Promise.resolve(new Response(new URL(opts.proxy).port)));
        export default (_ctx, opts) => ({
          provider:{id:'example-local', async models() {
            const p = await port('https://vendor.invalid/').then(r => r.text());
            return {[`relay-${opts.version}-${p}`]:{}};
          }}, auth:{provider:'example-local',methods:[{type:'api'}]},
        });
    "#).unwrap();
    install(&sandbox, 1, false);
    fs::write(
        sandbox.path("plugin-auth.json"),
        json!({
            "example-local":{"type":"api","accountId":"alpha","key":"synthetic-alpha"}
        })
        .to_string(),
    )
    .unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let key = Service::initialize(&sandbox);
    let settings = moepie_core::gateway_settings::GatewayFile::open(sandbox.home()).unwrap();
    let original = settings.snapshot();
    let mut changed = original.settings.clone();
    changed.proxy = format!("socks5://{}", upstream.local_addr().unwrap());
    settings.replace(&original.revision(), changed).unwrap();
    let service = Service::open(&sandbox, key).await;
    let first = relay_socket(&service, 1).await;
    let pinned = service.runtime.pin();
    install(&sandbox, 2, false);
    let next = relay_socket(&service, 2).await;
    assert_retired(first, "replacement").await;
    let current = service.runtime.pin();
    service.close().await;
    assert_retired(next, "shutdown").await;
    assert!(futures_util::poll!(Box::pin(upstream.accept())).is_pending());
    drop((pinned, current));
}
