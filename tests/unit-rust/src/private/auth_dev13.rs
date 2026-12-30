//! Dev16 single-host per-seat login generation isolation regressions:
//! - Same-host active `client.auth.set` rejected after same-byte re-login
//! - Same-host streaming Pi `piSeat.modify` rejected after same-byte re-login
//! - Same-host `sign_out` bumps generation even if identical bytes return
//! - Same-host concurrent write-queue race (`Step::Queued` #1/#2) rejected inside `Job::claim()`
//! - Same-host renewal skips vendor `refresh` hook when same-byte re-login wins `lockRenew`
//! - Unrelated seat Y same-byte re-login never rejects seat X `set`, `piSeat.modify`, or renewal
use super::extra::{launch_file, read_all};
use super::*;
use crate::{
    fs_store::FileLock,
    plugins::{
        ErrorCode,
        credentials::{OBSERVER, Step},
    },
    proc::Command,
};
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};

const SEAT_X_LOGIN: &str = r#"{"type":"oauth","refresh":"synthetic-refresh","access":"synthetic-old","accountId":"seat-x"}"#;
const SEAT_Y_LOGIN: &str = r#"{"type":"oauth","refresh":"synthetic-other","access":"synthetic-peer","accountId":"seat-y"}"#;

const DEV16_SET_SOURCE: &str = r#"
    import { existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    export default ({client}, {control, id}) => {
        const mark = (name, text = '') => writeFileSync(join(control, name), text, {flag: 'wx'});
        const errCode = e => (e && typeof e === 'object' && 'code' in e && e.code) ? String(e.code) : String(e);
        async function wait(name) {
            const end = performance.now() + 26000;
            while (!existsSync(join(control, name))) {
                if (performance.now() >= end) throw new Error('missing ' + name);
                await Bun.sleep(5);
            }
        }
        return {
            provider: {id, models() { return {demo: {}}; }},
            auth: {
                provider: id,
                methods: [
                    {
                        type: 'oauth',
                        authorize() {
                            return {
                                method: 'auto',
                                callback: () => ({
                                    type: 'success',
                                    access: 'synthetic-old',
                                    refresh: 'synthetic-refresh',
                                    accountId: 'seat-x',
                                }),
                            };
                        },
                    },
                    {
                        type: 'oauth',
                        authorize() {
                            return {
                                method: 'auto',
                                callback: () => ({
                                    type: 'success',
                                    access: 'synthetic-peer',
                                    refresh: 'synthetic-other',
                                    accountId: 'seat-y',
                                }),
                            };
                        },
                    },
                    {
                        type: 'oauth',
                        authorize() {
                            return {
                                method: 'auto',
                                callback: () => ({
                                    type: 'success',
                                    access: 'synthetic-old',
                                    refresh: 'synthetic-refresh',
                                    expires: 1,
                                    accountId: 'seat-x',
                                }),
                            };
                        },
                    },
                ],
                async refresh(stored) {
                    const slotTag = stored.accountId === 'seat-y' ? 'peer-refresh-started' : 'refresh-started';
                    mark(slotTag);
                    if (stored.accountId !== 'seat-y') await wait('finish-refresh');
                    return {
                        ...stored,
                        access: stored.accountId === 'seat-y' ? 'synthetic-y-renewed' : 'synthetic-x-renewed',
                        refresh: stored.accountId === 'seat-y' ? 'synthetic-y-renew-rot' : 'synthetic-x-renew-rot',
                        expires: 4102444800000,
                    };
                },
                loader(get) {
                    return {baseURL: 'https://dev16.invalid', async fetch(url) {
                        const old = await get();
                        if (url.endsWith('/renew-only')) {
                            return new Response(old.access ?? '', {status: 200});
                        }
                        mark('selected');
                        await wait('do-set');
                        try {
                            await client.auth.set({
                                id,
                                body: {...old, access: 'synthetic-x-next', refresh: 'synthetic-x-rotated'},
                            });
                            mark('saved');
                        } catch (e) { mark('refused', errCode(e)); }
                        return new Response(null);
                    }};
                },
            },
        };
    };
"#;

const DEV16_PI_RUNTIME: &str = r#"
    import { existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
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
            const control = this.getProvider(id).control;
            const mark = name => writeFileSync(join(control, name), '', {flag: 'wx'});
            yield {type: 'start', partial: {usage: {input: 1, output: 0}}};
            yield {type: 'text_delta', delta: 'head'};
            mark('selected');
            const end = performance.now() + 26000;
            while (!existsSync(join(control, 'do-set'))) {
                if (performance.now() >= end) throw new Error('missing do-set');
                await Bun.sleep(5);
            }
            try {
                await this.credentials.modify(id, async c => ({
                    ...c,
                    access: 'synthetic-pi-x-next',
                    refresh: 'synthetic-pi-x-rotated',
                }));
                mark('saved');
            } catch (e) {
                const code = (e && typeof e === 'object' && 'code' in e && e.code) ? String(e.code) : String(e);
                writeFileSync(join(control, 'refused'), code, {flag: 'wx'});
            }
            yield {type: 'text_delta', delta: '-done'};
            yield {type: 'done', reason: 'stop', message: {content: [{type: 'text', text: 'head-done'}], usage: {input: 1, output: 2}}};
        }
    }
