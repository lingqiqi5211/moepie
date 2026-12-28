#[path = "../../plugin-host/rpc_flow.rs"]
mod flow;
#[path = "../../plugin-host/listed.rs"]
mod listing;
#[path = "../../plugin-host/projected.rs"]
mod projected;
#[path = "../../plugin-host/transport.rs"]
mod transport;

use moepie_core::plugins::{
    environment::Environment,
    rpc::{self, Charge, Fetch},
    *,
};
use moepie_gateway::body::{Error, room::Room};
use moepie_unit_tests::TestSandbox;
use std::{fs, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(15)
}
fn request(path: &str) -> Fetch {
    Fetch {
        provider: "local".into(),
        method: "POST".into(),
        path: path.to_owned(),
        proxy: "direct".into(),
        ..Default::default()
    }
}
fn charge(room: &Arc<Room>) -> impl Fn(usize) -> Option<Charge> + use<'_> {
    move |bytes| Some(Arc::new(room.reserve_upload(bytes).ok()?))
}
fn init(s: &TestSandbox) -> Init {
    let file = s.path("stream.ts");
    fs::write(&file, include_bytes!("../../plugin-host/stream.ts")).unwrap();
    Init {
        plugins: vec![Plugin {
            spec: "fixture".into(),
            target: file.to_string_lossy().into_owned(),
            options: None,
        }],
        directory: s.home().to_string_lossy().into_owned(),
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        serial: false,
        heavy_mb: 0,
        gateway: None,
    }
}
fn host(s: &TestSandbox) -> Host {
    let environment = Environment {
        root: s.path("data"),
        cache: s.path("cache"),
        vars: s.environment(),
    };
    let bun = std::env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into());
    let launch = environment
        .launch(
            bun.into(),
            Arc::new(|line| assert!(!line.contains("fixture-private"))),
        )
        .unwrap();
    Host::new(launch, init(s))
}
async fn wait_for(snapshot: &Snapshot, key: &str) {
    timeout(Duration::from_secs(5), async {
        while snapshot
            .loads
            .read()
            .unwrap()
            .get("local", "", key, Instant::now())
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn read(mut body: rpc::Body) -> Vec<u8> {
    timeout(Duration::from_secs(10), async {
        let mut all = vec![];
        let mut buf = vec![0; 8191];
        loop {
            let n = body.read(&mut buf).await.unwrap();
            if n == 0 {
                return all;
            }
            all.extend_from_slice(&buf[..n]);
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn snapshot_identity_follows_the_real_channel_and_never_matches_an_idle_host() {
    let s = TestSandbox::new();
    let host = host(&s);
    let params = init(&s);
    let first = host.get().await.unwrap();
    let repeated = host.get().await.unwrap();
    assert!(first.same_generation(&repeated));
    let restarted = host.reload(params.clone()).await.unwrap();
    assert!(!first.same_generation(&restarted));
    let idle = host
        .reload(Init {
            plugins: vec![],
            ..params
        })
        .await
        .unwrap();
    assert!(!idle.same_generation(&idle));
    assert!(!restarted.same_generation(&idle));
    host.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn updates_share_host_activity_but_keep_independent_first_deadlines() {
    let hour = Duration::from_secs(3600);
    let mut wait = store::UpdateWait::default();
    assert!(!wait.defer("a", Duration::ZERO));
    assert!(wait.defer("a", hour));
    tokio::time::advance(11 * hour).await;
    assert!(wait.defer("a", hour)); // newest version changed, same spec
    assert!(wait.defer("b", hour));
    tokio::time::advance(Duration::from_secs(3300)).await;
    assert_eq!(wait.next_look(hour, hour), Duration::from_secs(300));
    tokio::time::advance(Duration::from_secs(300)).await;
    assert!(!wait.defer("a", hour));
    assert!(wait.defer("b", hour));
    assert!(wait.defer("a", hour));
    assert_eq!(
        wait.next_look(hour, Duration::from_secs(900)),
        Duration::from_secs(900)
    );
    assert_eq!(
        wait.next_look(hour, Duration::from_secs(2)),
        Duration::from_secs(300)
    );
    assert!(!wait.defer("a", Duration::ZERO));
    wait.forget("b");
    assert_eq!(wait.next_look(hour, Duration::from_secs(2)), hour);
}

#[tokio::test]
async fn real_bun_survives_a_stalled_consumer_and_drains_the_original_generation() {
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let room = Room::for_memory(0);
    let old = Arc::new(host.get().await.unwrap());
    assert_eq!(host.quiet_in(), Duration::ZERO);
    let mut response = old
        .fetch(request("/large"), &[], charge(&room), deadline())
        .await
        .unwrap();
    assert_eq!(response.status, 201);
    assert_eq!(response.headers.get("x-safe").unwrap(), "yes");
    assert!(!response.headers.contains_key("set-cookie"));
    assert_eq!(response.body.read(&mut []).await.unwrap(), 0);
    assert_eq!(host.active_calls(), (1, 1));
    assert_eq!(old.providers(deadline()).await.unwrap()[0].id, "local");
    assert_eq!(
        host.set_provider_options(Default::default())
            .await
            .unwrap()
            .pid,
        old.pid
    );
    let new = host.reload(init(&sandbox)).await.unwrap();
    assert_ne!(new.pid, old.pid);
    assert_eq!(host.quiet_in(), Duration::from_secs(3600));
    assert!(matches!(
        old.providers(deadline()).await,
        Err(rpc::Error::Host(Failure::Stopped))
    ));
    assert_eq!(new.providers(deadline()).await.unwrap()[0].spec, "fixture");
    assert_eq!(read(response.body).await, vec![97; 600000]);
    assert_eq!(host.active_calls(), (0, 0));
    assert!(host.quiet_in() > Duration::from_secs(3500));
    host.shutdown().await.unwrap();
    assert_eq!(host.quiet_in(), Duration::ZERO);
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test]
async fn pi_attempt_belongs_to_one_host_and_cannot_restart_after_cancel() {
    use rpc::login::Form;
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let mut init = init(&sandbox);
    let target = sandbox.path("extension.ts");
    fs::write(&target, "import '@earendil-works/pi-coding-agent'").unwrap();
    init.plugins[0].target = target.to_string_lossy().into_owned();
    let runtime = r#"
        const oauth = {login: async ({prompt}) => { await prompt({type:'text',message:'Team'}); }};
        export const ModelRuntime = {create:async()=>({registerProvider(){},getProvider:()=>({auth:{oauth}})})};
        export const createEventBus = ()=>({});
        export const discoverAndLoadExtensions = async()=>({runtime:{pendingProviderRegistrations:[{name:'pi'}]}});
    "#;
    for (name, source) in [("pi-coding-agent", runtime), ("pi-ai", "export {};")] {
        let dir = sandbox.path(&format!("node_modules/@earendil-works/{name}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("package.json"), r#"{"main":"index.js"}"#).unwrap();
        fs::write(dir.join("index.js"), source).unwrap();
    }
    let snap = host.reload(init.clone()).await.unwrap();
    let handle = snap.pi_attempt().unwrap();
    let form = Form {
        provider: "pi".into(),
        attempt: Some(handle.clone()),
        ..Default::default()
    };
    let field = snap
        .prompt(form.clone(), deadline())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(field.message, "Team");
    snap.cancel_login(handle, deadline()).await.unwrap();
    assert!(matches!(
        snap.prompt(form.clone(), deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::InvalidState))
    ));
    let pending = Form {
        attempt: Some(snap.pi_attempt().unwrap()),
        ..form.clone()
    };
    assert!(
        snap.prompt(pending.clone(), deadline())
            .await
            .unwrap()
            .is_some()
    );
    let next = host.reload(init).await.unwrap();
    assert!(matches!(
        snap.prompt(pending.clone(), deadline()).await,
        Err(rpc::Error::Host(Failure::Stopped))
    ));
    assert!(matches!(
        next.prompt(pending, deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::InvalidState))
    ));
    assert!(matches!(
        next.prompt(form, deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::InvalidState))
    ));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn login_stages_one_use_results_and_cannot_cross_host_generations() {
    use rpc::login::{Callback, Form};
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let mut init = init(&sandbox);
    let target = sandbox.path("signin.ts");
    fs::write(&target, r#"export default () => ({auth:{provider:'local',methods:[
      {type:'oauth',prompts:[{type:'text',key:'field',message:'Name',validate:v=>!v?'fixture-private':null}],
       authorize:()=>({method:'code',url:'https://test.invalid/?redirect_uri=https%3A%2F%2Ftest.invalid%2Fdone&state=ok',
       callback:code=>({type:'success',accountId:'first',refresh:'fixture-private-'+code})})},
      {type:'api'}]}})"#).unwrap();
    init.plugins[0].target = target.to_string_lossy().into_owned();
    let snapshot = host.reload(init.clone()).await.unwrap();
    let form = Form {
        provider: "local".into(),
        proxy: "direct".into(),
        ..Default::default()
    };
    assert_eq!(
        snapshot
            .prompt(form.clone(), deadline())
            .await
            .unwrap()
            .unwrap()
            .key,
        "field"
    );
    assert!(
        !snapshot
            .validate(form.clone(), "field".into(), String::new(), deadline())
            .await
            .unwrap()
    );
    let page = snapshot.authorize(form.clone(), deadline()).await.unwrap();
    assert!(page.paste);
    let callback = Callback::CallbackUrl("https://test.invalid/done?code=good&state=ok".into());
    let pending = snapshot
        .callback(page.handle, callback, deadline())
        .await
        .unwrap();
    assert_eq!(pending.account, "local");
    assert!(!sandbox.path("data/plugin-auth.json").exists());
    assert_eq!(
        snapshot
            .commit_login(pending.handle.clone(), deadline())
            .await
            .unwrap(),
        "local"
    );
    assert!(matches!(
        snapshot.commit_login(pending.handle, deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::InvalidState))
    ));
    let accounts = snapshot.providers(deadline()).await.unwrap();
    let binding = accounts[0].accounts[0].binding.clone();
    snapshot
        .sign_out(
            rpc::Target {
                provider: "local".into(),
                account: "local".into(),
                binding,
                proxy: "direct".into(),
                global: None,
            },
            deadline(),
        )
        .await
        .unwrap();
    let api = snapshot
        .api_key(
            Form {
                index: 1,
                ..form.clone()
            },
            "fixture-private-key".into(),
            deadline(),
        )
        .await
        .unwrap();
    snapshot.cancel_login(api.handle, deadline()).await.unwrap();
    let old = snapshot.authorize(form, deadline()).await.unwrap();
    let new = host.reload(init).await.unwrap();
    let late = || Callback::CallbackUrl("https://test.invalid/done?code=late&state=ok".into());
    assert!(matches!(
        snapshot
            .callback(old.handle.clone(), late(), deadline())
            .await,
        Err(rpc::Error::Host(Failure::Stopped))
    ));
    assert!(matches!(
        new.callback(old.handle.clone(), late(), deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::InvalidState))
    ));
    assert!(matches!(
        snapshot.cancel_login(old.handle.clone(), deadline()).await,
        Err(rpc::Error::Host(Failure::Stopped))
    ));
    assert!(matches!(
        new.cancel_login(old.handle, deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::InvalidState))
    ));
    assert!(
        new.providers(deadline()).await.unwrap()[0]
            .accounts
            .is_empty()
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn account_readings_and_fetch_use_the_same_private_binding() {
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let mut params = init(&sandbox);
    let target = sandbox.path("local-provider.ts");
    fs::write(
        &target,
        include_bytes!("../../plugin-host/local-provider.ts"),
    )
    .unwrap();
    params.plugins[0].target = target.to_string_lossy().into_owned();
    fs::write(sandbox.path("data/plugin-auth.json"), br#"{"local-demo":{"type":"api","key":"fixture-a"},"local-demo#b":{"type":"api","key":"fixture-b"}}"#).unwrap();
    let snapshot = Arc::new(host.reload(params.clone()).await.unwrap());
    let providers = snapshot.providers(deadline()).await.unwrap();
    assert_eq!(providers[0].accounts.len(), 2);
    let second = &providers[0].accounts[1];
    assert_eq!(second.models.as_deref().unwrap(), ["demo-b"]);
    let target = rpc::Target {
        provider: providers[0].id.clone(),
        account: second.key.clone(),
        binding: second.binding.clone(),
        proxy: "direct".into(),
        global: None,
    };
    let (usage, checkin) = tokio::join!(
        snapshot.usage(target.clone(), deadline()),
        snapshot.checkin(target.clone(), deadline())
    );
    let windows = usage.unwrap().windows;
    assert_eq!(windows[0].used, None);
    assert_eq!(windows[0].balance, Some(9.));
    assert_eq!(windows[1].used, Some(0.));
    assert_eq!(checkin.unwrap().outcome, rpc::CheckinOutcome::Claimed);
    let room = Room::for_memory(0);
    let response = snapshot
        .fetch(
            Fetch {
                provider: target.provider.clone(),
                account: target.account.clone(),
                binding: target.binding.clone(),
                model: "demo-b".into(),
                ..request("/chat/completions")
            },
            br#"{"model":"native-b"}"#,
            charge(&room),
            deadline(),
        )
        .await
        .unwrap();
    let body = String::from_utf8(read(response.body).await).unwrap();
    assert!(body.contains(r#""content":"b""#));
    assert!(body.contains("magpie_deferred"));
    let new = host.reload(params).await.unwrap();
    assert!(matches!(
        new.usage(target, deadline()).await,
        Err(rpc::Error::Operation(ErrorCode::AccountChanged))
    ));
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn full_memory_never_starts_a_fetch_and_an_oversize_line_uses_blocks() {
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let bytes = vec![b'x'; (24 << 20) - 3];
    let room = Room::new(1, 60 << 20);
    let mut params = request("/upload");
    params.session = "\"\n中文".repeat(20);
    assert!(matches!(
        snapshot
            .fetch(request("/upload"), &bytes, |_| None, deadline())
            .await,
        Err(rpc::Error::Full)
    ));
    assert!(
        snapshot
            .loads
            .read()
            .unwrap()
            .get("local", "", "asked", Instant::now())
            .is_none()
    );
    assert_eq!(host.active_calls(), (0, 0));
    let response = snapshot
        .fetch(params, &bytes, charge(&room), deadline())
        .await
        .unwrap();
    assert_eq!(
        read(response.body).await,
        format!("{}-x", bytes.len()).as_bytes()
    );
    assert_eq!(room.usage(), (0, 0, 0));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn drop_during_setup_and_body_aborts_the_exact_call_and_wakes_waiters_on_shutdown() {
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let room = Room::for_memory(0);
    {
        let pending = snapshot.fetch(request("/hang"), &[], charge(&room), deadline());
        tokio::pin!(pending);
        tokio::select! {
            _ = wait_for(&snapshot, "waiting") => (),
            _ = &mut pending => panic!("returned before cancellation"),
        }
        assert_eq!(snapshot.providers(deadline()).await.unwrap().len(), 1);
    }
    wait_for(&snapshot, "detached").await;
    let response = snapshot
        .fetch(request("/stall"), &[], charge(&room), deadline())
        .await
        .unwrap();
    drop(response);
    wait_for(&snapshot, "aborted").await;
    wait_for(&snapshot, "cancelled").await;
    assert!(matches!(
        snapshot
            .fetch(request("/throw"), &[], charge(&room), deadline())
            .await,
        Err(rpc::Error::Operation(ErrorCode::Interrupted))
    ));
    let mut response = snapshot
        .fetch(request("/stall"), &[], charge(&room), deadline())
        .await
        .unwrap();
    assert_eq!(response.body.read(&mut [0]).await.unwrap(), 1);
    host.shutdown().await.unwrap();
    assert_eq!(
        response.body.read(&mut [0]).await,
        Err(rpc::Error::Host(Failure::Stopped))
    );
    assert_eq!(host.active_calls(), (0, 0));
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test]
async fn crash_breaks_incomplete_bodies_but_preserves_a_buffered_terminal() {
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let room = Room::for_memory(0);
    let finished = snapshot
        .fetch(request("/upload"), b"abcd", charge(&room), deadline())
        .await
        .unwrap();
    let mut partial = snapshot
        .fetch(request("/stall"), &[], charge(&room), deadline())
        .await
        .unwrap();
    assert_eq!(partial.body.read(&mut [0]).await.unwrap(), 1);
    assert!(matches!(
        snapshot
            .fetch(request("/exit"), &[], charge(&room), deadline())
            .await,
        Err(rpc::Error::Host(Failure::Exit))
    ));
    assert_eq!(
        partial.body.read(&mut [0]).await,
        Err(rpc::Error::Host(Failure::Exit))
    );
    assert_eq!(read(finished.body).await, b"4-d");
    assert_eq!(host.active_calls(), (0, 0));
    assert_ne!(host.get().await.unwrap().pid, snapshot.pid);
    host.shutdown().await.unwrap();
}

#[test]
fn uploads_share_the_hard_body_limit_without_waiting() {
    let room = Room::new(4, 12);
    let original = room.reserve_upload(8).unwrap();
    let copy = room.reserve_upload(4).unwrap();
    assert!(matches!(room.reserve_upload(1), Err(Error::Full)));
    assert_eq!(Error::Full.detail().0, 503);
    assert_eq!(room.usage(), (0, 12, 0));
    drop(copy);
    assert_eq!(room.usage(), (0, 8, 0));
    assert!(room.reserve_upload(4).is_ok());
    drop(original);
    assert_eq!(room.usage(), (0, 0, 0));
}
