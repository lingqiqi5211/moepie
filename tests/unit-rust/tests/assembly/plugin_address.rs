//! Pin the order of listener notifications without sleeping or binding a port.
use super::*;

impl Runtime {
    // Publish the same directory event as the worker, without starting a Bun process.
    pub(crate) fn publish_fixture_plugin(&self, id: &str) {
        let env = Environment {
            root: self.root.clone(),
            cache: self.root.join("fixture-cache"),
            vars: Vec::new(),
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let store = Arc::new(Store::new(bun::Runtime::new(env, client)));
        // Keep the file edit, publication and poll in one turn of the test runtime.
        let mut files = Files::read(&store).unwrap();
        files.init.gateway = self.plugins.address.borrow().clone();
        let mut rows = Published::default();
        rows.providers.push(rpc::Provider {
            id: id.to_owned(),
            ..Default::default()
        });
        self.plugins
            .current
            .send_replace(Some(Arc::new(Publication {
                rows: Arc::new(rows),
                origin: Origin {
                    store,
                    init: files.init,
                    targets: files.targets,
                    disabled: files.disabled,
                },
            })));
        self.poll().unwrap();
        assert!(self.pin().generation.providers.get(id).is_some());
    }
}

#[tokio::test]
async fn the_first_bind_unblocks_listing_and_only_a_move_changes_the_address() {
    let directory = Directory::default();
    assert!(!directory.serves(None));
    let wait = directory.listening();
    tokio::pin!(wait);
    tokio::select! { biased;
        _ = &mut wait => panic!("host could start before bind"),
        () = std::future::ready(()) => (),
    }
    let before = "127.0.0.1:41003".to_owned();
    directory.bound(before.clone());
    let mut address = wait.await;
    assert_eq!(address.borrow_and_update().as_ref(), Some(&before));
    directory.bound(before.clone());
    assert!(!address.has_changed().unwrap());
    directory.bound("127.0.0.1:41004".to_owned());
    assert!(address.has_changed().unwrap());
    assert_eq!(
        address.borrow_and_update().as_deref(),
        Some("127.0.0.1:41004")
    );
    assert!(!directory.serves(Some(&before)));
    assert!(directory.serves(Some("127.0.0.1:41004")));
}

#[tokio::test]
async fn moving_during_login_invalidates_the_origin_even_when_the_files_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let plugin = root.join("fixture.ts");
    std::fs::write(&plugin, "export default () => ({})").unwrap();
    std::fs::write(
        root.join("plugins.json"),
        serde_json::json!({"plugins":[{"spec": plugin}]}).to_string(),
    )
    .unwrap();
    let env = Environment {
        root: root.into(),
        cache: root.join("cache"),
        vars: Vec::new(),
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let store = Arc::new(Store::new(bun::Runtime::new(env, client)));
    let runtime = Runtime::create(
        root,
        Default::default(),
        Arc::new(moepie_core::clock::SystemClock),
    )
    .unwrap();
    runtime.plugins.bound("127.0.0.1:41003".to_owned());
    let files = Files::inspect(&store, &runtime).await.unwrap();
    let origin = Origin {
        store,
        init: files.init,
        targets: files.targets,
        disabled: files.disabled,
    };
    assert!(origin.current(&runtime.plugins).unwrap());
    let message = serde_json::to_value(&origin.init).unwrap();
    assert!(message.get("gateway").is_none());
    runtime.plugins.bound("127.0.0.1:41004".to_owned());
    assert!(!origin.current(&runtime.plugins).unwrap());
}

mod lapse_handoff {
    use super::*;
    use moepie_core::{
        clock::SystemClock,
        plugins::{Launch, SignIn, Snapshot},
    };
    use serde_json::{Value, json};
    use std::{fs, future::Future, net::TcpListener, time::UNIX_EPOCH};

    const SEAT: &str = "fixture-seat";

    #[path = "relist.rs"]
    mod relist;

    struct Fixture {
        launch: Launch,
        worker: Worker,
        _root: tempfile::TempDir,
        _stop: watch::Sender<bool>,
        address: TcpListener,
    }

    fn loopback() -> TcpListener {
        let port = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(!matches!(port.local_addr().unwrap().port(), 3425 | 3430));
        port
    }