"#;

const TRACE_WRAPPER: &str = r#"
    import { appendFileSync } from 'node:fs';
    const out = process.env.MOEPIE_TEST_TRACE!;
    const log = (dir: string, line: string) => {
        try {
            const m = JSON.parse(line);
            if (m.type === 'saveAuth') {
                appendFileSync(out, JSON.stringify({dir, type: m.type, kind: m.kind, key: m.change?.key, serial: m.serial}) + '\n');
            } else if (m.method === 'authResult') {
                appendFileSync(out, JSON.stringify({dir, method: m.method, status: m.status, serial: m.serial}) + '\n');
            } else if (m.type === 'reserveAuth') {
                appendFileSync(out, JSON.stringify({dir, type: m.type, id: m.id, ticket: m.ticket, key: m.key}) + '\n');
            } else if (m.method === 'authReserved') {
                appendFileSync(out, JSON.stringify({dir, method: m.method, id: m.id, ticket: m.ticket, granted: m.granted}) + '\n');
            } else if (m.method === 'fetch') {
                appendFileSync(out, JSON.stringify({dir, method: m.method, id: m.id}) + '\n');
            } else if (m.type === 'renewing') {
                appendFileSync(out, JSON.stringify({dir, type: m.type, count: m.count}) + '\n');
            }
        } catch {}
    };
    let outBuf = '';
    const origOut = process.stdout.write.bind(process.stdout);
    process.stdout.write = ((chunk, ...rest) => {
        outBuf += typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf8');
        for (let i = outBuf.indexOf('\n'); i >= 0; i = outBuf.indexOf('\n')) {
            log('out', outBuf.slice(0, i));
            outBuf = outBuf.slice(i + 1);
        }
        return origOut(chunk, ...rest);
    }) as typeof process.stdout.write;
    let inBuf = '';
    const origIter = process.stdin[Symbol.asyncIterator].bind(process.stdin);
    process.stdin[Symbol.asyncIterator] = (async function*() {
        for await (const chunk of origIter()) {
            inBuf += Buffer.from(chunk).toString('utf8');
            for (let i = inBuf.indexOf('\n'); i >= 0; i = inBuf.indexOf('\n')) {
                log('in', inBuf.slice(0, i));
                inBuf = inBuf.slice(i + 1);
            }
            yield chunk;
        }
    });
    await import(process.env.MOEPIE_TEST_MAIN!);
"#;

fn write_two_seats(case: &Case) {
    let body = format!("{{\n  \"seed\": {SEAT_X_LOGIN},\n  \"seed#peer\": {SEAT_Y_LOGIN}\n}}\n");
    fs::write(case.root.join("plugin-auth.json"), body).unwrap();
}

fn binding_of(listing: &Listed, key: &str) -> String {
    listing
        .current()
        .serving("seed")
        .unwrap()
        .1
        .accounts
        .iter()
        .find(|r| r.key == key)
        .unwrap()
        .binding
        .clone()
}

async fn inventory_binding(snap: &Snapshot, key: &str) -> String {
    let inv = snap
        .list(
            rpc::ListingRoutes {
                inventory: true,
                ..Default::default()
            },
            end(),
        )
        .await
        .unwrap();
    inv[0]
        .accounts
        .iter()
        .find(|r| r.key == key)
        .unwrap()
        .binding
        .clone()
}

