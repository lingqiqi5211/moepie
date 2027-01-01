use super::*;
use crate::access::oidc::pattern;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use ring::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

const ISSUER: &str = "https://fixture.invalid";
fn policy() -> Vec<Policy> {
    vec![Policy {
        parent: "parent".into(),
        issuer: ISSUER.into(),
        audience: "ci".into(),
        lifetime: Duration::from_secs(300),
        claims: [("repo".into(), pattern::compile("org/*").unwrap())].into(),
    }]
}
fn signed(kid: &str) -> String {
    let fixture = include_str!("../fixtures/vertex/sample.pem");
    let encoded: String = fixture.lines().filter(|s| !s.starts_with('-')).collect();
    let key = RsaKeyPair::from_pkcs8(&STANDARD.decode(encoded).unwrap()).unwrap();
    let header = URL.encode(json!({"alg":"RS256","kid":kid}).to_string());
    let claims =
        URL.encode(json!({"iss":ISSUER,"aud":"ci","repo":"org/app","exp":1800000000}).to_string());
    let input = format!("{header}.{claims}");
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut sig,
    )
    .unwrap();
    format!("{input}.{}", URL.encode(sig))
}
fn jwk(kid: &str) -> Value {
    // Fixture is the PKCS#1 RSAPublicKey with a 2048-bit positive modulus.
    let public = include_bytes!("../fixtures/vertex/public.der");
    json!({"kid":kid,"kty":"RSA","use":"sig","n":URL.encode(&public[9..265]),"e":"AQAB"})
}
#[test]
fn signature_and_key_contract() {
    let key = SigningKey::parse(&jwk("one")).unwrap();
    let jwt = signed("one");
    let token = Token::parse(&jwt).unwrap();
    assert_eq!(token.kid(), "one");
    assert_eq!(token.verify(&key).unwrap()["repo"], "org/app");
    let (h, rest) = jwt.split_once('.').unwrap();
    let (_, sig) = rest.split_once('.').unwrap();
    let different = URL.encode(json!({"iss":ISSUER,"repo":"other"}).to_string());
    let changed = format!("{h}.{different}.{sig}");
    assert!(Token::parse(&changed).unwrap().verify(&key).is_none());
    for bad in ["none", "rs256", "HS256", "RS512"] {
        let header = URL.encode(json!({"alg":bad,"kid":"one"}).to_string());
        assert!(Token::parse(&format!("{header}.{rest}")).is_none());
    }
    for (field, value) in [
        ("use", "enc"),
        ("kty", "EC"),
        ("e", "Ag"),
        ("e", ""),
        ("e", "AQAAAAA"),
        ("n", "AQAB"),
    ] {
        let mut k = jwk("one");
        k[field] = json!(value);
        assert!(SigningKey::parse(&k).is_none(), "{field}");
    }
}
#[test]
fn read_config_and_claim_patterns() {
    let data = policy();
    assert!(data[0].claims["repo"].is_match("org/demo"));
    assert!(!data[0].claims["repo"].is_match("org/demo/nested"));
    let glob = pattern::compile(r"refs/[a-z]?/[^x]\*").unwrap();
    assert!(glob.is_match("refs/a文/q*"));
    for miss in ["refs/a//q*", "refs/a文/x*", "refs/a文/q*.", "refs/A文/q*"] {
        assert!(!glob.is_match(miss));
    }
}
#[test]
fn fix3_classes_match_path_separators() {
    for (pattern, path) in [("refs/heads/[^x]*", "refs/heads//main"), ("a[.-0]b", "a/b")] {
        assert!(pattern::compile(pattern).unwrap().is_match(path));
    }
}

#[tokio::test]
async fn fix3_rejects_cross_origin_hosts_before_proxy_selection() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let own = ["8.8.4.4".parse().unwrap()];
    let access = Access {
        issuer: "https://gitlab.local".parse().unwrap(),
        own: &own,
        proxy: &|_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Box::pin(std::future::ready(Err(crate::access::oidc::Error::Issuer)))
        },
    };
    let transport = crate::access::oidc::transport::Transport::default();
    for host in [
        "localhost.",
        "sub.localhost.",
        "gitlab.local:9443",
        "admin",
        "admin.",
        "lan.local.",
        "0.0.0.0",
        "[::]",
        "[64:ff9b::7f00:1]",
        "[2002:7f00:1::]",
        "8.8.4.4",
        "127.0.0.1",
    ] {
        let uri = format!("https://{host}/keys");
        assert!(transport.get(&uri, &access).await.is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 0, "{uri}");
    }
    for host in ["gitlab.local", "elsewhere.invalid", "198.18.1.1"] {
        let uri = format!("https://{host}/keys");
        assert!(transport.get(&uri, &access).await.is_none());
        assert_eq!(calls.swap(0, Ordering::Relaxed), 1, "{uri}");
    }
}

