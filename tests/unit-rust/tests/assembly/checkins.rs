use super::*;
use futures_util::FutureExt;
use moepie_core::accounts::AccountKey;
use moepie_server::assembly::{CheckinError, CheckinResult};
use moepie_unit_tests::ManualClock;
use serde_json::{Value, json};
use std::{fs, future::Future, panic::AssertUnwindSafe, path::PathBuf};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{advance, resume},
};

#[path = "checkin_minimax.rs"]
mod minimax;
#[path = "checkin_rotation.rs"]
mod rotation;

const PROVIDER: &str = "checkin-fixture";
const FIRST_EXPIRY: &str = "2026-10-21T01:01:00Z";

const PLUGIN: &str = r#"
export default () => ({
  provider: { id: 'checkin-fixture', models: () => ({ m: {} }) },
  auth: {
    provider: 'checkin-fixture',
    methods: [{ type: 'api' }],
    async checkin(getAuth) {
      const auth = await getAuth();
      const seat = ({ 'checkin-test-a': 'a', 'checkin-test-b': 'b' })[auth.key];
      if (!seat) throw new Error('unexpected fixture account');
      const peer = await Bun.file(new URL('checkin-peer', import.meta.url)).text();
      return await (await fetch(new URL('/' + seat, peer))).json();
    },
  },
});
"#;

fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: PROVIDER.into(),
        id: id.into(),
    }
}

fn write_json(h: &TestSandbox, path: &str, value: Value) {
    fs::write(h.path(path), value.to_string()).unwrap();
}

fn runtime(h: &TestSandbox, peer: SocketAddr, clock: Arc<ManualClock>) -> Arc<Runtime> {
    let source = h.path("checkin-fixture.mjs");
    fs::write(&source, PLUGIN).unwrap();
    fs::write(h.path("checkin-peer"), format!("http://{peer}")).unwrap();
    write_json(h, "plugins.json", json!({"plugins":[{"spec":source}]}));
    write_json(
        h,
        "plugin-auth.json",
        json!({
            "checkin-fixture":{"type":"api","key":"checkin-test-a"},
            "checkin-fixture#b":{"type":"api","key":"checkin-test-b"}
        }),
    );
    write_json(
        h,
        "logins.json",
        json!([
            {"agent":"plugin:checkin-fixture","id":"a","home":"checkin-fixture","user":"north","on":true},
            {"agent":"plugin:checkin-fixture","id":"b","home":"checkin-fixture#b","user":"south","on":true}
        ]),
    );
    let runtime = Arc::new(Runtime::open(h.home(), clock).unwrap());
    let bun: PathBuf = std::env::var_os("MOEPIE_TEST_BUN")
        .unwrap_or_else(|| "bun".into())
        .into();
    let mut vars = h.environment();
    vars.push(("MAGPIE_BUN".into(), bun.into_os_string()));
    runtime.configure_plugins(h.path("cache"), vars).unwrap();
    runtime
}

// An active blocking watchdog prevents the paused Tokio clock from advancing
// on its own while real Bun stdio or loopback I/O is pending.
#[track_caller]
fn wall<T>(work: impl Future<Output = T>) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        let (finished, wait) = std::sync::mpsc::channel::<()>();
        let mut watchdog =
            tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(15)));
        let result = tokio::select! {
            biased;
            result = work => Some(result),
            _ = &mut watchdog => None,
        };
        drop(finished);
        if result.is_some() {
            let _ = watchdog.await;
        }
        result.unwrap_or_else(|| panic!("mounted check-in timed out at {caller}"))
    }
}