async fn prepare_oauth_login(
    snapshot: &Snapshot,
    account: &str,
    binding: &str,
    index: u32,
) -> String {
    let challenge = snapshot
        .authorize(
            rpc::login::Form {
                provider: "seed".into(),
                account: account.into(),
                binding: binding.into(),
                proxy: "direct".into(),
                index,
                ..Default::default()
            },
            end(),
        )
        .await
        .unwrap();
    snapshot
        .callback(challenge.handle, rpc::login::Callback::Auto, end())
        .await
        .unwrap()
        .handle
}

async fn oauth_relogin(snapshot: &Snapshot, account: &str, binding: &str, index: u32) -> String {
    let handle = prepare_oauth_login(snapshot, account, binding, index).await;
    snapshot.commit_login(handle, end()).await.unwrap()
}

async fn pi_relogin(snapshot: &Snapshot, account: &str, binding: &str) -> String {
    let attempt = snapshot.pi_attempt().unwrap();
    let challenge = snapshot
        .authorize(
            rpc::login::Form {
                provider: "seed".into(),
                account: account.into(),
                binding: binding.into(),
                proxy: "direct".into(),
                index: 0,
                attempt: Some(attempt),
                ..Default::default()
            },
            end(),
        )
        .await
        .unwrap();
    let prepared = snapshot
        .callback(challenge.handle, rpc::login::Callback::Auto, end())
        .await
        .unwrap();
    snapshot.commit_login(prepared.handle, end()).await.unwrap()
}