    impl Fixture {
        async fn new(mode: &'static str, lapsed: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let plugin = root.join("fixture.ts");
            fs::write(&plugin, "export default () => ({})").unwrap();
            fs::write(
                root.join("plugins.json"),
                json!({"plugins":[{"spec":plugin}]}).to_string(),
            )
            .unwrap();
            fs::write(
                root.join("plugin-auth.json"),
                r#"{"p":{"key":"synthetic-key"}}"#,
            )
            .unwrap();
            let mut row =
                json!({"id":SEAT,"agent":"plugin:p","home":"p","user":"fixture","on":true});
            if lapsed {
                row["lapsed"] = json!("Sign in again");
            }
            fs::write(root.join("logins.json"), json!([row]).to_string()).unwrap();
            let peer = root.join("peer.py");
            fs::write(&peer, include_bytes!("../../../plugin-host/peer.py")).unwrap();
            let mut vars: Vec<_> = ["PATH", "SystemRoot"]
                .into_iter()
                .filter_map(|name| std::env::var_os(name).map(|value| (name.into(), value)))
                .collect();
            for name in ["HOME", "USERPROFILE", "TMP", "TEMP", "TMPDIR"] {
                vars.push((name.into(), root.as_os_str().into()));
            }
            let env = Environment {
                root: root.into(),
                cache: root.join("cache"),
                vars,
            };
            let runtime =
                Arc::new(Runtime::create(root, Default::default(), Arc::new(SystemClock)).unwrap());
            let address = loopback();
            runtime
                .plugins
                .bound(address.local_addr().unwrap().to_string());
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let store = Arc::new(Store::new(bun::Runtime::new(env.clone(), client)));
            let files = Files::inspect(&store, &runtime).await.unwrap();
            assert!(!files.disabled);
            let launch = Launch {
                command: Arc::new(move || {
                    env.command(
                        Path::new(if cfg!(windows) { "python" } else { "python3" }),
                        &env.root,
                    )
                    .arg("-I")
                    .arg(&peer)
                    .arg(mode)
                }),
                log: Arc::new(|_| {}),
                limits: Default::default(),
            };
            let host = Host::new(launch.clone(), files.init.clone());
            let listing = Listed::new(root, &files.init);
            let (stop, receiver) = watch::channel(false);
            let mut worker = Worker {
                runtime,
                stop: receiver,
                store,
                files,
                host,
                listing,
                wake: Arc::new(Notify::new()),
                changes: None,
                lapses: Lapses::default(),
                fallback: Default::default(),
                routing: None,
                pending: false,
                stale: false,
                reload_requested: false,
                next: Instant::now() + FIRST,
                first: true,
            };
            worker.start().await;
            Self::answer(&mut worker).await;
            Self {
                launch,
                worker,
                _root: dir,
                _stop: stop,
                address,
            }
        }

        async fn answer(worker: &mut Worker) {
            assert!(worker.pending);
            worker.listing.finish().await.unwrap();
            worker.pending = false;
            worker.answered().await;
        }

        fn notice(&self, said: SignIn) -> Arc<Snapshot> {
            let published = self.worker.listing.current();
            let (host, provider) = published.serving("p").unwrap();
            let auth = self
                .worker
                .runtime
                .root
                .join("plugin-auth.json")
                .metadata()
                .unwrap();
            let ns = |time: SystemTime| {
                time.duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
                    .to_string()
            };
            #[cfg(unix)]
            let (created, inode) = {
                use std::os::unix::fs::MetadataExt;
                (None::<String>, Some(auth.ino().to_string()))
            };
            #[cfg(windows)]
            let (created, inode) = (Some(ns(auth.created().unwrap())), None::<String>);
            let proof = serde_json::from_value(json!({
                "binding":provider.accounts[0].binding,"seat":SEAT,"order":1,
                "version":{"size":auth.len(),"modified":ns(auth.modified().unwrap()),"created":created,"inode":inode}
            })).unwrap();
            host.note_sign_in("p".into(), "p".into(), said, proof);
            host.clone()
        }

        async fn move_listener(&mut self) {
            let next = loopback();
            self.worker
                .runtime
                .plugins
                .bound(next.local_addr().unwrap().to_string());
            self.worker.poll().await;
            self.address = next;
        }

        fn marker(&self) -> std::path::PathBuf {
            self.worker.runtime.root.join("plugin-auth.json.lock")
        }

        fn prefs(&self) -> Value {
            serde_json::from_slice(&fs::read(self.worker.runtime.root.join("logins.json")).unwrap())
                .unwrap()
        }
    }

