//! Run with a local Bun on PATH. All plugin code, config and user files are fixtures.
#[path = "../../plugin-host/git.rs"]
mod git;
#[path = "../../plugin-host/npm.rs"]
mod npm;
#[path = "../../plugin-host/recovery.rs"]
mod recovery;
use moepie_core::plugins::{bun::Runtime, environment::Environment, store::Store, *};
use moepie_unit_tests::TestSandbox;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, timeout};

fn env(s: &TestSandbox) -> Environment {
    Environment {
        root: s.path("data"),
        cache: s.path("cache"),
        vars: s.environment(),
    }
}
fn path() -> PathBuf {
    std::env::var_os("MOEPIE_TEST_BUN")
        .unwrap_or_else(|| "bun".into())
        .into()
}
fn host(s: &TestSandbox, bad: &str, log: Logger, limits: Limits) -> Host {
    let env = env(s);
    let mut launch = env.launch(path(), log).unwrap();
    launch.limits = limits;
    let plugins = [
        "export default ()=>({auth:{provider:'first'}})",
        bad,
        "export default ()=>({auth:{provider:'last'}})",
    ]
    .iter()
    .enumerate()
    .map(|(i, source)| {
        let file = s.path(&format!("{i}.ts"));
        fs::write(&file, source).unwrap();
        Plugin {
            spec: format!("fixture-{i}"),
            target: file.to_string_lossy().into_owned(),
            options: None,
        }
    })
    .collect();
    Host::new(
        launch,
        Init {
            plugins,
            directory: s.home().to_string_lossy().into_owned(),
            config: Config::new(),
            prefer: Default::default(),
            provider_options: Default::default(),
            serial: false,
            heavy_mb: 512,
            gateway: None,
        },
    )
}
async fn fault(source: &str, reason: &str) {
    let s = TestSandbox::new();
    let h = host(
        &s,
        source,
        Arc::new(|_| {}),
        Limits {
            plugin: Duration::from_secs(2),
            probe: Duration::from_secs(2),
            init: Duration::from_secs(50),
            ..Limits::default()
        },
    );
    let snap = timeout(Duration::from_secs(60), h.get())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snap.plugins.len(), 3);
    assert!(snap.plugins[0].ok && snap.plugins[2].ok);
    assert_eq!(snap.plugins[0].provides, ["first"]);
    assert_eq!(snap.plugins[2].provides, ["last"]);
    let failed = &snap.plugins[1];
    assert_eq!(failed.spec, "fixture-1");
    assert!(!failed.ok && failed.provides.is_empty());
    assert!(
        failed.reason.as_deref().unwrap().contains(reason),
        "{:?}",
        failed.reason
    );
    assert_eq!(
        h.set_provider_options(Default::default())
            .await
            .unwrap()
            .pid,
        snap.pid
    );
    h.shutdown().await.unwrap();
    assert!(matches!(h.get().await, Err(Failure::Stopped)));
}
#[tokio::test]
async fn renewal_tail_is_drained_before_bun_exits() {
    let s = TestSandbox::new();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let seen = lines.clone();
    let h = host(
        &s,
        r#"export default async () => {
        const {renewals}=await import(process.argv[1]);
        const saved=renewals.begin();
        setTimeout(async ()=>{
            console.warn('x'.repeat(4200000));
            console.warn('last renewal log');
            await saved();
        },500);
        return {};
    }"#,
        Arc::new(move |line| seen.lock().unwrap().push(line.to_owned())),
        Limits {
            stop: Duration::from_millis(200),
            renewal: Duration::from_secs(4),
            ..Default::default()
        },
    );
    let snap = h.get().await.unwrap();
    assert!(snap.plugins[1].ok, "{:?}", snap.plugins[1].reason);
    h.shutdown().await.unwrap();
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|s| s == "last renewal log")
    );
}