async fn published(server: &TestServer) {
    wall(async {
        loop {
            let reply: Value = server
                .request(Method::GET, "/v1/magpie/accounts?provider=checkin-fixture")
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if reply["data"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| row["id"] == "a") && rows.iter().any(|row| row["id"] == "b")
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

async fn receive(peer: &TcpListener, path: &str) -> TcpStream {
    let (mut stream, _) = wall(peer.accept()).await.unwrap();
    let mut headers = Vec::new();
    wall(async {
        while !headers.ends_with(b"\r\n\r\n") {
            assert!(headers.len() < 8192);
            headers.push(stream.read_u8().await.unwrap());
        }
    })
    .await;
    assert!(headers.starts_with(format!("GET {path} HTTP/1.1\r\n").as_bytes()));
    stream
}

async fn claimed(mut stream: TcpStream) {
    let body = json!({
        "outcome":"claimed", "credit":11, "streak":2, "until":FIRST_EXPIRY
    })
    .to_string();
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    wall(stream.write_all(reply.as_bytes())).await.unwrap();
}

async fn journal(h: &TestSandbox) -> String {
    wall(async {
        loop {
            match fs::read_to_string(h.path("v2/checkins.json")) {
                Ok(saved) if saved.contains("\"claimed\"") => break saved,
                Ok(_) => (),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
                Err(err) => panic!("{err}"),
            }
            tokio::task::yield_now().await;
        }
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn mounted_checkin_uses_first_and_minute_beats_and_reaps_a_blocked_hook() {
    let h = home(GatewaySettings::default());
    let peer = socket().await;
    let clock = Arc::new(ManualClock::at("2026-10-21T01:00:00Z"));
    write_json(
        &h,
        "settings.json",
        json!({
            "pluginCheckins": {"checkin-fixture": true},
            "checkinOff": ["checkin-fixture|checkin-fixture#b"]
        }),
    );
    let runtime = runtime(&h, address(&peer), clock.clone());
    let server = wall(TestServer::start_runtime(runtime, environment())).await;
    let control = server.control.clone();

    let checked = AssertUnwindSafe(async {
        published(&server).await;
        advance(Duration::from_secs(119)).await;
        assert!(matches!(
            wall(control.local_checkin(key("b"))).await,
            Err(CheckinError::Disabled)
        ));
        assert!(peer.accept().now_or_never().is_none());

        advance(Duration::from_secs(1)).await;
        let first = receive(&peer, "/a").await;
        assert!(matches!(
            wall(control.local_checkin(key("a"))).await,
            Err(CheckinError::State(
                moepie_core::quotas::checkins::Error::Busy
            ))
        ));
        claimed(first).await;
        let saved = journal(&h).await;
        assert!(!saved.contains("checkin-test-a"));
        // The atomic rename becomes visible before the writer drops its
        // in-flight reservation. Only retry that transient state, within wall().
        let result = wall(async {
            loop {
                match control.local_checkin(key("a")).await {
                    Err(CheckinError::State(moepie_core::quotas::checkins::Error::Busy)) => {
                        tokio::task::yield_now().await;
                    }
                    result => break result.unwrap(),
                }
            }
        })
        .await;
        let CheckinResult::Cached(row) = result else {
            panic!("expected existing result")
        };
        assert!(!row.asked);
        assert_eq!(row.record.answer.credit, 11.0);

        clock.advance(Duration::from_secs(60).try_into().unwrap());
        advance(Duration::from_secs(59)).await;
        assert!(matches!(
            wall(control.local_checkin(key("b"))).await,
            Err(CheckinError::Disabled)
        ));
        assert!(peer.accept().now_or_never().is_none());
        advance(Duration::from_secs(1)).await;
        (receive(&peer, "/a").await, saved)
    })
    .catch_unwind()
    .await;

    resume();
    wall(server.end()).await;
    let (mut blocked, saved) = checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
    let mut extra = Vec::new();
    let end = wall(blocked.read_to_end(&mut extra)).await;
    assert!(
        end.is_ok() || end.is_err_and(|err| { err.kind() == std::io::ErrorKind::ConnectionReset })
    );
    assert!(extra.is_empty());
    assert_eq!(
        fs::read_to_string(h.path("v2/checkins.json")).unwrap(),
        saved
    );
    assert!(matches!(
        control.local_checkin(key("a")).await,
        Err(CheckinError::Stopped)
    ));
    assert!(peer.accept().now_or_never().is_none());
}

#[tokio::test]
async fn local_status_reads_one_exact_card_without_running_a_hook_or_changing_the_cache() {
    use moepie_core::quotas::{Card, LocatedCard};
    let h = home(GatewaySettings::default());
    let peer = socket().await;
    let clock = Arc::new(ManualClock::at("2026-10-21T01:00:00Z"));
    write_json(
        &h,
        "settings.json",
        json!({
            "pluginCheckins": {"checkin-fixture": true},
            "checkinOff": ["checkin-fixture|checkin-fixture#b"]
        }),
    );
    let legacy = "plugin-checkin.json";
    write_json(
        &h,
        legacy,
        json!({"checkin-fixture|checkin-fixture#b":{
            "day":"2026-10-21", "at":"2026-10-21T00:30:00Z", "outcome":"claimed",
            "credit":13, "streak":3, "msg":"synthetic private message"
        }}),
    );
    let original = fs::read(h.path(legacy)).unwrap();
    let runtime = runtime(&h, address(&peer), clock);
    let server = wall(TestServer::start_runtime(runtime, environment())).await;
    let control = server.control.clone();
    let checked = AssertUnwindSafe(async {
        published(&server).await;
        let first = wall(control.local_checkin_status(key("a"))).await.unwrap();
        assert!(first.automatic && !first.off && first.shown.reading.is_none());
        let second = wall(control.local_checkin_status(key("b"))).await.unwrap();
        assert!(second.off && !second.automatic && second.shown.problem.is_none());
        let mut local = LocatedCard {
            tag: "checkin-fixture/south".into(),
            account_id: "b".into(),
            card: Card {
                provider: PROVIDER.into(),
                user: "south".into(),
                ..Default::default()
            },
        };
        assert!(first.project(&local).is_none());
        let card = second.project(&local).unwrap();
        assert!(card.checkins && card.checkin_off);
        assert_eq!(card.checkin_by, "plugin:checkin-fixture");
        let claim = card.checkin.as_ref().unwrap();
        assert_eq!((claim.credit, claim.streak), (13.0, 3));
        assert_eq!(claim.outcome, "claimed");
        assert!(claim.msg.is_empty());
        assert!(local.card.checkin.is_none() && !local.card.checkins);
        let report = card.report("2026-10-21T01:00:00Z".parse().unwrap());
        for k in ["checkins", "checkin", "checkinBy", "checkinOff"] {
            assert!(report.get(k).is_none());
        }
        local.card.from = "peer".into();
        assert!(second.project(&local).is_none());
        assert_eq!(fs::read(h.path(legacy)).unwrap(), original);
        assert!(!h.path("v2/checkins.json").exists());
        fs::write(h.path(legacy), b"null").unwrap();
        let stale = wall(control.local_checkin_status(key("b"))).await.unwrap();
        assert!(stale.shown.problem.is_some());
        assert_eq!(stale.shown.reading.unwrap().record.answer.credit, 13.0);
        assert_eq!(fs::read(h.path(legacy)).unwrap(), b"null");
        write_json(&h, "settings.json", json!({"noAccountDiscovery": true}));
        assert!(matches!(
            control.local_checkin_status(key("a")).await,
            Err(CheckinError::Disabled)
        ));
        assert!(peer.accept().now_or_never().is_none());
    })
    .catch_unwind()
    .await;
    wall(server.end()).await;
    if let Err(err) = checked {
        std::panic::resume_unwind(err);
    }
    assert!(matches!(
        control.local_checkin_status(key("a")).await,
        Err(CheckinError::Stopped)
    ));
}

#[tokio::test]
async fn local_checkin_rechecks_exact_slot_and_discards_a_reply_after_policy_changes() {
    let h = home(GatewaySettings::default());
    let peer = socket().await;
    let clock = Arc::new(ManualClock::at("2026-10-21T01:00:00Z"));
    write_json(
        &h,
        "settings.json",
        json!({
            "pluginCheckins": {"checkin-fixture": false},
            "checkinOff": ["checkin-fixture|checkin-fixture"]
        }),
    );
    let runtime = runtime(&h, address(&peer), clock);
    let server = wall(TestServer::start_runtime(runtime, environment())).await;
    let control = server.control.clone();

    let checked = AssertUnwindSafe(async {
        published(&server).await;
        assert!(matches!(
            wall(control.local_checkin(key("a"))).await,
            Err(CheckinError::Disabled)
        ));
        assert!(matches!(
            wall(control.local_checkin(key("unknown"))).await,
            Err(CheckinError::Missing)
        ));
        assert!(peer.accept().now_or_never().is_none());

        let (changed, ()) = tokio::join!(wall(control.local_checkin(key("b"))), async {
            let stream = receive(&peer, "/b").await;
            write_json(
                &h,
                "settings.json",
                json!({
                    "pluginCheckins": {"checkin-fixture": false},
                    "checkinOff": ["checkin-fixture|checkin-fixture#b"]
                }),
            );
            claimed(stream).await;
        },);
        assert!(matches!(changed, Err(CheckinError::Unconfirmed)));
        assert!(matches!(
            wall(control.local_checkin(key("b"))).await,
            Err(CheckinError::Disabled)
        ));
        assert!(!h.path("v2/checkins.json").is_file());
        write_json(&h, "settings.json", json!({"noAccountDiscovery": true}));
        assert!(matches!(
            wall(control.local_checkin(key("a"))).await,
            Err(CheckinError::Disabled)
        ));
        assert!(peer.accept().now_or_never().is_none());
    })
    .catch_unwind()
    .await;

    wall(server.end()).await;
    if let Err(err) = checked {
        std::panic::resume_unwind(err);
    }
}
