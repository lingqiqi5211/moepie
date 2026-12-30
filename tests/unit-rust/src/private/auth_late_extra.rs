//! Extra end-to-end regressions for streaming sets, concurrent late writes,
//! and single-retry late commits.
use super::*;
use crate::fs_store::FileLock;
use tokio::time::Instant;

const STREAM_SOURCE: &str = r#"
    export default ({client}, {id}) => ({
        provider: {id, models() { return {demo: {}}; }},
        auth: {provider: id, loader(get) {
            return {baseURL: 'https://stream.invalid', async fetch() {
                const old = await get();
                const encoder = new TextEncoder();
                const body = new ReadableStream({
                    async start(controller) {
                        controller.enqueue(encoder.encode('first'));
                        await Bun.sleep(2000);
                        await client.auth.set({
                            id,
                            body: {...old, access: 'synthetic-stream', refresh: 'synthetic-stream-refresh'},
                        });
                        controller.enqueue(encoder.encode('done'));
                        controller.close();
                    },
                });
                return new Response(body, {status: 200});
            }};
        }},
    });
"#;

const PI_RUNTIME: &str = r#"
    import { pathToFileURL } from 'node:url';
    export const createEventBus = () => ({});
    export async function discoverAndLoadExtensions([file]) {
        const runtime = {pendingProviderRegistrations: [], pendingNativeProviderRegistrations: [], listeners: []};
        const ext = await import(pathToFileURL(file).href);
        await ext.default({
            registerProvider(name, config) { runtime.pendingProviderRegistrations.push({name, config}); },
            registerNativeProvider(provider) { runtime.pendingNativeProviderRegistrations.push({provider}); },
            on(event, fn) { if (event === 'session_start') runtime.listeners.push(fn); },
        });
        return {runtime, extensions: [ext]};
    }
    export const SessionManager = {inMemory: () => ({})};
    export class ModelRegistry {}
    export class ExtensionRunner {
        constructor(_ext, runtime) { this.runtime = runtime; }
        bindCore(_core, _ctx, reg) {
            for (const x of this.runtime.pendingProviderRegistrations) reg.registerProvider(x.name, x.config);
            for (const x of this.runtime.pendingNativeProviderRegistrations) reg.registerNativeProvider(x.provider);
        }
        onError() {}
        getUIContext() { return {}; }
        setUIContext(ui) { this.ui = ui; }
        async emit(event) { for (const fn of this.runtime.listeners) await fn(event, {ui: this.ui}); }
    }
    export class ModelRuntime {
        static async create({credentials}) { const m = new ModelRuntime(); m.credentials = credentials; return m; }
        providers = new Map();
        registerProvider(id, c) { this.providers.set(id, c); }
        registerNativeProvider(c) { this.registerProvider(c.id, c); }
        unregisterProvider(id) { this.providers.delete(id); }
        getProvider(id) { return this.providers.get(id); }
        getModels(id) { return this.getProvider(id).models.map(m => ({...m, provider: id, api: 'fake'})); }
        getModel(id, name) { return this.getModels(id).find(m => m.id === name); }
        async getAvailable(id) { return this.getModels(id); }
        async *streamSimple(model) {
            const id = model.provider;
            yield {type: 'start', partial: {usage: {input: 1, output: 0}}};
            yield {type: 'text_delta', delta: 'first'};
            await Bun.sleep(2000);
            await this.credentials.modify(id, async c => ({
                ...c,
                access: 'synthetic-pi-next',
                refresh: 'synthetic-pi-rotated',
            }));
            yield {type: 'text_delta', delta: '-done'};
            yield {type: 'done', reason: 'stop', message: {content: [{type: 'text', text: 'first-done'}], usage: {input: 1, output: 2}}};
        }
    }
"#;

const PI_PLUGIN: &str = r#"
    import { createEventBus } from '@earendil-works/pi-coding-agent';
    void createEventBus;
    export default pi => {
        pi.registerProvider('seed', {
            name: 'Pi stream',
            models: [{id: 'demo', contextWindow: 10000, maxTokens: 1000}],
            auth: {oauth: {name: 'Pi', async login() { throw new Error('unused'); }}},
        });
    };
"#;

