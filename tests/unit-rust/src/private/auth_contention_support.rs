use super::{Case, LIMIT, ORIGINAL, end};
use crate::{
    plugins::{
        Host, Init, Plugin, Snapshot,
        environment::Environment,
        listed::{Listed, Published},
        rpc::{self, login::Form},
    },
    proc::{Child, Command},
    test_home::TestSandbox,
};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::time::{sleep, timeout};

pub(super) const ROLE: &str = "MOEPIE_AUTH_CONTENTION_ROLE";
pub(super) const POINT: &str = "MOEPIE_AUTH_CONTENTION_POINT";
const BACKUP: &str = r#"{"seed":{"type":"api","key":"synthetic-backup"}}"#;
const PROVIDER: &str = r#"
    import { writeFileSync } from 'node:fs';
    export default (_, {id, expired, exit}) => {
        if (exit) process.once('exit', () => writeFileSync(exit, ''));
        return {
            auth: {provider: id, methods: [{type: 'api'}], same: () => true},
            provider: {id, models() {
                if (expired) throw Object.assign(new Error('fixture'), {signIn:'expired'});
                return {demo: {}};
            }},
        };
    };
"#;

pub(super) struct Rig {
    sandbox: TestSandbox,
    pub(super) case: Case,
}

impl Rig {
    pub(super) fn new() -> Self {
        let sandbox = TestSandbox::create();
        let root = sandbox.path("data");
        fs::create_dir(&root).unwrap();
        fs::create_dir(sandbox.path("control")).unwrap();
        fs::write(root.join("plugin-auth.json"), ORIGINAL).unwrap();
        fs::write(root.join("plugin-auth.json.bak"), BACKUP).unwrap();
        fs::write(sandbox.path("fixture.ts"), PROVIDER).unwrap();
        let case = Case::open(sandbox.home());
        Self { sandbox, case }
    }

    pub(super) fn spawn(&self, role: &str, point: &str) -> Child {
        let suffix = module_path!().split_once("::").unwrap().1;
        let module = suffix.rsplit_once("::").unwrap().0;
        let test = format!("{module}::worker");
        let mut command = Command::new(env::current_exe().unwrap())
            .env_clear()
            .current_dir(self.sandbox.home())
            .env(ROLE, role)
            .env(POINT, point)
            .args(["--exact", &test, "--nocapture"])
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        for (key, value) in self.sandbox.environment() {
            command = command.env(key, value);
        }
        if let Some(bun) = env::var_os("MOEPIE_TEST_BUN") {
            command = command.env("MOEPIE_TEST_BUN", bun);
        }
        command.spawn().unwrap()
    }
}

pub(super) async fn finish(mut child: Child) {
    match timeout(LIMIT, child.wait()).await {
        Ok(status) => assert!(status.unwrap().success(), "Rust test subprocess failed"),
        Err(_) => {
            child.kill().await.unwrap();
            panic!("Rust test subprocess did not exit");
        }
    }
}

pub(super) fn wait_for_signal(control: &Path, signal: &str) -> bool {
    control.join(signal).try_exists().unwrap()
}

pub(super) fn signal(control: &Path, name: &str) {
    File::create_new(control.join(name)).unwrap();
}

impl Case {
    pub(super) fn open(home: &Path) -> Self {
        let root = home.join("data");
        let control = home.join("control");
        assert!(root.is_dir() && control.is_dir() && home.join("fixture.ts").is_file());
        Self { root, control }
    }

    pub(super) fn signal(&self, name: &str) {
        signal(&self.control, name);
    }

    pub(super) async fn wait(&self, name: &str) {
        self.wait_for(name, LIMIT).await;
    }

