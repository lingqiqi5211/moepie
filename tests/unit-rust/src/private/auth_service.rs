//! Real Host calls stay independent of credential saves and vendor waits.
use super::{
    Case, LIMIT, Pause, QUICK, assert_lock_held,
    support::{LockFileId, Rig, finish, wait_for_signal},
};
use crate::{
    plugins::{
        ErrorCode, Host, Init, Plugin, Snapshot,
        environment::Environment,
        rpc::{self, login::Form},
    },
    proc::{Child, Command},
    test_home::TestSandbox,
};
use serde_json::json;
use std::{env, fs, path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::time::timeout;

const WORKER_ROLE: &str = "MOEPIE_AUTH_SERVICE_TEST_ROLE";
const PEER_SAVE_LIMIT: Duration = Duration::from_secs(5);
const EXPIRED: &str = r#"{"seed":{"type":"oauth","access":"synthetic-expired","refresh":"synthetic-refresh","expires":1}}"#;
const FIXTURE: &str = r#"
    import { existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';

    export default (_, { id, control, pauseAuthorize }) => {
        async function barrier(name) {
            writeFileSync(join(control, `${name}-entered`), '', { flag: 'wx' });
            const release = join(control, `${name}-release`);
            const deadline = performance.now() + 10_000;
            while (!existsSync(release)) {
                if (performance.now() >= deadline) throw new Error('missing fixture release');
                await Bun.sleep(5);
            }
            writeFileSync(join(control, `${name}-returned`), '', { flag: 'wx' });
        }
        let selections = 0;
        const auth = {
            provider: id,
            // Hold the call just before it asks Rust for a renewal reservation.
            // Keep later abort frames in the pipe until the test releases it.
            get refreshLead() {
                if (id !== 'seed') return;
                if (existsSync(join(control, 'share-due'))) {
                    writeFileSync(join(control, `selection-${++selections}`), '', {flag: 'wx'});
                }
                if (!existsSync(join(control, 'pause-due'))) return;
                const release = join(control, 'due-release');
                if (existsSync(release)) return;
                writeFileSync(join(control, 'due-entered'), '', {flag: 'wx'});
                const deadline = performance.now() + 10_000;
                while (!existsSync(release)) {
                    if (performance.now() >= deadline) throw new Error('missing due release');
                    Bun.sleepSync(5);
                }
            },
            same: () => true,
            methods: [{ type: 'api', async authorize() {
                if (pauseAuthorize) await barrier('authorize');
                return { type: 'success' };
            }}],
            async loader(get) {
                return { baseURL: 'https://auth-service.invalid', async fetch(url) {
                    if (id !== 'seed' || url !== 'https://auth-service.invalid/echo' ||
                        (await get())?.key !== 'synthetic-old') throw new Error('unexpected fixture fetch');
                    return new Response('seed-fetch');
                }};
            },
            async checkin(get) {
                if (id !== 'seed' || (await get())?.key !== 'synthetic-old') throw new Error('unexpected fixture checkin');
                return { outcome: 'done', credit: 7 };
            },
        };
        if (id === 'seed') auth.refresh = async (stored) => {
            if (stored.refresh !== 'synthetic-refresh') throw new Error('unexpected fixture refresh');
            await barrier('refresh');
            return { access: 'synthetic-renewed', expires: 4102444800000 };
        };
        return {
            auth,
            provider: { id, models(_, {auth}) {
                return { [auth?.access === 'synthetic-renewed' ? 'renewed-demo' : 'demo']: {} };
            }},
        };
    };
"#;

async fn launch(
    case: &Case,
    sandbox: &TestSandbox,
    pause_authorize: bool,
) -> (Host, Arc<Snapshot>) {
    let directory = case.root.parent().unwrap();
    let exe = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
    let environment = Environment {
        root: case.root.clone(),
        cache: directory.join("service-cache"),
        vars: sandbox.environment(),
    };
    let launch = environment.launch(exe, Arc::new(|_| {})).unwrap();
    let init = Init {
        plugins: ["seed", "peer"]
            .map(|id| {
                let fixture = directory.join(format!("service-{id}.ts"));
                fs::write(&fixture, FIXTURE).unwrap();
                Plugin {
                    spec: id.into(),
                    target: fixture.to_str().unwrap().into(),
                    options: Some(
                        serde_json::from_value(json!({
                            "id": id,
                            "control": case.control,
                            "pauseAuthorize": id == "seed" && pause_authorize,
                        }))
                        .unwrap(),
                    ),
                }
            })
            .into(),
        directory: directory.to_str().unwrap().into(),
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        serial: false,
        heavy_mb: 0,
        gateway: None,
    };
    let host = Host::new(launch, init);
    let snapshot = Arc::new(timeout(LIMIT, host.get()).await.unwrap().unwrap());
    assert!(snapshot.pid.is_some());
    assert_eq!(snapshot.plugins.len(), 2);
    for (plugin, id) in snapshot.plugins.iter().zip(["seed", "peer"]) {
        assert!(plugin.ok);
        assert_eq!(plugin.spec, id);
        assert!(plugin.provides.iter().map(String::as_str).eq([id]));
    }
    (host, snapshot)
}

fn provider<'a>(rows: &'a [rpc::Provider], id: &str) -> &'a rpc::Provider {
    rows.iter().find(|row| row.id == id).unwrap()
}

