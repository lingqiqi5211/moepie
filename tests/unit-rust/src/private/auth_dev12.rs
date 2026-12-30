//! Dev12 two-host regressions: saving seat Y from host B must never block
//! host A's active ordinary `set` or `piSeat.modify` on seat X.
use super::extra::{launch_file, read_all};
use super::*;

const TWO_HOST_SET_SOURCE: &str = r#"
    import { existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    export default ({client}, {control, id}) => {
        const mark = name => writeFileSync(join(control, name), '', {flag: 'wx'});
        async function wait(name) {
            const end = performance.now() + 26000;
            while (!existsSync(join(control, name))) {
                if (performance.now() >= end) throw new Error('missing ' + name);
                await Bun.sleep(5);
            }
        }
        return {
            provider: {id, models() { return {demo: {}}; }},
            auth: {provider: id, loader(get) {
                return {baseURL: 'https://dev12.invalid', async fetch(url) {
                    const old = await get();
                    if (url.endsWith('/peer')) {
                        await client.auth.set({
                            id,
                            body: {...old, access: 'synthetic-y-updated', refresh: 'synthetic-y-rotated'},
                        });
                        return new Response(null);
                    }
                    mark('a-selected');
                    await wait('save-x');
                    try {
                        await client.auth.set({
                            id,
                            body: {...old, access: 'synthetic-x-next', refresh: 'synthetic-x-rotated'},
                        });
                        mark('a-saved');
                    } catch { mark('a-failed'); }
                    return new Response(null);
                }};
            }},
        };
    };
"#;

const TWO_HOST_PI_RUNTIME: &str = r#"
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
            mark('a-selected');
            const end = performance.now() + 26000;
            while (!existsSync(join(control, 'save-x'))) {
                if (performance.now() >= end) throw new Error('missing save-x');
                await Bun.sleep(5);
            }
            try {
                await this.credentials.modify(id, async c => ({
                    ...c,
                    access: 'synthetic-pi-x-next',
                    refresh: 'synthetic-pi-x-rotated',
                }));
                mark('a-saved');
            } catch { mark('a-failed'); }
            yield {type: 'text_delta', delta: '-done'};
            yield {type: 'done', reason: 'stop', message: {content: [{type: 'text', text: 'head-done'}], usage: {input: 1, output: 2}}};
        }
    }
"#;

fn write_two_seat_auth(case: &Case) {
    let initial = json!({
        "seed": {"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"seat-x"},
        "seed#peer": {"type":"oauth","access":"synthetic-peer","refresh":"synthetic-other","accountId":"seat-y"},
    });
    fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
}

#[tokio::test]
async fn cross_host_other_seat_save_allows_ordinary_set() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seat_auth(case);
        let home_a = TestSandbox::create();
        let home_b = TestSandbox::create();
        let file_a = home_a.path("host_a.ts");
        let file_b = home_b.path("host_b.ts");
        fs::write(&file_a, TWO_HOST_SET_SOURCE).unwrap();
        fs::write(&file_b, TWO_HOST_SET_SOURCE).unwrap();
        let (host_a, snap_a, list_a) = launch_file(
            case,
            &home_a,
            &file_a,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        let (host_b, snap_b, list_b) = launch_file(
            case,
            &home_b,
            &file_b,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        assert_ne!(snap_a.pid, snap_b.pid);
        let seat_x = list_a
            .current()
            .serving("seed")
            .unwrap()
            .1
            .accounts
            .iter()
            .find(|r| r.key == "seed")
            .unwrap()
            .binding
            .clone();
        let seat_y = list_b
            .current()
            .serving("seed")
            .unwrap()
            .1
            .accounts
            .iter()
            .find(|r| r.key == "seed#peer")
            .unwrap()
            .binding
            .clone();
        let call_a = tokio::spawn({
            let snap_a = snap_a.clone();
            async move { fetch(&snap_a, &seat_x, "/rotate").await }
        });
        case.wait("a-selected").await;
        fetch(&snap_b, &seat_y, "/peer").await;
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-y-updated");
        case.signal("save-x");
        call_a.await.unwrap();
        timeout(LIMIT, host_a.shutdown()).await.unwrap().unwrap();
        timeout(LIMIT, host_b.shutdown()).await.unwrap().unwrap();
        assert!(
            case.control.join("a-saved").exists(),
            "host A ordinary set was rejected after host B saved seat Y"
        );
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-x-rotated");
        assert_eq!(case.auth()["seed"]["access"], "synthetic-x-next");
        assert_eq!(case.auth()["seed#peer"]["refresh"], "synthetic-y-rotated");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-y-updated");
    })
    .await
    .unwrap();
}

fn install_pi_runtime(home: &TestSandbox, control: &std::path::Path) -> PathBuf {
    for (name, src) in [
        ("pi-coding-agent", TWO_HOST_PI_RUNTIME),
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
        "import {{ createEventBus }} from '@earendil-works/pi-coding-agent';\n\
         void createEventBus;\n\
         export default pi => {{\n\
           pi.registerProvider('seed', {{\n\
             name: 'Pi two-host',\n\
             control: {},\n\
             models: [{{id: 'demo', contextWindow: 10000, maxTokens: 1000}}],\n\
             auth: {{oauth: {{name: 'Pi', async login() {{ throw new Error('unused'); }}}}}},\n\
           }});\n\
         }};\n",
        serde_json::to_string(control).unwrap()
    );
    let file = home.path("pi_a.ts");
    fs::write(&file, pi_plugin).unwrap();
    file
}

#[tokio::test]
async fn cross_host_other_seat_save_allows_pi_modify() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        write_two_seat_auth(case);
        let home_a = TestSandbox::create();
        let home_b = TestSandbox::create();
        let file_a = install_pi_runtime(&home_a, &case.control);
        let file_b = home_b.path("host_b.ts");
        fs::write(&file_b, TWO_HOST_SET_SOURCE).unwrap();
        let (host_a, snap_a, list_a) =
            launch_file(case, &home_a, &file_a, json!({}), Logs::default()).await;
        let (host_b, snap_b, list_b) = launch_file(
            case,
            &home_b,
            &file_b,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        assert_ne!(snap_a.pid, snap_b.pid);
        let seat_x = list_a
            .current()
            .serving("seed")
            .unwrap()
            .1
            .accounts
            .iter()
            .find(|r| r.key == "seed")
            .unwrap()
            .binding
            .clone();
        let seat_y = list_b
            .current()
            .serving("seed")
            .unwrap()
            .1
            .accounts
            .iter()
            .find(|r| r.key == "seed#peer")
            .unwrap()
            .binding
            .clone();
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
        let mut resp = snap_a
            .fetch(
                params,
                body.as_bytes(),
                |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
                end(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        case.wait("a-selected").await;
        fetch(&snap_b, &seat_y, "/peer").await;
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-y-updated");
        case.signal("save-x");
        let payload = String::from_utf8(read_all(&mut resp.body).await).unwrap();
        assert!(
            payload.contains("head") && payload.contains("-done"),
            "{payload}"
        );
        timeout(LIMIT, host_a.shutdown()).await.unwrap().unwrap();
        timeout(LIMIT, host_b.shutdown()).await.unwrap().unwrap();
        assert!(
            case.control.join("a-saved").exists(),
            "host A Pi modify was rejected after host B saved seat Y"
        );
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-pi-x-rotated");
        assert_eq!(case.auth()["seed"]["access"], "synthetic-pi-x-next");
        assert_eq!(case.auth()["seed#peer"]["refresh"], "synthetic-y-rotated");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-y-updated");
    })
    .await
    .unwrap();
}