const INTERLEAVE_SOURCE: &str = r#"
    import { existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    let peerCount = 0;
    export default ({client}, {control, id, kind}) => {
        const mark = name => writeFileSync(join(control, name), '', {flag: 'wx'});
        async function wait(name) {
            const end = performance.now() + 26000;
            while (!existsSync(join(control, name))) {
                if (performance.now() >= end) throw new Error('missing ' + name);
                await Bun.sleep(5);
            }
        }
        return {provider: {id, models() { return {demo: {}}; }}, auth: {provider: id, loader(get) {
            return {baseURL: 'https://interleave.invalid', async fetch(url, init) {
                const old = await get();
                if (url.endsWith('/peer')) {
                    const n = ++peerCount;
                    const suffix = kind === 'two-peers' ? `-${n}` : '';
                    mark(`peer-started${suffix}`);
                    await client.auth.set({id, body: {...old, access: `synthetic-peer-updated${suffix}`}});
                    mark(`peer-done${suffix}`);
                    return new Response(null);
                }
                init.signal.addEventListener('abort', () => mark('aborted'), {once: true});
                mark('exchanged');
                await wait('release');
                const first = {...old, access: 'synthetic-next', refresh: 'synthetic-rotated'};
                if (kind === 'double') {
                    const second = {...old, access: 'synthetic-next-2', refresh: 'synthetic-rotated-2'};
                    const [a, b] = await Promise.allSettled([
                        client.auth.set({id, body: first}),
                        client.auth.set({id, body: second}),
                    ]);
                    mark(a.status === 'fulfilled' && b.status === 'rejected' ? 'one-saved' : 'bad-double');
                } else {
                    try {
                        await client.auth.set({id, body: first});
                        mark('saved');
                    } catch { mark('refused'); }
                }
                mark('done');
                return new Response(null);
            }};
        }}};
    };
"#;

pub(super) async fn launch_file(
    case: &Case,
    home: &TestSandbox,
    file: &std::path::Path,
    options: serde_json::Value,
    log: Logs,
) -> (Host, Arc<Snapshot>, Listed) {
    launch_host(case, home, (file, options), log, false).await
}

async fn launch_traced(
    case: &Case,
    home: &TestSandbox,
    file: &std::path::Path,
    options: serde_json::Value,
    log: Logs,
) -> (Host, Arc<Snapshot>, Listed) {
    launch_host(case, home, (file, options), log, true).await
}

const TRACE_AUTH_WRAPPER: &str = concat!(
    "import { appendFileSync, existsSync, writeFileSync } from 'node:fs';\n",
    "import { join } from 'node:path';\n",
    "const out = process.env.MOEPIE_TEST_TRACE!;\n",
    "const holdDir = process.env.MOEPIE_TEST_HOLD_SECOND_LATE;\n",
    "const log = (dir, line) => {\n",
    "  try {\n",
    "    const m = JSON.parse(line);\n",
    "    if (m.type === 'saveAuth') appendFileSync(out, JSON.stringify({dir, type: m.type, kind: m.kind, key: m.change?.key, serial: m.serial}) + '\\n');\n",
    "    else if (m.method === 'authResult') appendFileSync(out, JSON.stringify({dir, method: m.method, status: m.status, serial: m.serial}) + '\\n');\n",
    "    return m;\n",
    "  } catch {}\n",
    "};\n",
    "let outBuf = '';\n",
    "const origOut = process.stdout.write.bind(process.stdout);\n",
    "process.stdout.write = ((chunk, ...rest) => {\n",
    "  outBuf += typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf8');\n",
    "  for (let i = outBuf.indexOf('\\n'); i >= 0; i = outBuf.indexOf('\\n')) { log('out', outBuf.slice(0, i)); outBuf = outBuf.slice(i + 1); }\n",
    "  return origOut(chunk, ...rest);\n",
    "}) as typeof process.stdout.write;\n",
    "const origIter = process.stdin[Symbol.asyncIterator].bind(process.stdin);\n",
    "process.stdin[Symbol.asyncIterator] = (async function*() {\n",
    "  const queue: Uint8Array[] = [];\n",
    "  let wake = Promise.withResolvers<void>();\n",
    "  let ended = false, pendingHeld = 0, heldOnce = false;\n",
    "  const push = (text: string) => { queue.push(Buffer.from(text, 'utf8')); wake.resolve(); wake = Promise.withResolvers<void>(); };\n",
    "  void (async () => {\n",
    "    let inBuf = '';\n",
    "    for await (const chunk of origIter()) {\n",
    "      inBuf += Buffer.from(chunk).toString('utf8');\n",
    "      for (let i = inBuf.indexOf('\\n'); i >= 0; i = inBuf.indexOf('\\n')) {\n",
    "        const line = inBuf.slice(0, i);\n",
    "        inBuf = inBuf.slice(i + 1);\n",
    "        const m = log('in', line);\n",
    "        if (holdDir && !heldOnce && m?.method === 'authResult' && m?.status === 'changed') {\n",
    "          heldOnce = true; pendingHeld++;\n",
    "          writeFileSync(join(holdDir, 'first-late-changed'), '', {flag: 'wx'});\n",
    "          void (async () => {\n",
    "            const end = performance.now() + 26000;\n",
    "            while (!existsSync(join(holdDir, 'release-second-late')) && performance.now() < end) await Bun.sleep(5);\n",
    "            push(line + '\\n');\n",
    "            pendingHeld--; wake.resolve(); wake = Promise.withResolvers<void>();\n",
    "          })();\n",
    "        } else { push(line + '\\n'); }\n",
    "      }\n",
    "    }\n",
    "    ended = true; wake.resolve(); wake = Promise.withResolvers<void>();\n",
    "  })();\n",
    "  while (!ended || pendingHeld > 0 || queue.length > 0) {\n",
    "    if (queue.length > 0) yield queue.shift()!;\n",
    "    else await wake.promise;\n",
    "  }\n",
    "});\n",
    "await import(process.env.MOEPIE_TEST_MAIN!);\n",
);

async fn launch_host(
    case: &Case,
    home: &TestSandbox,
    (file, options): (&std::path::Path, serde_json::Value),
    log: Logs,
    trace: bool,
) -> (Host, Arc<Snapshot>, Listed) {
    let env = Environment {
        root: case.root.clone(),
        cache: home.path("cache"),
        vars: home.environment(),
    };
    let exe = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
    let mut launch = env
        .launch(
            exe.clone(),
            Arc::new(move |line| log.lock().unwrap().push(line.into())),
        )
        .unwrap();
    if trace {
        let tracer = home.path("trace-auth.ts");
        fs::write(&tracer, TRACE_AUTH_WRAPPER).unwrap();
        let main = env.cache.join("plugin-host/v1/main.ts");
        let trace_file = case.control.join("auth-trace.jsonl");
        let hold_second = options.get("kind").and_then(|v| v.as_str()) == Some("two-peers");
        let control_copy = case.control.clone();
        let env_copy = env.clone();
        launch.command = Arc::new(move || {
            let mut cmd = env_copy
                .command(&exe, &env_copy.root)
                .env("MOEPIE_PLUGIN_PUBLIC_ONLY", "0")
                .env("MOEPIE_TEST_MAIN", &main)
                .env("MOEPIE_TEST_TRACE", &trace_file);
            if hold_second {
                cmd = cmd.env("MOEPIE_TEST_HOLD_SECOND_LATE", &control_copy);
            }
            cmd.arg("--no-install").arg(&tracer)
        });
    }
    let init = Init {
        plugins: vec![Plugin {
            spec: "seed".into(),
            target: file.to_str().unwrap().into(),
            options: Some(serde_json::from_value(options).unwrap()),
        }],
        directory: home.home().to_str().unwrap().into(),
        serial: true,
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        heavy_mb: 0,
        gateway: None,
    };
    let mut listing = Listed::new(&case.root, &init);
    let host = Host::new(launch, init);
    let snapshot = Arc::new(timeout(LIMIT, host.get()).await.unwrap().unwrap());
    assert!(snapshot.plugins.iter().all(|p| p.ok));
    assert!(listing.start(&host, Default::default(), Some(end())));
    listing.finish().await.unwrap();
    (host, snapshot, listing)
}

fn trace_events(case: &Case) -> Vec<serde_json::Value> {
    let Ok(text) = fs::read_to_string(case.control.join("auth-trace.jsonl")) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

async fn wait_trace(case: &Case, label: &str, pred: impl Fn(&[serde_json::Value]) -> bool) {
    timeout(LIMIT, async {
        loop {
            if pred(&trace_events(case)) {
                return;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing auth trace event: {label}"));
}

fn late_statuses(case: &Case) -> Vec<String> {
    let events = trace_events(case);
    let serials: Vec<u64> = events
        .iter()
        .filter(|e| e["type"] == "saveAuth" && e["kind"] == "late")
        .filter_map(|e| e["serial"].as_u64())
        .collect();
    serials
        .into_iter()
        .map(|s| {
            events
                .iter()
                .find(|e| e["method"] == "authResult" && e["serial"] == s)
                .and_then(|e| e["status"].as_str())
                .unwrap_or("missing")
                .to_owned()
        })
        .collect()
}

pub(super) async fn read_all(body: &mut rpc::Body) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = body.read(&mut buf).await.unwrap();
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

#[tokio::test]
async fn stream_set_after_first_token_deadline_saves() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        fs::write(
            case.root.join("plugin-auth.json"),
            json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}}).to_string(),
        )
        .unwrap();
        let home = TestSandbox::create();
        let file = home.path("stream.ts");
        fs::write(&file, STREAM_SOURCE).unwrap();
        let logs = Logs::default();
        let (host, snapshot, listing) =
            launch_file(case, &home, &file, json!({"id": "seed"}), logs.clone()).await;
        let binding = listing.current().serving("seed").unwrap().1.accounts[0]
            .binding
            .clone();
        let params = rpc::Fetch {
            provider: "seed".into(),
            account: "seed".into(),
            binding,
            method: "GET".into(),
            path: "/stream".into(),
            model: "demo".into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        let mut resp = snapshot
            .fetch(
                params,
                &[],
                |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        let text = String::from_utf8(read_all(&mut resp.body).await).unwrap();
        assert_eq!(text, "firstdone");
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-stream-refresh");
        assert_eq!(case.auth()["seed"]["access"], "synthetic-stream");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn pi_stream_modify_after_first_token_deadline_saves() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        fs::write(
            case.root.join("plugin-auth.json"),
            json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}}).to_string(),
        )
        .unwrap();
        let home = TestSandbox::create();
        for (name, src) in [
            ("pi-coding-agent", PI_RUNTIME),
            ("pi-ai", "export const getSupportedThinkingLevels = () => ['low'];"),
        ] {
            let dir = home.path("node_modules/@earendil-works").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("package.json"),
                json!({"name": format!("@earendil-works/{name}"), "main": "index.js"}).to_string(),
            )
            .unwrap();
            fs::write(dir.join("index.js"), src).unwrap();
        }
        let file = home.path("pi.ts");
        fs::write(&file, PI_PLUGIN).unwrap();
        let logs = Logs::default();
        let (host, snapshot, listing) = launch_file(case, &home, &file, json!({}), logs).await;
        let binding = listing.current().serving("seed").unwrap().1.accounts[0]
            .binding
            .clone();
        let params = rpc::Fetch {
            provider: "seed".into(),
            account: "seed".into(),
            binding,
            method: "POST".into(),
            path: "/v1/messages".into(),
            model: "demo".into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        let body = json!({"model":"demo","stream":true,"messages":[{"role":"user","content":"hi"}]})
            .to_string();
        let mut resp = snapshot
            .fetch(
                params,
                body.as_bytes(),
                |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        let payload = String::from_utf8(read_all(&mut resp.body).await).unwrap();
        assert!(payload.contains("first") && payload.contains("-done"), "{payload}");
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-pi-rotated");
        assert_eq!(case.auth()["seed"]["access"], "synthetic-pi-next");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn concurrent_late_sets_under_lock_write_once_without_expiring() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}});
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("double.ts");
        fs::write(&file, INTERLEAVE_SOURCE).unwrap();
        let logs = Logs::default();
        let (host, snapshot, listing) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "double"}),
            logs.clone(),
        )
        .await;
        let published = listing.current();
        let binding = published.serving("seed").unwrap().1.accounts[0]
            .binding
            .clone();
        let mut call = Box::pin(fetch(&snapshot, &binding, "/rotate"));
        tokio::select! {
            () = &mut call => panic!("ended too early"),
            () = case.wait("exchanged") => (),
        }
        drop(call);
        case.wait("aborted").await;
        let lock = FileLock::take(&case.root.join("plugin-auth.json.commit.lock"), Duration::ZERO)
            .unwrap();
        case.signal("release");
        sleep(Duration::from_millis(250)).await;
        // Barrier while the first write is still blocked on the commit lock:
        // the second concurrent set must stay queued and never emit `expired`.
        snapshot.providers(end()).await.unwrap();
        assert!(
            published.take_sign_in().is_empty(),
            "second late set emitted expired while first write was still pending"
        );
        drop(lock);
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("one-saved").exists());
        assert!(published.take_sign_in().is_empty());
        assert!(!case.lapsed());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-rotated");
        assert_eq!(case.auth()["seed"]["access"], "synthetic-next");
        let backup: serde_json::Value =
            serde_json::from_slice(&fs::read(case.root.join("plugin-auth.json.bak")).unwrap())
                .unwrap();
        assert_eq!(backup, initial);
        let log = logs.lock().unwrap();
        assert_eq!(
            log.iter().filter(|l| l.as_str() == "plugin_auth_late_saved").count(),
            1
        );
        assert_eq!(
            log.iter().filter(|l| l.as_str() == "plugin_auth_late_rejected").count(),
            1
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn late_retries_once_after_interleaved_peer_save() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({
            "seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"},
            "seed#peer":{"type":"oauth","access":"synthetic-peer","refresh":"synthetic-other","accountId":"peer"}
        });
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("interleave.ts");
        fs::write(&file, INTERLEAVE_SOURCE).unwrap();
        let logs = Logs::default();
        let (host, snapshot, listing) = launch_traced(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "single"}),
            logs.clone(),
        )
        .await;
        let published = listing.current();
        let accounts = &published.serving("seed").unwrap().1.accounts;
        let seed = accounts.iter().find(|r| r.key == "seed").unwrap();
        let peer = accounts.iter().find(|r| r.key == "seed#peer").unwrap();
        let mut call = Box::pin(fetch(&snapshot, &seed.binding, "/rotate"));
        tokio::select! {
            () = &mut call => panic!("ended too early"),
            () = case.wait("exchanged") => (),
        }
        drop(call);
        case.wait("aborted").await;
        let lock = FileLock::take(&case.root.join("plugin-auth.json.commit.lock"), Duration::ZERO)
            .unwrap();
        let peer_call = tokio::spawn({
            let snapshot = snapshot.clone();
            let binding = peer.binding.clone();
            async move { fetch(&snapshot, &binding, "/peer").await }
        });
        wait_trace(case, "peer saveAuth queued", |ev| {
            ev.iter()
                .any(|e| e["type"] == "saveAuth" && e["key"] == "seed#peer")
        })
        .await;
        case.signal("release");
        wait_trace(case, "first late saveAuth queued", |ev| {
            ev.iter()
                .any(|e| e["type"] == "saveAuth" && e["kind"] == "late")
        })
        .await;
        drop(lock);
        peer_call.await.unwrap();
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("saved").exists());
        assert_eq!(late_statuses(case), ["changed", "ok"]);
        assert!(published.take_sign_in().is_empty());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-rotated");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-peer-updated");
        let log = logs.lock().unwrap();
        let categories: Vec<_> = log
            .iter()
            .filter(|l| l.starts_with("plugin_auth_late_"))
            .map(String::as_str)
            .collect();
        assert_eq!(categories, ["plugin_auth_late_saved"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn late_retries_once_after_transient_busy() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}});
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("busy.ts");
        fs::write(&file, INTERLEAVE_SOURCE).unwrap();
        let logs = Logs::default();
        let (host, snapshot, listing) = launch_traced(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "single"}),
            logs.clone(),
        )
        .await;
        let published = listing.current();
        let binding = published.serving("seed").unwrap().1.accounts[0]
            .binding
            .clone();
        let mut call = Box::pin(fetch(&snapshot, &binding, "/rotate"));
        tokio::select! {
            () = &mut call => panic!("ended too early"),
            () = case.wait("exchanged") => (),
        }
        drop(call);
        case.wait("aborted").await;
        let lock = FileLock::take(&case.root.join("plugin-auth.json.commit.lock"), Duration::ZERO)
            .unwrap();
        case.signal("release");
        wait_trace(case, "first late busy receipt", |ev| {
            ev.iter()
                .any(|e| e["method"] == "authResult" && e["status"] == "busy")
        })
        .await;
        drop(lock);
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("saved").exists());
        assert_eq!(late_statuses(case), ["busy", "ok"]);
        assert!(published.take_sign_in().is_empty());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-rotated");
        let log = logs.lock().unwrap();
        let categories: Vec<_> = log
            .iter()
            .filter(|l| l.starts_with("plugin_auth_late_"))
            .map(String::as_str)
            .collect();
        assert_eq!(categories, ["plugin_auth_late_saved"]);
    })
    .await
    .unwrap();
}