fn direct<'a>() -> Access<'a> {
    Access {
        issuer: ISSUER.parse().unwrap(),
        own: &[],
        proxy: &|_| Box::pin(std::future::ready(Ok(None))),
    }
}
#[test]
fn oidc_policy_75_origin_boundaries() {
    let private = ["10.0.0.2:443".parse().unwrap()];
    for host in ["gitlab", "gitlab.local", "internal.example", "[::1]"] {
        let access = Access {
            issuer: format!("https://{host}/base").parse().unwrap(),
            ..direct()
        };
        let url = |path: &str| access.issuer.join(path).unwrap();
        assert!(access.permits(&url("/keys"), &private));
        assert!(access.permits(&url(&format!("https://{host}:443/next")), &private));
        assert!(!access.permits(&url(&format!("https://{host}:8443/next")), &private));
        assert!(!access.permits(&url("https://other.invalid/keys"), &private));
        assert!(!access.permits(&url("/keys"), &[]));
    }
    let own = ["192.168.1.1".parse().unwrap()];
    let access = Access {
        own: &own,
        ..direct()
    };
    let other = "https://elsewhere.invalid/keys".parse().unwrap();
    assert!(access.permits(&other, &["198.18.0.1:443".parse().unwrap()]));
    assert!(!access.permits(&other, &private));
}
#[test]
fn oidc_policy_75_fake_ip() {
    use crate::access::oidc::transport::safe_answers;
    let own = ["10.0.0.2".parse().unwrap()];
    for ip in ["198.18.0.0:443", "198.19.255.255:443"] {
        assert!(safe_answers(&[ip.parse().unwrap()], &own));
    }
}
#[tokio::test]
async fn oidc_policy_75_local_issuer_before_enumeration() {
    let issuer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = issuer.local_addr().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    let mut policies = policy();
    policies[0].issuer = format!("https://{at}");
    let head = URL.encode(r#"{"alg":"RS256"}"#);
    let claims = URL.encode(json!({"iss":policies[0].issuer}).to_string());
    let token = format!("{head}.{claims}.AA");
    let cache = Issuers::default();
    let request = cache.verify(&token, &policies, &[]);
    let check = async {
        let (mut tls, _) = issuer.accept().await.unwrap();
        assert_eq!(tls.read_u8().await.unwrap(), 22);
    };
    timeout(Duration::from_secs(5), async {
        let (answer, ()) = tokio::join!(request, check);
        assert!(answer.is_none());
    })
    .await
    .expect("no TLS connection to configured issuer");
}
#[test]
fn address_policy() {
    use crate::access::oidc::transport::{external, safe_answers};
    let own = ["8.8.4.4".parse().unwrap()];
    let public = "1.1.1.1:443".parse().unwrap();
    assert!(safe_answers(&[public], &own));
    assert!(!safe_answers(&[public], &[]));
    assert!(!safe_answers(&[], &own));
    assert!(external("2606:4700:4700::1111".parse().unwrap(), &own));
    for raw in [
        "0.0.0.0",
        "0.1.2.3",
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.100.100.200",
        "8.8.4.4",
        "::ffff:8.8.4.4",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::1",
        "::",
        "fc00::1",
        "fe80::1",
        "2002:7f00:1::",
        "64:ff9b::a00:1",
        "224.0.0.1",
        "ff02::1",
        "2001:db8::1",
        "192.0.2.1",
        "255.255.255.255",
    ] {
        let ip = raw.parse().unwrap();
        assert!(!external(ip, &own), "{raw}");
        assert!(
            !safe_answers(&[public, std::net::SocketAddr::new(ip, 443)], &own),
            "{raw}"
        );
    }
}
#[tokio::test(start_paused = true)]
async fn deadline_and_redirect_scheme() {
    use crate::access::oidc::transport::Transport;
    let transport = Transport(Box::new(|url, _, _| {
        Box::pin(async move {
            assert_eq!(url.scheme(), "https");
            if url.path() == "/slow" {
                tokio::time::sleep(Duration::from_secs(20)).await;
                return None;
            }
            panic!("unexpected document request")
        })
    }));
    let access = direct();
    let start = Instant::now();
    assert!(
        transport
            .get("https://fixture.invalid/slow", &access)
            .await
            .is_none()
    );
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    for url in [
        "http://fixture.invalid",
        "https://x@fixture.invalid",
        "https://x:y@fixture.invalid",
    ] {
        assert!(transport.get(url, &access).await.is_none());
    }
}
struct Rig {
    server: TcpListener,
    issuers: Issuers,
}
impl Rig {
    async fn new() -> Self {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = server.local_addr().unwrap();
        assert!(at.ip().is_loopback() && !matches!(at.port(), 3425 | 3430));
        let transport = crate::access::oidc::transport::Transport(Box::new(move |url, _, _| {
            Box::pin(async move {
                if url.domain() != Some("fixture.invalid") {
                    return None;
                }
                reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .ok()?
                    .get(format!("http://{at}{}", url.path()))
                    .send()
                    .await
                    .ok()
            })
        }));
        let issuers = Issuers {
            transport: Arc::new(transport),
            ..Default::default()
        };
        Self { server, issuers }
    }
    async fn receive(&self, path: &str) -> tokio::net::TcpStream {
        let (mut peer, _) = self.server.accept().await.unwrap();
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            assert!(buf.len() < 4096);
            buf.push(peer.read_u8().await.unwrap());
        }
        let head = String::from_utf8(buf).unwrap();
        assert!(head.starts_with(&format!("GET {path} HTTP/1.1\r\n")));
        assert!(!head.to_ascii_lowercase().contains("authorization:"));
        peer
    }
    async fn reply(&self, path: &str, status: u16, body: String) {
        let mut peer = self.receive(path).await;
        let location = if path == "/private" {
            "https://127.0.0.1/keys"
        } else if path == "/downgrade" {
            "http://fixture.invalid/next"
        } else {
            "/next"
        };
        let response = format!(
            "HTTP/1.1 {status} Test\r\nLocation: {location}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = peer.write_all(response.as_bytes()).await;
    }
    async fn keys(&self, kid: &str) {
        self.reply(
            "/.well-known/openid-configuration",
            200,
            json!({"issuer":format!("{ISSUER}/"),"jwks_uri":format!("{ISSUER}/keys")}).to_string(),
        )
        .await;
        self.reply("/keys", 200, json!({"keys":[jwk(kid)]}).to_string())
            .await;
    }
    async fn age(&self, age: Duration) {
        let entry = self.issuers.entry(ISSUER).unwrap();
        let mut s = entry.lock().await;
        s.tried = Some(Instant::now() - age);
        s.fetched = s.tried;
    }
}
#[tokio::test]
async fn proxy_lookup_is_per_permitted_hop_and_skips_cache_hits() {
    timeout(Duration::from_secs(5), async {
        let rig = Rig::new().await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let paths = seen.clone();
        let lookup = move |url: reqwest::Url| {
            let paths = paths.clone();
            async move {
                tokio::task::yield_now().await;
                paths.lock().unwrap().push(url.path().to_owned());
                Ok(None)
            }
        };
        let p = policy();
        let jwt = signed("one");
        let cache = &rig.issuers;
        let discovery = "/.well-known/openid-configuration";
        let (result, ()) = tokio::join!(
            cache.verify_via_async(&jwt, &p, &[], lookup.clone()),
            async {
                rig.reply(discovery, 302, String::new()).await;
                rig.reply(
                    "/next",
                    200,
                    json!({"issuer":ISSUER,"jwks_uri":format!("{ISSUER}/keys")}).to_string(),
                )
                .await;
                rig.reply("/keys", 200, json!({"keys":[jwk("one")]}).to_string())
                    .await;
            }
        );
        assert!(result.is_some());
        assert!(
            cache
                .verify_via_async(&jwt, &p, &[], lookup.clone())
                .await
                .is_some()
        );
        assert!(
            cache
                .verify_via(&jwt, &p, &[], |_| panic!("cache hit"))
                .await
                .is_some()
        );
        assert!(
            cache
                .verify_via_async(&jwt, &[], &[], lookup.clone())
                .await
                .is_none()
        );
        assert_eq!(*seen.lock().unwrap(), [discovery, "/next", "/keys"]);
        let access = Access {
            issuer: ISSUER.parse().unwrap(),
            own: &[],
            proxy: &|url| Box::pin(lookup(url)),
        };
        seen.lock().unwrap().clear();
        let (result, ()) = tokio::join!(
            cache
                .transport
                .get("https://fixture.invalid/private", &access),
            rig.reply("/private", 307, String::new())
        );
        assert!(result.is_none());
        assert_eq!(*seen.lock().unwrap(), ["/private"]);
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn proxy_wait_counts_against_document_deadline() {
    let transport = crate::access::oidc::transport::Transport(Box::new(|_, _, _| panic!("dial")));
    let access = Access {
        proxy: &|_| Box::pin(std::future::pending()),
        ..direct()
    };
    let start = Instant::now();
    assert!(transport.get(ISSUER, &access).await.is_none());
    assert_eq!(start.elapsed(), Duration::from_secs(10));
}

#[tokio::test]
async fn refresh_and_rotation() {
    timeout(Duration::from_secs(10), async {
        let rig = Rig::new().await;
        let cache = &rig.issuers;
        let p = policy();
        let first = signed("one");
        let second = signed("two");
        assert!(cache.verify(&first, &[], &[]).await.is_none());
        let mut unknown = policy();
        unknown[0].issuer = "https://unknown.invalid".into();
        assert!(cache.verify(&first, &unknown, &[]).await.is_none());
        assert!(cache.sets.lock().unwrap().is_empty());
        let (a, b, ()) = tokio::join!(
            cache.verify(&first, &p, &[]),
            cache.verify(&first, &p, &[]),
            rig.keys("one")
        );
        assert_eq!(a.unwrap()["aud"], "ci");
        assert_eq!(b.unwrap()["repo"], "org/app");
        assert!(cache.verify(&second, &p, &[]).await.is_none());
        rig.age(Duration::from_secs(11)).await;
        assert!(cache.verify(&first, &p, &[]).await.is_some());
        let (b, ()) = tokio::join!(cache.verify(&second, &p, &[]), rig.keys("two"));
        assert_eq!(b.unwrap()["iss"], ISSUER);
        assert!(cache.verify(&first, &p, &[]).await.is_none());
        rig.age(Duration::from_secs(3601)).await;
        let (old, ()) = tokio::join!(
            cache.verify(&second, &p, &[]),
            rig.reply("/.well-known/openid-configuration", 503, String::new())
        );
        assert_eq!(old.unwrap()["aud"], "ci");
    })
    .await
    .unwrap();
}
#[path = "private/oidc_refresh.rs"]
mod refresh;

#[tokio::test]
async fn cancelled_fetch_and_capacity() {
    let rig = Rig::new().await;
    let cache = &rig.issuers;
    let policies = policy();
    let token = signed("one");
    timeout(Duration::from_secs(5), async {
        let slot = cache.entry(ISSUER).unwrap();
        let peer = tokio::select! {
            _ = cache.verify(&token,&policies,&[]) => panic!("response arrived before reply"),
            peer = rig.receive(refresh::DISCOVERY) => peer,
        };
        assert!(slot.try_lock().is_ok());
        // A dropped client must neither give up the slot nor suppress other waiters.
        let pending = cache.verify(&token, &policies, &[]);
        tokio::pin!(pending);
        let result = tokio::select! {
            biased;
            answer = &mut pending => answer,
            () = refresh::respond(&rig, peer) => pending.await,
        };
        assert_eq!(result.as_ref().map(|v| &v["repo"]), Some(&json!("org/app")));
        for i in 1..256 {
            cache.entry(&i.to_string()).unwrap().lock().await.tried = Some(Instant::now());
        }
        assert!(cache.entry("overflow").is_none());
        cache.entry("5").unwrap().lock().await.tried = None;
        assert!(cache.entry("new").is_some());
        assert_eq!(cache.sets.lock().unwrap().len(), 256);
        assert!(Arc::ptr_eq(&slot, &cache.entry(ISSUER).unwrap()));
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn documents_are_bounded_and_bound_to_issuer() {
    timeout(Duration::from_secs(10), async {
        let rig = Rig::new().await;
        let access = direct();
        let discovery = "/.well-known/openid-configuration";
        for body in [
            json!({"issuer":"other","jwks_uri":format!("{ISSUER}/keys")}),
            json!({"issuer":ISSUER,"jwks_uri":"http://fixture.invalid/keys"}),
        ] {
            let (result, ()) = tokio::join!(
                rig.issuers.transport.fetch(ISSUER, &access),
                rig.reply(discovery, 200, body.to_string())
            );
            assert!(result.is_none());
        }
        let transport = &rig.issuers.transport;
        let (result, ()) = tokio::join!(
            transport.get("https://fixture.invalid/downgrade", &access),
            rig.reply("/downgrade", 302, String::new())
        );
        assert!(result.is_none());
        let (result, ()) = tokio::join!(transport.get(ISSUER, &access), async {
            rig.reply("/", 307, String::new()).await;
            rig.reply("/next", 200, "true".into()).await;
        });
        assert_eq!(result, Some(json!(true)));
        for len in [1 << 20, (1 << 20) + 1] {
            let body = format!("\"{}\"", "a".repeat(len - 2));
            let (result, ()) =
                tokio::join!(transport.get(ISSUER, &access), rig.reply("/", 200, body));
            assert_eq!(result.is_some(), len == 1 << 20);
        }
        let (result, ()) = tokio::join!(transport.get(ISSUER, &access), async {
            rig.reply("/", 302, String::new()).await;
            for _ in 1..10 {
                rig.reply("/next", 302, String::new()).await;
            }
        });
        assert!(result.is_none());
    })
    .await
    .unwrap();
}