#[tokio::test]
async fn late_rejection_leaves_siblings_and_process_alive() {
    let s = TestSandbox::new();
    let h = host(
        &s,
        r#"export default async () => {
        while (!Bun.file(import.meta.dir+'/reject').size) await Bun.sleep(10);
        setTimeout(()=>Bun.write(import.meta.dir+'/rejected','yes'),100);
        throw new Error('late rejection');
    }"#,
        Arc::new(|_| {}),
        Limits {
            plugin: Duration::from_secs(1),
            ..Default::default()
        },
    );
    let snap = h.get().await.unwrap();
    assert!(
        snap.plugins[1]
            .reason
            .as_deref()
            .unwrap()
            .contains("timed out")
    );
    fs::write(s.path("reject"), b"go").unwrap();
    timeout(Duration::from_secs(4), async {
        while !s.path("rejected").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let next = h.set_provider_options(Default::default()).await.unwrap();
    assert_eq!(next.pid, snap.pid);
    assert_eq!(next.plugins[0].provides, ["first"]);
    assert_eq!(next.plugins[2].provides, ["last"]);
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn cold_options_are_applied_on_first_start() {
    let s = TestSandbox::new();
    let h = host(
        &s,
        r#"export default async ({magpie})=>{
        await Bun.sleep(500);
        return {auth:{provider:'fixture', options:[{key:'on',label:'On'}]},config(){
            if(!magpie.option('fixture','on')) throw new Error('old switches');
        }};
    }"#,
        Arc::new(|_| {}),
        Limits {
            options: Duration::from_millis(200),
            ..Default::default()
        },
    );
    let values = serde_json::from_value(json!({"fixture":{"on":true}})).unwrap();
    let cold = h.set_provider_options(values).await;
    let snap = h.get().await.unwrap();
    h.shutdown().await.unwrap();
    assert!(snap.plugins[1].ok, "{:?}", snap.plugins[1].reason);
    assert!(cold.unwrap().pid.is_none());
    assert!(snap.pid.is_some());
}

#[tokio::test]
async fn queued_options_timeout_does_not_apply_later() {
    let s = TestSandbox::new();
    let h = host(
        &s,
        r#"export default async ({magpie})=>{
        await Bun.write(import.meta.dir+'/started','yes'); await Bun.sleep(500);
        return {auth:{provider:'fixture', options:[{key:'on',label:'On'}]},config(){
            setTimeout(()=>Bun.write(import.meta.dir+'/observed',String(magpie.option('fixture','on'))),200);
        }};
    }"#,
        Arc::new(|_| {}),
        Limits {
            options: Duration::from_millis(100),
            ..Default::default()
        },
    );
    let caller = h.clone();
    let pending = tokio::spawn(async move { caller.get().await });
    timeout(Duration::from_secs(5), async {
        while !s.path("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let values = serde_json::from_value(json!({"fixture":{"on":true}})).unwrap();
    assert!(matches!(
        h.set_provider_options(values).await,
        Err(Failure::Timeout)
    ));
    assert!(pending.await.unwrap().unwrap().plugins[1].ok);
    timeout(Duration::from_secs(5), async {
        while !s.path("observed").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    h.shutdown().await.unwrap();
    assert_eq!(fs::read_to_string(s.path("observed")).unwrap(), "false");
}

#[tokio::test]
async fn synchronous_loop_is_diagnosed() {
    fault("export default ()=>{for(;;){}}", "timed out").await;
}
#[tokio::test]
async fn process_exit_is_diagnosed() {
    fault("export default ()=>process.exit(7)", "exited").await;
}
#[tokio::test]
async fn thrown_import_is_local() {
    fault(
        "throw new Error('fixture threw'); export default ()=>{}",
        "fixture threw",
    )
    .await;
}
#[tokio::test]
async fn pending_factory_expires() {
    fault("export default ()=>new Promise(()=>{})", "timed out").await;
}
#[tokio::test]
async fn malformed_output_is_diagnosed() {
    fault("import {writeSync} from 'node:fs'; export default ()=>{writeSync(1,'bad frame\\n');for(;;){}}","invalid host reply").await;
}
#[tokio::test]
async fn stuck_config_is_diagnosed() {
    fault("export default ()=>({config(){for(;;){}}})", "Config").await;
}
#[tokio::test]
async fn oversized_console_lines_are_drained_and_redacted() {
    let s = TestSandbox::new();
    let lines = Arc::new(Mutex::new(vec![]));
    let sink = lines.clone();
    let h = host(
        &s,
        r#"export default ()=>{
      console.log('before token=fixture-secret');console.log('x'.repeat(4200000)+'drop-the-tail');
      console.info('after account=fixture-account');console.error({messages:['fixture-body']});
      throw new Error('bad module /home/fixture-user/file Bearer fixture-key');
    }"#,
        Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
        Limits::default(),
    );
    let result = h.get().await.unwrap();
    let reason = result.plugins[1].reason.as_ref().unwrap();
    assert!(
        reason.contains("bad module")
            && !reason.contains("fixture-user")
            && !reason.contains("fixture-key"),
        "{reason}"
    );
    h.shutdown().await.unwrap();
    let logs = lines.lock().unwrap();
    assert!(logs.iter().all(|line| line.len() <= MAX_REASON));
    let text = logs.join("\n");
    assert!(
        text.contains("before") && text.contains("after") && text.contains("bad module"),
        "{text}"
    );
    for private in [
        "drop-the-tail",
        "fixture-user",
        "fixture-key",
        "fixture-account",
        "fixture-secret",
        "fixture-body",
    ] {
        assert!(!text.contains(private), "{text}");
    }
}
#[tokio::test]
async fn raw_stderr_drains_past_the_line_limit() {
    let s = TestSandbox::new();
    let lines = Arc::new(Mutex::new(vec![]));
    let sink = lines.clone();
    let h = host(
        &s,
        r#"export default async () => {
          await new Promise(done => process.stderr.write('raw account=private ' + 'x'.repeat(4200000) + 'discard\nnext line\n', done));
          return {};
        }"#,
        Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
        Limits::default(),
    );
    assert!(h.get().await.unwrap().plugins[1].ok);
    h.shutdown().await.unwrap();
    assert_eq!(*lines.lock().unwrap(), ["raw [redacted]", "next line"]);
}

#[tokio::test]
async fn shutdown_is_bounded_with_an_unread_stderr_pipe() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let s = TestSandbox::new();
    let launch = env(&s).launch(path(), Arc::new(|_| {})).unwrap();
    let file = s.path("blocked.ts");
    fs::write(
        &file,
        // Keep more than 4 MiB queued even when the host trims each console line.
        "export default ()=>{console.log('x'.repeat(4200000));for(let i=0;i<128;i++)console.log('y'.repeat(32768));return {}}",
    )
    .unwrap();
    let mut child = (launch.command)()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let init = json!({"v":"1","id":1,"method":"init","params":{"plugins":[{"spec":"blocked","target":file}],"directory":s.home(),"serial":false,"heavyMb":0,"prefer":{},"config":{},"providerOptions":{}}});
    input
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    timeout(Duration::from_secs(20), async {
        loop {
            let line = output.next_line().await.unwrap().unwrap();
            if matches!(serde_json::from_str::<FromHost>(&line).unwrap(), FromHost::Initialized { plugins, .. } if plugins[0].ok) {break;}
        }
    }).await.unwrap();
    // Hold the read end open without consuming a single byte. The host must
    // still acknowledge shutdown and exit on its own before Rust's deadline.
    input
        .write_all(b"{\"v\":\"1\",\"id\":2,\"method\":\"shutdown\"}\n")
        .await
        .unwrap();
    let result = timeout(SHUTDOWN_TIMEOUT, child.wait()).await;
    if result.is_err() {
        child.kill().await.unwrap();
    }
    assert!(result.unwrap().unwrap().success());
    let line = output.next_line().await.unwrap().unwrap();
    assert!(
        matches!(serde_json::from_str::<FromHost>(&line).unwrap(), FromHost::Stopped {id,..} if id.get()==2)
    );
}

#[tokio::test]
async fn cached_runtime_uses_the_proxy_process_name() {
    let s = TestSandbox::new();
    let mut runtime = Runtime::new(
        env(&s),
        reqwest::Client::builder().no_proxy().build().unwrap(),
    );
    let exe = path();
    if let Some(parent) = exe.parent().filter(|p| p.is_absolute()) {
        runtime.env.vars.push(("PATH".into(), parent.into()));
    }
    // An invalid relative base forces failure before any socket can open.
    runtime.sources.release.clear();
    let cached = runtime.ready().await.unwrap();
    assert_eq!(cached.file_name().unwrap(), bun::EXE);
    assert_eq!(runtime.ensure().await.unwrap(), cached);
    let result = runtime
        .env
        .command(&cached, s.home())
        .args([
            "--no-install",
            "-e",
            "console.log(require('path').basename(process.execPath))",
        ])
        .output(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), bun::EXE);
}

#[tokio::test]
async fn bun_verifies_loopback_tls_with_the_supplied_roots() {
    let s = TestSandbox::new();
    let mut environment = env(&s);
    fs::write(
        s.path("server.pem"),
        include_bytes!("../fixtures/tls/first.pem"),
    )
    .unwrap();
    fs::write(
        s.path("server.key"),
        include_bytes!("../fixtures/tls/first.key"),
    )
    .unwrap();
    fs::write(
        s.path("other.pem"),
        include_bytes!("../fixtures/tls/renewed.pem"),
    )
    .unwrap();
    let script = r#"
        const server = Bun.serve({hostname: '127.0.0.1', port: 0,
          tls: {cert: Bun.file('server.pem'), key: Bun.file('server.key')},
          fetch: () => new Response('verified')});
        if ([3425,3430].includes(server.port)) process.exit(2);
        try { console.log(await (await fetch(server.url)).text()) }
        catch { console.log('untrusted') }
        finally { server.stop(true) }
    "#;
    for (file, expected) in [("other.pem", "untrusted"), ("server.pem", "verified")] {
        environment
            .vars
            .push(("NODE_EXTRA_CA_CERTS".into(), file.into()));
        let result = environment
            .command(&path(), s.home())
            .args(["--no-install", "-e", script])
            .output(Duration::from_secs(10))
            .await
            .unwrap();
        assert!(result.status.success(), "{:?}", result.status);
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), expected);
    }
}