fn form(id: &str) -> Form {
    Form {
        provider: id.into(),
        proxy: "direct".into(),
        ..Default::default()
    }
}

async fn prepare_peer(snapshot: &Snapshot) -> String {
    let prepared = snapshot
        .api_key(form("peer"), "synthetic-peer".into(), super::end())
        .await
        .unwrap();
    assert_eq!(prepared.account, "peer");
    prepared.handle
}

async fn seed_operations(snapshot: &Arc<Snapshot>, binding: &str) {
    let fetch = async {
        let request = rpc::Fetch {
            provider: "seed".into(),
            account: "seed".into(),
            binding: binding.into(),
            model: "demo".into(),
            path: "/echo".into(),
            method: "GET".into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        let mut response = snapshot
            .fetch(
                request,
                &[],
                |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
                super::end(),
            )
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        let mut bytes = Vec::new();
        let mut buffer = [0; 32];
        loop {
            let count = response.body.read(&mut buffer).await.unwrap();
            if count == 0 {
                break;
            }
            assert!(bytes.len() + count <= b"seed-fetch".len());
            bytes.extend_from_slice(&buffer[..count]);
        }
        assert_eq!(bytes.as_slice(), b"seed-fetch");
    };
    let list = async {
        let rows = snapshot.providers(super::end()).await.unwrap();
        let seed = provider(&rows, "seed");
        assert!(!seed.fell_back);
        assert!(seed.models.iter().any(|model| model.id == "demo"));
        assert_eq!(seed.accounts[0].binding, binding);
    };
    let checkin = async {
        let target = rpc::Target {
            provider: "seed".into(),
            account: "seed".into(),
            binding: binding.into(),
            proxy: "direct".into(),
            global: None,
        };
        let reward = snapshot.checkin(target, super::end()).await.unwrap();
        assert_eq!(reward.outcome, rpc::CheckinOutcome::Done);
        assert_eq!(reward.credit, 7.0);
    };
    tokio::join!(fetch, list, checkin);
}

fn spawn(case: &Case, sandbox: &TestSandbox, role: &str) -> Child {
    let test = format!("{}::worker", module_path!().split_once("::").unwrap().1);
    let mut command = Command::new(env::current_exe().unwrap())
        .env_clear()
        .current_dir(case.root.parent().unwrap())
        .env(WORKER_ROLE, role)
        .args(["--exact", &test, "--nocapture"])
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    for (key, value) in sandbox.environment() {
        command = command.env(key, value);
    }
    if let Some(bun) = env::var_os("MOEPIE_TEST_BUN") {
        command = command.env("MOEPIE_TEST_BUN", bun);
    }
    command.spawn().unwrap()
}

fn lock(case: &Case) -> super::super::disk::Guard {
    super::super::disk::try_lock(&case.root)
        .unwrap_or_else(|_| panic!("test writer could not take the credential lock"))
}

#[tokio::test]
async fn sibling_fetch_list_and_checkin_finish_during_lock_contention() {
    let rig = Rig::new();
    let sandbox = TestSandbox::create();
    let case = &rig.case;
    let before = case.bytes();
    let held = lock(case);
    finish(spawn(case, &sandbox, "sibling-operations")).await;
    assert_eq!(case.bytes(), before);
    drop(held);
}

#[tokio::test]
async fn cancelled_login_keeps_main_and_backup_after_lock_release() {
    let rig = Rig::new();
    let sandbox = TestSandbox::create();
    let case = &rig.case;
    let before = case.bytes();
    let held = lock(case);
    let child = finish(spawn(case, &sandbox, "cancel-login"));
    tokio::pin!(child);
    tokio::select! {
        () = case.wait("cancel-confirmed") => (),
        () = &mut child => panic!("worker exited before cancellation was confirmed"),
    }
    assert_eq!(case.bytes(), before);
    drop(held);
    case.signal("lock-released");
    child.await;
    assert_eq!(case.bytes(), before);
}

#[tokio::test]
async fn worker() {
    let Ok(role) = env::var(WORKER_ROLE) else {
        return;
    };
    let case = Case::open(&env::current_dir().unwrap());
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(&case, &sandbox, false).await;
    let rows = snapshot.providers(super::end()).await.unwrap();
    let binding = &provider(&rows, "seed").accounts[0].binding;
    assert!(!binding.is_empty());
    let handle = prepare_peer(&snapshot).await;
    let before = case.bytes();
    let identity = LockFileId::of(&case.lock_file());
    assert_lock_held(&case, &identity);

    // Arm the existing job-queue observer in this child. Its setup pause
    // returns immediately. The parent still holds the actual credential lock.
    let point = "service-queue-observation";
    Pause::install(&case, point.into());
    case.signal("release");
    super::pause(&case.root, point);
    case.signal("observe-queue");

    let commit = snapshot.commit_login(handle.clone(), super::end());
    tokio::pin!(commit);
    tokio::select! {
        biased;
        result = &mut commit => panic!("login finished before the queue event: {result:?}"),
        () = case.wait_for("peer-queued", QUICK) => (),
    }
    match role.as_str() {
        "sibling-operations" => {
            tokio::select! {
                biased;
                result = &mut commit => panic!("login finished before sibling operations: {result:?}"),
                result = timeout(QUICK, seed_operations(&snapshot, binding)) => {
                    result.expect("fetch, list or checkin waited for the credential lock");
                }
            }
            assert_lock_held(&case, &identity);
            assert_eq!(
                commit.await,
                Err(rpc::Error::Operation(ErrorCode::AuthBusy))
            );
        }
        "cancel-login" => {
            let (saved, cancelled) =
                tokio::join!(commit, snapshot.cancel_login(handle, super::end()),);
            cancelled.expect("the host did not confirm cancellation");
            assert_eq!(saved, Err(rpc::Error::Operation(ErrorCode::Cancelled)));
            assert_eq!(case.bytes(), before);
            assert_lock_held(&case, &identity);
            case.signal("cancel-confirmed");
            case.wait("lock-released").await;
            super::assert_lock_released(&case, &identity);
        }
        _ => panic!("unknown auth service worker role"),
    }
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
    assert_eq!(case.bytes(), before);
}

async fn save_peer_before_release(case: &Case, snapshot: &Snapshot, gate: &str) {
    let before = case.bytes();
    case.wait(&format!("{gate}-entered")).await;
    let saved = timeout(PEER_SAVE_LIMIT, async {
        let handle = prepare_peer(snapshot).await;
        snapshot.commit_login(handle, super::end()).await
    })
    .await
    .unwrap_or_else(|_| panic!("peer save waited for the {gate} hook"));
    assert_eq!(saved.as_deref(), Ok("peer"));
    let after = case.auth();
    let original: serde_json::Value = serde_json::from_slice(&before[0]).unwrap();
    assert_eq!(after["peer"]["key"], "synthetic-peer");
    assert_eq!(after["seed"], original["seed"]);
    assert_eq!(case.bytes()[1], before[0]);
    assert!(!wait_for_signal(&case.control, &format!("{gate}-returned")));
    case.signal(&format!("{gate}-release"));
}

#[tokio::test]
async fn another_account_saves_while_the_authorize_hook_is_pending() {
    let rig = Rig::new();
    let case = &rig.case;
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(case, &sandbox, true).await;
    let rows = snapshot.providers(super::end()).await.unwrap();
    let mut target = form("seed");
    target.account = "seed".into();
    target
        .binding
        .clone_from(&provider(&rows, "seed").accounts[0].binding);
    let (prepared, ()) = tokio::join!(
        snapshot.api_key(target, "synthetic-new".into(), super::end()),
        save_peer_before_release(case, &snapshot, "authorize"),
    );
    assert!(wait_for_signal(&case.control, "authorize-returned"));
    let prepared = prepared.unwrap();
    assert_eq!(prepared.account, "seed");
    assert_eq!(case.auth()["seed"]["key"], "synthetic-old");
    assert_eq!(
        snapshot
            .commit_login(prepared.handle, super::end())
            .await
            .as_deref(),
        Ok("seed")
    );
    assert_eq!(case.auth()["seed"]["key"], "synthetic-new");
    assert_eq!(case.auth()["peer"]["key"], "synthetic-peer");
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_draining_listing_can_reserve_and_save_after_reload() {
    let rig = Rig::new();
    let case = &rig.case;
    fs::write(case.root.join("plugin-auth.json"), EXPIRED).unwrap();
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(case, &sandbox, false).await;
    let before = case.bytes();
    case.signal("pause-due");
    let listing = snapshot.providers(super::end());
    tokio::pin!(listing);
    tokio::select! {
        _ = &mut listing => panic!("listing returned before reload"),
        () = case.wait("due-entered") => (),
    }
    let replacement = host
        .reload(Init {
            plugins: vec![],
            directory: case.root.to_str().unwrap().into(),
            config: Default::default(),
            prefer: Default::default(),
            provider_options: Default::default(),
            serial: false,
            heavy_mb: 0,
            gateway: None,
        })
        .await
        .unwrap();
    assert!(replacement.pid.is_none());
    assert!(snapshot.providers(super::end()).await.is_err());
    case.signal("due-release");
    case.signal("refresh-release");
    let result = listing.await;
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
    assert!(wait_for_signal(&case.control, "refresh-returned"));
    assert_eq!(case.auth()["seed"]["access"], "synthetic-renewed");
    assert_eq!(case.bytes()[1], before[0]);
    assert!(result.is_ok());
}

#[tokio::test]
async fn cancellation_while_waiting_for_another_host_preserves_the_live_listing() {
    use sha2::{Digest, Sha256};

    let rig = Rig::new();
    let case = &rig.case;
    fs::write(case.root.join("plugin-auth.json"), EXPIRED).unwrap();
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(case, &sandbox, false).await;
    let before = case.bytes();
    let hash = format!("{:x}", Sha256::digest(b"seed"));
    let path = case
        .root
        .join(format!("plugin-auth.json.renew-{}.lock", &hash[..16]));
    let owner = json!({"pid": std::process::id(), "n": "peer"}).to_string();
    fs::write(&path, &owner).unwrap();
    case.signal("share-due");
    let mut first = Box::pin(snapshot.providers(super::end()));
    tokio::select! {
        _ = &mut first => panic!("first listing finished while the renewal marker was held"),
        () = case.wait("selection-1") => (),
    }
    let second = snapshot.providers(super::end());
    tokio::pin!(second);
    tokio::select! {
        _ = &mut first => panic!("first listing finished before cancellation"),
        _ = &mut second => panic!("second listing finished before cancellation"),
        () = case.wait("selection-2") => (),
    }
    drop(first);
    assert_eq!(fs::read_to_string(&path).unwrap(), owner);
    assert!(!wait_for_signal(&case.control, "refresh-entered"));
    case.signal("refresh-release");
    fs::remove_file(&path).unwrap();
    let rows = second.await;
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
    let rows = rows.unwrap();
    assert!(wait_for_signal(&case.control, "refresh-returned"));
    assert!(
        provider(&rows, "seed")
            .models
            .iter()
            .any(|m| m.id == "renewed-demo")
    );
    assert_eq!(case.auth()["seed"]["access"], "synthetic-renewed");
    assert_eq!(case.bytes()[1], before[0]);
    assert!(!path.exists());
}

#[tokio::test]
async fn a_discarded_listing_does_not_exchange_without_a_reservation() {
    let rig = Rig::new();
    let case = &rig.case;
    fs::write(case.root.join("plugin-auth.json"), EXPIRED).unwrap();
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(case, &sandbox, false).await;
    let before = case.bytes();
    case.signal("pause-due");
    let mut listing = Box::pin(snapshot.providers(super::end()));
    tokio::select! {
        _ = &mut listing => panic!("listing returned before cancellation"),
        () = case.wait("due-entered") => (),
    }
    drop(listing);
    case.signal("refresh-release");
    case.signal("due-release");
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
    assert!(!wait_for_signal(&case.control, "refresh-entered"));
    assert_eq!(case.bytes(), before);
}

#[tokio::test]
async fn a_reserved_refresh_can_save_after_the_ordinary_shutdown_deadline() {
    let rig = Rig::new();
    let case = &rig.case;
    fs::write(case.root.join("plugin-auth.json"), EXPIRED).unwrap();
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(case, &sandbox, false).await;
    let before = case.bytes();
    let listing = snapshot.providers(super::end());
    tokio::pin!(listing);
    tokio::select! {
        _ = &mut listing => panic!("listing returned before the vendor replied"),
        () = case.wait("refresh-entered") => (),
    }
    let shutdown = host.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        result = &mut shutdown => panic!("shutdown lost the renewal: {result:?}"),
        result = &mut listing => assert!(matches!(result, Err(rpc::Error::Host(_)))),
    }
    // A reserved vendor exchange outlives the ordinary two-second stop budget.
    assert!(
        timeout(Duration::from_millis(2100), &mut shutdown)
            .await
            .is_err()
    );
    assert_eq!(case.bytes(), before);
    case.signal("refresh-release");
    timeout(LIMIT, shutdown).await.unwrap().unwrap();
    assert!(wait_for_signal(&case.control, "refresh-returned"));
    assert_eq!(case.auth()["seed"]["access"], "synthetic-renewed");
    assert_eq!(case.bytes()[1], before[0]);
}

#[tokio::test]
async fn another_account_saves_while_the_vendor_refresh_is_pending() {
    let rig = Rig::new();
    let case = &rig.case;
    fs::write(case.root.join("plugin-auth.json"), EXPIRED).unwrap();
    let sandbox = TestSandbox::create();
    let (host, snapshot) = launch(case, &sandbox, false).await;
    let (rows, ()) = tokio::join!(
        snapshot.providers(super::end()),
        save_peer_before_release(case, &snapshot, "refresh"),
    );
    assert!(wait_for_signal(&case.control, "refresh-returned"));
    let rows = rows.unwrap();
    assert!(
        provider(&rows, "seed")
            .models
            .iter()
            .any(|model| model.id == "renewed-demo")
    );
    let main = case.auth();
    let backup: serde_json::Value = serde_json::from_slice(&case.bytes()[1]).unwrap();
    assert_eq!(main["seed"]["access"], "synthetic-renewed");
    assert_eq!(backup["seed"]["access"], "synthetic-expired");
    assert_eq!(main["peer"]["key"], "synthetic-peer");
    assert_eq!(backup["peer"], main["peer"]);
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
}
