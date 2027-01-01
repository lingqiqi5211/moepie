use std::{
    env, fs,
    io::{Read, Seek},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

use process_wrap::std::{ChildWrapper, CommandWrap};
use reqwest::{Client, RequestBuilder, redirect};
use serde_json::{Value, json};
use tokio::time::{interval, timeout};

#[path = "../../../support/home.rs"]
mod home;
use home::TestSandbox;

mod catalog;
mod cli;
#[cfg(target_os = "linux")]
mod executable;
pub mod upstream;

// Cargo doesn't provide CARGO_BIN_EXE_* across packages. Ask it for the exact
// executable so that `cargo test -p moepie-conformance` can't test a stale CLI.
fn build_next() -> PathBuf {
    build("build", "moepie", &["-p", "moepie-cli", "--bin", "moepie"])
}

fn build(command: &str, target: &str, args: &[&str]) -> PathBuf {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.arg(command);
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    let build = cargo
        .args(args)
        .args([
            "--locked",
            "--offline",
            "--message-format=json-render-diagnostics",
        ])
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    assert!(build.status.success(), "building the gateway failed");
    String::from_utf8(build.stdout)
        .unwrap()
        .lines()
        .find_map(|line| {
            let msg: Value = serde_json::from_str(line).ok()?;
            if msg["target"]["name"] != target {
                return None;
            }
            Some(PathBuf::from(msg["executable"].as_str()?))
        })
        .expect("Cargo did not report the requested binary")
}

enum Fixture<'a> {
    Proxy(&'a str),
    Catalog,
    Ledger,
    Routing(Value),
}

pub struct Target {
    pub binary: PathBuf,
    pub legacy: bool,
}

impl Target {
    pub fn selected() -> Self {
        match env::var_os("MOEPIE_BASELINE") {
            Some(path) => Self {
                binary: Path::new(&path).canonicalize().unwrap(),
                legacy: true,
            },
            None => Self {
                binary: build_next(),
                legacy: false,
            },
        }
    }

    fn command(&self, home: &TestSandbox) -> Command {
        // A portable marker, pointer or data/ next to the reference executable
        // would override XDG_CONFIG_HOME. Run a private copy instead.
        let binary = if self.legacy {
            let copy = home.path(&format!("legacy{}", env::consts::EXE_SUFFIX));
            fs::copy(&self.binary, &copy).unwrap();
            copy
        } else {
            self.binary.clone()
        };
        let mut cmd = Command::new(binary);
        cmd.current_dir(home.home())
            .env_clear()
            .envs(home.environment())
            .env("MAGPIE_NO_STATS", "1")
            .env("MAGPIE_NO_ACCOUNTS", "1")
            .env("DO_NOT_TRACK", "1")
            .env("PATH", home.path("tmp"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    pub async fn check_health(&self, address: &str, healthy: bool) {
        let home = TestSandbox::create();
        let mut cmd = self.command(&home);
        cmd.env("MAGPIE_ADDR", address).arg("healthcheck");
        let output = bounded_output(cmd).await;
        assert_eq!(
            output.status.success(),
            healthy,
            "healthcheck {}",
            output.status
        );
    }

    pub async fn check_invalid_config(&self) {
        let home = TestSandbox::create();
        let config = home.path("broken.json");
        let broken = r#"{"providers":[{"id":"fake","key":"provider-test","unknown-secret":1}]}"#;
        fs::write(&config, broken).unwrap();
        let mut cmd = self.command(&home);
        cmd.env("MAGPIE_ADDR", "127.0.0.1:0")
            .args(["serve", "--config"])
            .arg(&config);
        let output = bounded_output(cmd).await;
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("invalid gateway configuration"));
        assert!(!stderr.contains("provider-test") && !stderr.contains("unknown-secret"));
        assert_eq!(fs::read_to_string(config).unwrap(), broken);
    }

    pub async fn start(&self, upstream: &str) -> Gateway {
        let providers = json!([{
            "id":"fake", "name":"Fake", "key":"provider-test", "models":["m1"],
            "chat":format!("{upstream}/v1")
        }]);
        self.launch(providers, None, false).await
    }

    pub async fn vendor(&self, mut providers: Value, proxy: &str) -> Gateway {
        if self.legacy {
            providers[0]["proxy"] = json!(proxy);
            return self.launch(providers, None, false).await;
        }
        self.fixture()
            .start_config(providers, None, false, Some(Fixture::Proxy(proxy)))
            .await
    }

    fn fixture(&self) -> Self {
        static BINARY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        Self {
            binary: BINARY
                .get_or_init(|| {
                    build(
                        "test",
                        "moepie_gateway",
                        &["--no-run", "-p", "moepie-gateway", "--lib"],
                    )
                })
                .clone(),
            legacy: false,
        }
    }

    pub async fn routed(&self, mut providers: Value) -> Gateway {
        if self.legacy {
            return self.launch(providers, None, false).await;
        }
        let mut routing = json!({});
        for p in providers.as_array_mut().unwrap() {
            let id = p["id"].as_str().unwrap().to_owned();
            for field in ["maxConcurrency", "fallback"] {
                if let Some(value) = p.as_object_mut().unwrap().remove(field) {
                    routing[&id][field] = value;
                }
            }
        }
        self.fixture()
            .start_config(providers, None, false, Some(Fixture::Routing(routing)))
            .await
    }

    /// Every launch resets the config, budget, learned headers and routing state.
    pub async fn launch(&self, providers: Value, keys: Option<Value>, web: bool) -> Gateway {
        self.start_config(providers, keys, web, None).await
    }
    async fn start_config(
        &self,
        providers: Value,
        keys: Option<Value>,
        web: bool,
        fixture: Option<Fixture<'_>>,
    ) -> Gateway {
        let home = TestSandbox::create();
        let mut cmd = self.command(&home);
        let page = web.then(|| TcpListener::bind("127.0.0.1:0").unwrap());
        let web_addr = page.as_ref().map(|s| s.local_addr().unwrap());
        let vendor = ["--ignored", "--exact", "tests::vendor_fixture"];
        match &fixture {
            Some(Fixture::Proxy(proxy)) => {
                cmd.args(vendor).env(
                    "MOEPIE_FIXTURE_PROXY",
                    proxy.strip_prefix("http://").unwrap(),
                );
            }
            Some(Fixture::Routing(options)) => {
                cmd.args(vendor)
                    .env("MOEPIE_FIXTURE_ROUTING", options.to_string())
                    .stdin(Stdio::piped());
            }
            _ => {
                if let Some(web_addr) = web_addr {
                    cmd.args(["web", "--no-open", "--addr", &web_addr.to_string()])
                        .env("MAGPIE_WEB_KEY", "web-contract-fixture");
                } else {
                    cmd.arg("serve");
                }
            }
        }
        match fixture {
            Some(Fixture::Catalog) => catalog::write(&home, self.legacy, &providers),
            Some(Fixture::Ledger) => catalog::write_ledger(&home, self.legacy, &providers),
            _ => self.write_config(&home, &mut cmd, providers, fixture.is_none()),
        }
        if let Some(keys) = keys {
            let path = home.path(".config/moepie/caller-keys.json");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, keys.to_string()).unwrap();
        }
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        drop(page);
        cmd.env("MAGPIE_ADDR", addr.to_string());
        let child = CliProcess::spawn(cmd);
        let mut gateway = Gateway {
            child,
            page: web_addr.map(|a| format!("http://{a}")),
            _home: home,
            base: format!("http://{addr}"),
            client: Client::builder()
                .no_proxy()
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(8))
                .build()
                .unwrap(),
        };
        self.wait_for_gateway(&mut gateway).await;
        if let Some(address) = web_addr {
            timeout(Duration::from_secs(8), async {
                let mut tick = interval(Duration::from_millis(25));
                while tokio::net::TcpStream::connect(address).await.is_err() {
                    tick.tick().await;
                }
            })
            .await
            .expect("web listener never became ready");
        }
        gateway
    }

    async fn wait_for_gateway(&self, gateway: &mut Gateway) {
        timeout(Duration::from_secs(15), async {
            let mut tick = interval(Duration::from_millis(25));
            loop {
                tick.tick().await;
                if let Some(exit) = gateway.child.0.try_wait().unwrap() {
                    panic!("gateway exited at startup: {exit}");
                }
                if let Ok(reply) = gateway
                    .get("/")
                    .timeout(Duration::from_millis(350))
                    .send()
                    .await
                {
                    let info: Value = reply.json().await.unwrap();
                    assert_eq!(
                        info["pid"],
                        gateway.child.0.id(),
                        "another server owns this port"
                    );
                    assert_eq!(
                        info["version"],
                        if self.legacy {
                            "0.1.17"
                        } else {
                            env!("CARGO_PKG_VERSION")
                        }
                    );
                    break;
                }
            }
        })
        .await
        .expect("gateway never became ready");
    }
}

#[tokio::test]
async fn management_process_respects_recovery_and_hides_import_secrets() {
    let home = TestSandbox::create();
    let binary = home.path(&format!("isolated{}", env::consts::EXE_SUFFIX));
    fs::copy(build_next(), &binary).unwrap();
    let target = Target {
        binary,
        legacy: false,
    };
    let run = |args: &[&str]| {
        let mut cmd = target.command(&home);
        let output = tempfile::tempfile_in(home.home()).unwrap();
        cmd.args(args).stdout(output.try_clone().unwrap());
        async move {
            let result = bounded_output(cmd).await;
            let mut file = output;
            file.rewind().unwrap();
            let mut text = String::new();
            file.take(1024 * 1024).read_to_string(&mut text).unwrap();
            text.push_str(&String::from_utf8_lossy(&result.stderr));
            assert!(!text.contains("synthetic-import-secret"));
            (result.status.code(), text)
        }
    };
    let config = home.path(".config");
    fs::create_dir_all(config.join("moepie/v2")).unwrap();
    let (code, text) = run(&["presets"]).await;
    assert_eq!(code, Some(0));
    assert!(text.contains("google-vertex"));
    let journal = config.join("moepie.moepie-upgrade.json");
    fs::write(&journal, b"{}").unwrap();
    let (code, text) = run(&["presets"]).await;
    assert_eq!(code, Some(1));
    assert!(text.to_lowercase().contains("recover"), "{text}");
    let link = "magpie:import?preset=deepseek&key=synthetic-import-secret";
    let (code, text) = run(&[link, "--help"]).await;
    assert_eq!(code, Some(0));
    assert!(text.contains("moepie import") && text.contains("--yes"));
    assert_eq!(fs::read(journal).unwrap(), b"{}");
    assert_eq!(fs::read_dir(config.join("moepie/v2")).unwrap().count(), 0);
}

#[tokio::test]
async fn large_cli_diagnostics_do_not_block_exit() {
    const SIZE: usize = 256 * 1024;
    const CHILD: &str = "MOEPIE_TEST_WRITE_STDERR";
    if env::var_os(CHILD).is_some() {
        use std::io::Write;
        std::io::stderr().write_all(&vec![b'x'; SIZE]).unwrap();
        return;
    }
    let home = TestSandbox::create();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.current_dir(home.home())
        .env_clear()
        .envs(home.environment())
        .env(CHILD, "1")
        .args([
            "--exact",
            "support::large_cli_diagnostics_do_not_block_exit",
            "--nocapture",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let output = bounded_output(cmd).await;
    assert!(output.status.success());
    assert_eq!(output.stderr.len(), SIZE);
}

// The runner cannot link the application crates. Give each CLI its own
// process tree and reap it before the sandbox is removed, even on a panic.
struct CliProcess(Box<dyn ChildWrapper>);

impl CliProcess {
    fn spawn(cmd: Command) -> Self {
        let mut command = CommandWrap::from(cmd);
        #[cfg(unix)]
        command.wrap(process_wrap::std::ProcessSession);
        #[cfg(windows)]
        {
            use process_wrap::std::{CreationFlags, JobObject, KillOnDrop};
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command
                .wrap(KillOnDrop)
                .wrap(CreationFlags(CREATE_NO_WINDOW))
                .wrap(JobObject);
        }
        #[cfg(target_os = "linux")]
        let child = command.spawn_with(|cmd| executable::start(|| cmd.spawn()));
        #[cfg(not(target_os = "linux"))]
        let child = command.spawn();
        Self(child.unwrap())
    }
}

impl Drop for CliProcess {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
        self.0.wait().expect("reap CLI before removing its home");
    }
}

async fn cli_status(cmd: Command) -> std::process::ExitStatus {
    let mut child = CliProcess::spawn(cmd);
    timeout(Duration::from_secs(8), async {
        let mut tick = interval(Duration::from_millis(20));
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            tick.tick().await;
        }
    })
    .await
    .expect("CLI did not finish")
}

async fn bounded_output(mut cmd: Command) -> Output {
    // A full stderr pipe must never block the child while we wait for exit.
    let mut diagnostics = tempfile::tempfile_in(cmd.get_current_dir().expect("sandbox")).unwrap();
    cmd.stderr(diagnostics.try_clone().unwrap());
    let status = cli_status(cmd).await;
    diagnostics.rewind().unwrap();
    let mut stderr = Vec::new();
    diagnostics
        .take(1024 * 1024)
        .read_to_end(&mut stderr)
        .unwrap();
    Output {
        status,
        stdout: Vec::new(),
        stderr,
    }
}

pub struct Gateway {
    child: CliProcess,
    _home: TestSandbox,
    page: Option<String>,
    base: String,
    client: Client,
}

impl Gateway {
    pub fn signatures(&self) -> PathBuf {
        self._home.path("gemini-signatures")
    }

    #[cfg(unix)]
    pub async fn terminate(&mut self) {
        self.child.0.signal(libc::SIGTERM).unwrap();
        timeout(Duration::from_secs(4), async {
            let mut tick = interval(Duration::from_millis(20));
            loop {
                if let Some(exit) = self.child.0.try_wait().unwrap() {
                    assert!(exit.success(), "shutdown failed: {exit}");
                    break;
                }
                tick.tick().await;
            }
        })
        .await
        .expect("SIGTERM did not end the gateway with an open stream");
    }

    pub fn address(&self) -> &str {
        self.base.strip_prefix("http://").unwrap()
    }

    pub fn page(&self, path: &str) -> RequestBuilder {
        let url = format!("{}{path}", self.page.as_deref().expect("web enabled"));
        if path.starts_with("/api/login/") {
            self.client
                .post(url)
                .json(&json!({"agent":"test", "user":"fixture"}))
        } else {
            self.client.get(url)
        }
    }

    pub fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.base))
    }

    pub fn post_raw(&self, path: &str, body: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base))
            .body(body.to_owned())
    }

    pub fn post(&self, path: &str, body: &str) -> RequestBuilder {
        self.post_raw(path, body)
            .header("Content-Type", "application/json")
    }
}