#[tokio::test]
async fn shutdown_reaps_bun_and_its_grandchild() {
    let s = TestSandbox::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(![3425, 3430].contains(&port));
    let source = format!(
        r#"export default ()=>{{Bun.spawn([process.execPath,'-e',`require('net').connect({port},'127.0.0.1'); setInterval(()=>{{}},1000)`],{{stdio:['ignore','ignore','ignore']}});return {{}}}}"#
    );
    let h = host(&s, &source, Arc::new(|_| {}), Limits::default());
    let result = h.get().await.unwrap();
    assert!(result.plugins[1].ok);
    let (mut stream, _) = timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    h.shutdown().await.unwrap();
    use tokio::io::AsyncReadExt;
    let closed = timeout(Duration::from_secs(3), stream.read(&mut [0]))
        .await
        .unwrap();
    assert!(
        matches!(closed, Ok(0))
            || closed.is_err_and(|e| matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ))
    );
}
#[tokio::test]
async fn upgrade_reuses_manifests_auth_and_local_install() {
    let s = TestSandbox::new();
    let mut env = env(&s);
    env.vars
        .push(("MAGPIE_BUN".into(), path().into_os_string()));
    let dir = env.root.join("plugins/node_modules/example");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("index.ts"),"export default ({magpie},opts)=>{magpie.load('p',{model:opts.value});return {auth:{provider:'p'}}}").unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"name":"example","version":"1.2.3"}"#,
    )
    .unwrap();
    let list=json!({"plugins":[{"spec":"example@latest","options":{"value":73}},{"spec":"other","off":true}],"prefer":{"p":"example@latest"}}).to_string();
    let auth = r#"{"p":{"type":"api","key":"fixture"}}"#;
    fs::write(env.root.join("plugins.json"), &list).unwrap();
    fs::write(env.root.join("plugin-auth.json"), auth).unwrap();
    let store = Store::new(Runtime::new(
        env.clone(),
        reqwest::Client::builder().no_proxy().build().unwrap(),
    ));
    let init = store.init(s.home(), Default::default()).unwrap();
    assert_eq!(init.plugins.len(), 1);
    let mut empty = init.clone();
    empty.plugins.clear();
    let h = store.host(empty, Arc::new(|_| {})).await.unwrap();
    assert_eq!(h.get().await.unwrap().pid, None);
    assert!(!env.cache.join("plugin-host").exists());
    let snap = h.reload(init).await.unwrap();
    assert_eq!(snap.plugins[0].provides, ["p"]);
    assert_eq!(
        snap.loads
            .read()
            .unwrap()
            .get("p", "", "MODEL@20", Instant::now())
            .unwrap()
            .0,
        73.0
    );
    h.shutdown().await.unwrap();
    assert_eq!(
        fs::read_to_string(env.root.join("plugins.json")).unwrap(),
        list
    );
    assert_eq!(
        fs::read_to_string(env.root.join("plugin-auth.json")).unwrap(),
        auth
    );
    assert!(!env.root.join("plugins/bun.lock").exists());
}