    pub(super) async fn wait_for(&self, name: &str, limit: Duration) {
        timeout(limit, async {
            while !wait_for_signal(&self.control, name) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing test signal: {name}"));
    }

    pub(super) fn auth(&self) -> Value {
        serde_json::from_slice(&fs::read(self.root.join("plugin-auth.json")).unwrap()).unwrap()
    }

    pub(super) fn lapsed(&self) -> bool {
        let bytes = match fs::read(self.root.join("logins.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(error) => panic!("cannot read logins: {error}"),
        };
        serde_json::from_slice::<Value>(&bytes)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["home"] == "seed" && row["lapsed"].is_string())
    }

    pub(super) fn bytes(&self) -> [Vec<u8>; 2] {
        ["plugin-auth.json", "plugin-auth.json.bak"]
            .map(|name| fs::read(self.root.join(name)).unwrap())
    }

    pub(super) fn before_replace(&self, point: &str) -> [Vec<u8>; 2] {
        let bytes = self.bytes();
        assert_eq!(bytes[0], ORIGINAL.as_bytes());
        let old = if point == "replace" { ORIGINAL } else { BACKUP };
        assert_eq!(bytes[1], old.as_bytes());
        bytes
    }

    pub(super) fn lock_file(&self) -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.root.join("plugin-auth.json.commit.lock"))
            .expect("persistent credential lock file")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct LockFileId {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    created: Option<SystemTime>,
}

impl LockFileId {
    pub(super) fn of(file: &File) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().unwrap();
        Self {
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            created: metadata.created().ok(),
        }
    }
}

pub(super) struct Actor {
    host: Host,
    pub(super) snapshot: Snapshot,
    listing: Listed,
    id: &'static str,
    _home: TestSandbox,
    leaked: Arc<AtomicBool>,
}

impl Actor {
    pub(super) async fn new(case: &Case, id: &'static str, expired: bool) -> Self {
        Self::launch(case, id, expired, None).await
    }

    pub(super) async fn launch(
        case: &Case,
        id: &'static str,
        expired: bool,
        exit: Option<PathBuf>,
    ) -> Self {
        let home = TestSandbox::create();
        let env = Environment {
            root: case.root.clone(),
            cache: home.path("cache"),
            vars: home.environment(),
        };
        let exe = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
        let leaked = Arc::new(AtomicBool::new(false));
        let flag = leaked.clone();
        let launch = env
            .launch(
                exe,
                Arc::new(move |line| {
                    if line.contains("synthetic-") {
                        flag.store(true, Ordering::Relaxed);
                    }
                }),
            )
            .unwrap();
        let fixture = case.root.parent().unwrap().join("fixture.ts");
        let mut ids = vec![id];
        if id == "peer" {
            ids.push("seed");
        }
        let init = Init {
            plugins: ids
                .into_iter()
                .map(|id| Plugin {
                    spec: id.into(),
                    target: fixture.to_str().unwrap().to_owned(),
                    options: Some(
                        serde_json::from_value(json!({"id": id, "expired": expired, "exit": exit}))
                            .unwrap(),
                    ),
                })
                .collect(),
            directory: home.home().to_str().unwrap().to_owned(),
            config: Default::default(),
            prefer: Default::default(),
            provider_options: Default::default(),
            serial: false,
            heavy_mb: 0,
            gateway: None,
        };
        let listing = Listed::new(&env.root, &init);
        let host = Host::new(launch, init);
        let snapshot = timeout(LIMIT, host.get()).await.unwrap().unwrap();
        assert!(snapshot.pid.is_some());
        assert!(snapshot.plugins.iter().all(|plugin| plugin.ok));
        Self {
            host,
            snapshot,
            listing,
            id,
            _home: home,
            leaked,
        }
    }

    pub(super) async fn list(&mut self) -> Arc<Published> {
        assert!(
            self.listing
                .start(&self.host, Default::default(), Some(end()))
        );
        self.listing.finish().await.unwrap()
    }

    pub(super) async fn prepare(&self, key: &str) -> String {
        let mut form = Form {
            provider: self.id.into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        if let Some((_, provider)) = self.listing.current().serving(self.id)
            && let Some(slot) = provider.accounts.iter().find(|slot| slot.key == self.id)
        {
            form.account.clone_from(&slot.key);
            form.binding.clone_from(&slot.binding);
        }
        let prepared = self
            .snapshot
            .api_key(form, key.into(), end())
            .await
            .unwrap();
        assert_eq!(prepared.account, self.id);
        prepared.handle
    }

    pub(super) async fn commit(&self, handle: String) -> Result<String, rpc::Error> {
        self.snapshot.commit_login(handle, end()).await
    }

    pub(super) async fn stop(self) {
        timeout(LIMIT, self.host.shutdown()).await.unwrap().unwrap();
        assert!(
            !self.leaked.load(Ordering::Relaxed),
            "Bun logged synthetic credentials"
        );
    }
}