    async fn at_fixed_time(test: impl Future<Output = ()>) {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let watchdog =
            tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(10)));
        tokio::time::pause();
        tokio::select! {
            _ = watchdog => panic!("synthetic peer stalled"),
            () = test => {}
        }
        tokio::time::resume();
        drop(release);
    }

    #[tokio::test]
    async fn login_rechecks_a_relist_without_following_a_replaced_binding() {
        use crate::plugins::login::Bound;
        use moepie_core::{
            accounts::AccountKey, logins::Error, plugins::rpc::login::ConfigRevision,
        };

        let mut f = Fixture::new("login-relist", false).await;
        let runtime = f.worker.runtime.clone();
        runtime.reload().unwrap();
        let pinned = runtime.pin();
        let revision = pinned.generation.providers.get("p").unwrap().revision();
        let config = ConfigRevision::read(&runtime.root).unwrap();
        let new = LoginTarget::New("p".into());
        let existing = LoginTarget::Existing(AccountKey {
            provider: "p".into(),
            id: SEAT.into(),
        });
        let resolve = |frame: &crate::live::Frame, scope: &LoginTarget| {
            Bound::resolve(&runtime, frame, scope, &revision, config.clone())
        };
        resolve(&pinned, &existing).expect("the original slot must be usable");

        // Complete a listing on the same pipe after the login pinned its frame.
        f.worker.start().await;
        Fixture::answer(&mut f.worker).await;
        assert!(pinned.plugins.changed());
        let relisted = resolve(&pinned, &new);
        let unchanged = resolve(&pinned, &existing);
        runtime.reload().unwrap();
        let same = runtime.pin();

        // The same public seat now points at a different credential revision.
        fs::write(runtime.root.join("rotate-binding"), b"rotate").unwrap();
        f.worker.start().await;
        Fixture::answer(&mut f.worker).await;
        assert!(same.plugins.changed());
        let replaced = resolve(&same, &existing);
        runtime.reload().unwrap();
        let rotated = runtime.pin();
        let fresh = resolve(&rotated, &existing);
        fs::write(runtime.root.join("change-method"), b"oauth").unwrap();
        f.worker.start().await;
        Fixture::answer(&mut f.worker).await;
        assert!(rotated.plugins.changed());
        let switched = resolve(&rotated, &new);
        f.worker.host.shutdown().await.unwrap();
        relisted.expect("a relist alone must not reject the new sign-in");
        unchanged.expect("the original seat survived the first relist");
        assert!(
            matches!(replaced, Err(Error::Revision)),
            "a pinned sign-out must not follow a new binding"
        );
        fresh.expect("a fresh selection can use the new binding");
        assert!(
            matches!(switched, Err(Error::Revision)),
            "an old method index must not start a different sign-in flow"
        );
    }

    #[tokio::test]
    async fn a_busy_retry_cannot_follow_an_unplanned_host_replacement() {
        for mode in ["lapse-crash", "lapse-heavy"] {
            let mut f = Fixture::new(mode, true).await;
            at_fixed_time(async {
                fs::write(f.marker(), b"synthetic writer").unwrap();
                let before = f.prefs();
                f.notice(SignIn::Renewed);
                assert!(!f.worker.apply_lapses().await);
                f.move_listener().await;
                Fixture::answer(&mut f.worker).await;
                assert!(f.worker.lapses.has_moved());
                assert_eq!(f.prefs(), before);
                let old = f.notice(SignIn::Expired);
                f.worker.start().await;
                let result = f.worker.host.set_provider_options(Default::default()).await;
                assert_eq!(result.is_ok(), mode == "lapse-heavy");
                let replacement = f.worker.host.get().await.unwrap();
                assert!(!replacement.same_generation(&old));
                fs::remove_file(f.marker()).unwrap();
                // Let the new answer arrive before any periodic retirement poll.
                Fixture::answer(&mut f.worker).await;
                assert_eq!(f.prefs(), before, "{mode} let the old renewal replay");
                assert!(!f.worker.lapses.has_moved());
            })
            .await;
            f.worker.host.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_notice_queued_before_the_first_write_survives_the_listener_move() {
        for busy in [false, true] {
            let mut f = Fixture::new("lapse-crash", false).await;
            at_fixed_time(async {
                if busy {
                    fs::write(f.marker(), b"synthetic writer").unwrap();
                }
                let before = f.prefs();
                f.notice(SignIn::Expired);
                // The worker sees the address event before consuming the notice.
                f.move_listener().await;
                if busy {
                    assert_eq!(f.prefs(), before);
                    assert!(f.worker.lapses.has_moved());
                } else {
                    assert_eq!(f.prefs()[0]["lapsed"], "Sign in again", "before relisting");
                }
                Fixture::answer(&mut f.worker).await;
                if busy {
                    assert_eq!(f.prefs(), before);
                    fs::remove_file(f.marker()).unwrap();
                    f.worker.apply_moved_lapses().await;
                }
                assert_eq!(
                    f.prefs()[0]["lapsed"],
                    "Sign in again",
                    "auth marker busy: {busy}"
                );
            })
            .await;
            f.worker.host.shutdown().await.unwrap();
        }
    }
}