async fn queue_peer_before_late(
    case: &Case,
    snapshot: &Arc<Snapshot>,
    peer_binding: String,
    round: usize,
    release_signal: &str,
) {
    let lock = FileLock::take(
        &case.root.join("plugin-auth.json.commit.lock"),
        Duration::ZERO,
    )
    .unwrap();
    let peer = tokio::spawn({
        let snapshot = snapshot.clone();
        async move { fetch(&snapshot, &peer_binding, "/peer").await }
    });
    wait_trace(case, "peer saveAuth queued", |ev| {
        ev.iter()
            .filter(|e| e["type"] == "saveAuth" && e["key"] == "seed#peer")
            .count()
            >= round
    })
    .await;
    case.signal(release_signal);
    wait_trace(case, "late saveAuth queued", |ev| {
        ev.iter()
            .filter(|e| e["type"] == "saveAuth" && e["kind"] == "late")
            .count()
            >= round
    })
    .await;
    drop(lock);
    peer.await.unwrap();
}

#[tokio::test]
async fn late_exhausted_by_two_interleaved_peer_saves_emits_expired() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({
            "seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"},
            "seed#peer":{"type":"oauth","access":"synthetic-peer","refresh":"synthetic-other","accountId":"peer"}
        });
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("two-peers.ts");
        fs::write(&file, INTERLEAVE_SOURCE).unwrap();
        let (host, snapshot, listing) = launch_traced(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "two-peers"}),
            Logs::default(),
        )
        .await;
        let published = listing.current();
        let accounts = &published.serving("seed").unwrap().1.accounts;
        let seed = accounts.iter().find(|r| r.key == "seed").unwrap();
        let peer = accounts.iter().find(|r| r.key == "seed#peer").unwrap();
        let mut call = Box::pin(fetch(&snapshot, &seed.binding, "/rotate"));
        tokio::select! {
            () = &mut call => panic!("ended too early"),
            () = case.wait("exchanged") => (),
        }
        drop(call);
        case.wait("aborted").await;
        queue_peer_before_late(case, &snapshot, peer.binding.clone(), 1, "release").await;
        case.wait("first-late-changed").await;
        let providers2 = snapshot.providers(end()).await.unwrap();
        let peer_binding2 = providers2[0]
            .accounts
            .iter()
            .find(|r| r.key == "seed#peer")
            .unwrap()
            .binding
            .clone();
        queue_peer_before_late(case, &snapshot, peer_binding2, 2, "release-second-late").await;
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("refused").exists());
        assert!(!case.control.join("saved").exists());
        assert_eq!(late_statuses(case), ["changed", "changed"]);
        let notices = published.take_sign_in();
        assert_eq!(
            notices.len(),
            1,
            "exhausting late retries via unrelated-seat saves must still emit 1 expired notice"
        );
        assert_eq!(notices[0].said, SignIn::Expired);
        assert!(
            published
                .note_sign_in(&case.root, Arc::new(SystemClock), &notices[0], || true)
                .unwrap()
        );
        assert!(case.lapsed());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-refresh");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-peer-updated-2");
    })
    .await
    .unwrap();
}