fn install_pi(home: &TestSandbox, control: &std::path::Path) -> PathBuf {
    for (name, src) in [
        ("pi-coding-agent", DEV16_PI_RUNTIME),
        (
            "pi-ai",
            "export const getSupportedThinkingLevels = () => ['low'];",
        ),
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
    let pi_plugin = format!(
        "import {{ existsSync }} from 'node:fs';\n\
         import {{ join }} from 'node:path';\n\
         import {{ createEventBus }} from '@earendil-works/pi-coding-agent';\n\
         void createEventBus;\n\
         const control = {};\n\
         export default pi => {{\n\
           pi.registerProvider('seed', {{\n\
             name: 'Pi dev16',\n\
             control,\n\
             models: [{{id: 'demo', contextWindow: 10000, maxTokens: 1000}}],\n\
             auth: {{oauth: {{name: 'Pi', async login() {{\n\
               if (existsSync(join(control, 'login-peer'))) {{\n\
                 return {{access: 'synthetic-peer', refresh: 'synthetic-other', accountId: 'seat-y'}};\n\
               }}\n\
               return {{access: 'synthetic-old', refresh: 'synthetic-refresh', accountId: 'seat-x'}};\n\
             }}}}}},\n\
           }});\n\
         }};\n",
        serde_json::to_string(control).unwrap()
    );
    let file = home.path("pi_dev16.ts");
    fs::write(&file, pi_plugin).unwrap();
    file
}

fn build_init(file: &std::path::Path, home: &TestSandbox, options: serde_json::Value) -> Init {
    Init {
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
    }
}

async fn launch_traced_host(
    case: &Case,
    home: &TestSandbox,
    (file, options): (&std::path::Path, serde_json::Value),
    trace_file: PathBuf,
    start_listing: bool,
) -> (Host, Arc<Snapshot>, Listed) {
    let env = Environment {
        root: case.root.clone(),
        cache: home.path("cache"),
        vars: home.environment(),
    };
    let exe = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
    let mut launch = env.launch(exe.clone(), Arc::new(|_| {})).unwrap();
    let wrapper = home.path("trace-dev16.ts");
    fs::write(&wrapper, TRACE_WRAPPER).unwrap();
    let main = env.cache.join("plugin-host/v1/main.ts");
    let env_copy = env.clone();
    launch.command = Arc::new(move || {
        env_copy
            .command(&exe, &env_copy.root)
            .env("MOEPIE_PLUGIN_PUBLIC_ONLY", "0")
            .env("MOEPIE_TEST_MAIN", &main)
            .env("MOEPIE_TEST_TRACE", &trace_file)
            .arg("--no-install")
            .arg(&wrapper)
    });
    let init = build_init(file, home, options);
    let mut listing = Listed::new(&case.root, &init);
    let host = Host::new(launch, init);
    let snapshot = Arc::new(timeout(LIMIT, host.get()).await.unwrap().unwrap());
    assert!(snapshot.plugins.iter().all(|p| p.ok));
    if start_listing {
        assert!(listing.start(&host, Default::default(), Some(end())));
        listing.finish().await.unwrap();
    }
    (host, snapshot, listing)
}

async fn wait_trace(path: &std::path::Path, needle: &str) {
    timeout(Duration::from_secs(10), async {
        loop {
            if fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .any(|l| l.contains(needle))
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing trace entry: {needle}"));
}

async fn fetch_text(
    snap: &Arc<Snapshot>,
    account: &str,
    binding: &str,
    path: &str,
) -> Result<String, rpc::Error> {
    let params = rpc::Fetch {
        provider: "seed".into(),
        account: account.into(),
        binding: binding.into(),
        method: "GET".into(),
        path: path.into(),
        model: "demo".into(),
        proxy: "direct".into(),
        ..Default::default()
    };
    let mut resp = snap
        .fetch(
            params,
            &[],
            |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
            end(),
        )
        .await?;
    Ok(String::from_utf8(read_all(&mut resp.body).await).unwrap())
}

#[tokio::test]
async fn same_host_same_byte_relogin_rejects_active_set() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seats(case);
        let home = TestSandbox::create();
        let file = home.path("dev16_a.ts");
        fs::write(&file, DEV16_SET_SOURCE).unwrap();
        let (host, snap, list) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        let seat_x = binding_of(&list, "seed");
        let auth_path = case.root.join("plugin-auth.json");
        let before_raw = fs::read(&auth_path).unwrap();
        let call = tokio::spawn({
            let snap = snap.clone();
            async move { fetch(&snap, &seat_x, "/rotate").await }
        });
        case.wait("selected").await;
        let saved = oauth_relogin(&snap, "seed", &binding_of(&list, "seed"), 0).await;
        assert_eq!(saved, "seed");
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
        case.signal("do-set");
        call.await.unwrap();
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(
            fs::read_to_string(case.control.join("refused")).unwrap(),
            "account_changed"
        );
        assert!(!case.control.join("saved").exists());
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn same_host_same_byte_relogin_rejects_pi_modify() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seats(case);
        let home = TestSandbox::create();
        let file = install_pi(&home, &case.control);
        let (host, snap, list) = launch_file(case, &home, &file, json!({}), Logs::default()).await;
        let seat_x = binding_of(&list, "seed");
        let params = rpc::Fetch {
            provider: "seed".into(),
            account: "seed".into(),
            binding: seat_x.clone(),
            method: "POST".into(),
            path: "/v1/messages".into(),
            model: "demo".into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        let body =
            json!({"model":"demo","stream":true,"messages":[{"role":"user","content":"hi"}]})
                .to_string();
        let mut resp = snap
            .fetch(
                params,
                body.as_bytes(),
                |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
                end(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        case.wait("selected").await;
        let auth_path = case.root.join("plugin-auth.json");
        let before_raw = fs::read(&auth_path).unwrap();
        assert_eq!(pi_relogin(&snap, "seed", &seat_x).await, "seed");
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
        case.signal("do-set");
        let payload = String::from_utf8(read_all(&mut resp.body).await).unwrap();
        assert!(payload.contains("head") && payload.contains("-done"));
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(
            fs::read_to_string(case.control.join("refused")).unwrap(),
            "account_changed"
        );
        assert!(!case.control.join("saved").exists());
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn same_host_sign_out_bumps_generation_rejecting_active_set() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seats(case);
        let home = TestSandbox::create();
        let file = home.path("dev16_c.ts");
        fs::write(&file, DEV16_SET_SOURCE).unwrap();
        let (host, snap, list) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        let seat_x = binding_of(&list, "seed");
        let auth_path = case.root.join("plugin-auth.json");
        let before_raw = fs::read(&auth_path).unwrap();
        let call = tokio::spawn({
            let snap = snap.clone();
            let seat_x = seat_x.clone();
            async move { fetch(&snap, &seat_x, "/rotate").await }
        });
        case.wait("selected").await;
        snap.sign_out(
            rpc::Target {
                provider: "seed".into(),
                account: "seed".into(),
                binding: seat_x,
                proxy: "direct".into(),
                global: None,
            },
            end(),
        )
        .await
        .unwrap();
        assert!(case.auth().get("seed").is_none());
        // Verify signOut itself incremented generation: restoring identical bytes
        // keeps row revision equal, yet the pre-signOut in-flight set must fail.
        fs::write(&auth_path, &before_raw).unwrap();
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
        case.signal("do-set");
        call.await.unwrap();
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(
            fs::read_to_string(case.control.join("refused")).unwrap(),
            "account_changed"
        );
        assert!(!case.control.join("saved").exists());
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
    })
    .await
    .unwrap();
}

const QUEUE_CASE_ENV: &str = "MOEPIE_DEV16_QUEUE_CASE";

struct QueueWatch {
    root: PathBuf,
    control: PathBuf,
    queued: AtomicUsize,
}

static QUEUE_WATCH: OnceLock<QueueWatch> = OnceLock::new();

fn observe_queued(root: &std::path::Path, step: Step) {
    if matches!(step, Step::Queued)
        && let Some(w) = QUEUE_WATCH.get()
        && (w.root == root || root.canonicalize().is_ok_and(|p| p == w.root))
    {
        let n = w.queued.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = fs::File::create_new(w.control.join(format!("queued-{n}")));
    }
}

fn assert_set_changed_in_trace(trace: &std::path::Path) {
    let entries: Vec<serde_json::Value> = fs::read_to_string(trace)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let set_serial = entries
        .iter()
        .find(|e| e["type"] == "saveAuth" && e["kind"] == "set")
        .expect("missing saveAuth(set) in trace")["serial"]
        .as_u64()
        .unwrap();
    let status = entries
        .iter()
        .find(|e| e["method"] == "authResult" && e["serial"].as_u64() == Some(set_serial))
        .expect("missing authResult for set serial")["status"]
        .as_str()
        .unwrap();
    assert_eq!(
        status, "changed",
        "queued stale set must receive status=changed (not busy)"
    );
}

#[tokio::test]
async fn dev16_queue_worker() {
    let Ok(case_home) = env::var(QUEUE_CASE_ENV) else {
        return;
    };
    timeout(LIMIT, async {
        let case = Case::open(&PathBuf::from(case_home));
        OBSERVER.set(observe_queued).unwrap();
        assert!(
            QUEUE_WATCH
                .set(QueueWatch {
                    root: case.root.canonicalize().unwrap(),
                    control: case.control.clone(),
                    queued: AtomicUsize::new(0),
                })
                .is_ok()
        );
        write_two_seats(&case);
        let auth_path = case.root.join("plugin-auth.json");
        let before_raw = fs::read(&auth_path).unwrap();
        let home = TestSandbox::create();
        let file = home.path("dev16_d2.ts");
        fs::write(&file, DEV16_SET_SOURCE).unwrap();
        let trace = case.control.join("d2-trace.jsonl");
        let (host, snap, list) = launch_traced_host(
            &case,
            &home,
            (&file, json!({"id": "seed", "control": case.control})),
            trace.clone(),
            true,
        )
        .await;
        let seat_x = binding_of(&list, "seed");
        let call = tokio::spawn({
            let snap = snap.clone();
            let seat_x = seat_x.clone();
            async move { fetch(&snap, &seat_x, "/rotate").await }
        });
        case.wait("selected").await;
        let handle = prepare_oauth_login(&snap, "seed", &seat_x, 0).await;
        // Hold OS FileLock so on the SAME host both Kind::Login and Kind::Set pass
        // Bun signIns (still 0) and Rust Scope::reserve/permit (still 0) and hit Step::Queued.
        let lock = FileLock::take(
            &case.root.join("plugin-auth.json.commit.lock"),
            Duration::ZERO,
        )
        .unwrap();
        let login_task = tokio::spawn({
            let snap = snap.clone();
            async move { snap.commit_login(handle, end()).await }
        });
        case.wait("queued-1").await;
        case.signal("do-set");
        case.wait("queued-2").await;
        let mid = fs::read_to_string(&trace).unwrap_or_default();
        assert!(
            !mid.contains(r#""method":"authResult""#),
            "expected both login and set queued behind FileLock: {mid}"
        );
        drop(lock);
        assert_eq!(login_task.await.unwrap().unwrap(), "seed");
        call.await.unwrap();
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_set_changed_in_trace(&trace);
        assert_eq!(
            fs::read_to_string(case.control.join("refused")).unwrap(),
            "account_changed",
            "plugin must catch exact account_changed error"
        );
        assert!(!case.control.join("saved").exists());
        assert_eq!(
            fs::read(&auth_path).unwrap(),
            before_raw,
            "plugin-auth.json must stay byte-for-byte identical"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn same_host_queue_concurrent_login_rejects_queued_stale_set() {
    let rig = Rig::new();
    let case_home = rig.case.root.parent().unwrap();
    let suffix = module_path!().split_once("::").unwrap().1;
    let test = format!("{suffix}::dev16_queue_worker");
    let mut cmd = Command::new(env::current_exe().unwrap())
        .env(QUEUE_CASE_ENV, case_home)
        .args(["--exact", &test, "--nocapture"])
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    if let Some(bun) = env::var_os("MOEPIE_TEST_BUN") {
        cmd = cmd.env("MOEPIE_TEST_BUN", bun);
    }
    let mut child = cmd.spawn().unwrap();
    let status = timeout(LIMIT, child.wait()).await.unwrap().unwrap();
    assert!(status.success(), "dev16_queue_worker subprocess failed");
}

#[tokio::test]
async fn same_host_same_byte_relogin_skips_vendor_refresh() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let auth_path = case.root.join("plugin-auth.json");
        let initial = "{\n  \"seed\": {\"type\":\"oauth\",\"refresh\":\"synthetic-refresh\",\"access\":\"synthetic-old\",\"expires\":1,\"accountId\":\"seat-x\"},\n  \"seed#peer\": {\"type\":\"oauth\",\"refresh\":\"synthetic-other\",\"access\":\"synthetic-peer\",\"expires\":1,\"accountId\":\"seat-y\"}\n}\n";
        fs::write(&auth_path, initial).unwrap();
        let before_raw = fs::read(&auth_path).unwrap();
        let home = TestSandbox::create();
        let file = home.path("dev16_refresh.ts");
        fs::write(&file, DEV16_SET_SOURCE).unwrap();
        let trace = case.control.join("refresh-trace.jsonl");
        let (host, snap, _) = launch_traced_host(
            case,
            &home,
            (&file, json!({"id": "seed", "control": case.control})),
            trace.clone(),
            false,
        )
        .await;
        let seat_x = inventory_binding(&snap, "seed").await;
        let seat_y = inventory_binding(&snap, "seed#peer").await;
        let handle = prepare_oauth_login(&snap, "seed", &seat_x, 2).await;
        // Hold FileLock while saveLogin holds lockRenew on "seed", then start a Fetch
        // on "seed" so it passes Accounts.select and blocks on lockRenew before reserveAuth.
        let lock = FileLock::take(
            &case.root.join("plugin-auth.json.commit.lock"),
            Duration::ZERO,
        )
        .unwrap();
        let login_task = tokio::spawn({
            let snap = snap.clone();
            async move { snap.commit_login(handle, end()).await }
        });
        wait_trace(&trace, r#""kind":"login""#).await;
        let stale_call = tokio::spawn({
            let snap = snap.clone();
            async move { fetch_text(&snap, "seed", &seat_x, "/renew-only").await }
        });
        wait_trace(&trace, r#""method":"fetch""#).await;
        wait_trace(&trace, r#""type":"renewing","count":1"#).await;
        drop(lock);
        assert_eq!(login_task.await.unwrap().unwrap(), "seed");
        let stale_res = stale_call.await.unwrap();
        assert_eq!(
            stale_res,
            Err(rpc::Error::Operation(ErrorCode::Cancelled)),
            "stale refresh call must fail with exact cancelled code after same-byte re-login: {stale_res:?}"
        );
        assert!(
            !case.control.join("refresh-started").exists(),
            "stale same-host call must not enter vendor refresh hook"
        );
        assert_eq!(fs::read(&auth_path).unwrap(), before_raw);
        // Unrelated seat Y and fresh seat X binding both renew normally.
        case.signal("finish-refresh");
        assert_eq!(
            fetch_text(&snap, "seed#peer", &seat_y, "/renew-only")
                .await
                .unwrap(),
            "synthetic-y-renewed"
        );
        let seat_x_fresh = inventory_binding(&snap, "seed").await;
        assert_eq!(
            fetch_text(&snap, "seed", &seat_x_fresh, "/renew-only")
                .await
                .unwrap(),
            "synthetic-x-renewed"
        );
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["access"], "synthetic-x-renewed");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-y-renewed");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn other_seat_same_byte_relogin_allows_active_set() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seats(case);
        let home = TestSandbox::create();
        let file = home.path("dev16_e1.ts");
        fs::write(&file, DEV16_SET_SOURCE).unwrap();
        let (host, snap, list) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        let seat_x = binding_of(&list, "seed");
        let seat_y = binding_of(&list, "seed#peer");
        let call = tokio::spawn({
            let snap = snap.clone();
            async move { fetch(&snap, &seat_x, "/rotate").await }
        });
        case.wait("selected").await;
        assert_eq!(
            oauth_relogin(&snap, "seed#peer", &seat_y, 1).await,
            "seed#peer"
        );
        case.signal("do-set");
        call.await.unwrap();
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert!(case.control.join("saved").exists());
        assert_eq!(case.auth()["seed"]["access"], "synthetic-x-next");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-peer");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn other_seat_same_byte_relogin_allows_pi_modify() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seats(case);
        let home = TestSandbox::create();
        let file = install_pi(&home, &case.control);
        let (host, snap, list) = launch_file(case, &home, &file, json!({}), Logs::default()).await;
        let seat_x = binding_of(&list, "seed");
        let seat_y = binding_of(&list, "seed#peer");
        let params = rpc::Fetch {
            provider: "seed".into(),
            account: "seed".into(),
            binding: seat_x,
            method: "POST".into(),
            path: "/v1/messages".into(),
            model: "demo".into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        let body =
            json!({"model":"demo","stream":true,"messages":[{"role":"user","content":"hi"}]})
                .to_string();
        let mut resp = snap
            .fetch(
                params,
                body.as_bytes(),
                |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
                end(),
            )
            .await
            .unwrap();
        case.wait("selected").await;
        case.signal("login-peer");
        assert_eq!(pi_relogin(&snap, "seed#peer", &seat_y).await, "seed#peer");
        case.signal("do-set");
        let _ = read_all(&mut resp.body).await;
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert!(case.control.join("saved").exists());
        assert_eq!(case.auth()["seed"]["access"], "synthetic-pi-x-next");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-peer");
    })
    .await
    .unwrap();
}

async fn launch_raw_host(
    case: &Case,
    home: &TestSandbox,
    file: &std::path::Path,
    options: serde_json::Value,
) -> (Host, Arc<Snapshot>) {
    let env = Environment {
        root: case.root.clone(),
        cache: home.path("cache"),
        vars: home.environment(),
    };
    let exe = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
    let launch = env.launch(exe, Arc::new(|_| {})).unwrap();
    let init = build_init(file, home, options);
    let host = Host::new(launch, init);
    let snapshot = Arc::new(timeout(LIMIT, host.get()).await.unwrap().unwrap());
    assert!(snapshot.plugins.iter().all(|p| p.ok));
    (host, snapshot)
}

#[tokio::test]
async fn other_seat_same_byte_relogin_allows_renewal() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({
            "seed": {"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","expires":1,"accountId":"seat-x"},
            "seed#peer": {"type":"oauth","access":"synthetic-peer","refresh":"synthetic-other","accountId":"seat-y"},
        });
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("dev16_e3.ts");
        fs::write(&file, DEV16_SET_SOURCE).unwrap();
        let (host, snap) = launch_raw_host(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control}),
        )
        .await;
        let seat_x = inventory_binding(&snap, "seed").await;
        let seat_y = inventory_binding(&snap, "seed#peer").await;
        let renew_task = tokio::spawn({
            let snap = snap.clone();
            async move { fetch_text(&snap, "seed", &seat_x, "/renew-only").await.unwrap() }
        });
        case.wait("refresh-started").await;
        assert_eq!(oauth_relogin(&snap, "seed#peer", &seat_y, 1).await, "seed#peer");
        case.signal("finish-refresh");
        let body = renew_task.await.unwrap();
        assert_eq!(body, "synthetic-x-renewed");
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["access"], "synthetic-x-renewed");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-peer");
    })
    .await
    .unwrap();
}
