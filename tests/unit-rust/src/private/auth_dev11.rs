//! Dev11 end-to-end regressions (with dev12 adjustments):
//! 1. Streaming `set` survives other-seat save.
//! 2. Unchanged `set` must not block a subsequent late rotation or lapse notice.
//! 3. Fast-failing `finishRotation` (A/B/C barrier) must keep prior queue dependency.
//! 4. Non-streaming calls (Usage/Checkin/Listing) with real binding send `reserveAuth`
//!    past `end`, get `granted: false` from Rust, and never enter `refresh`.
use super::extra::{launch_file, read_all};
use super::*;
use crate::fs_store::FileLock;
use crate::plugins::Failure;
use std::collections::BTreeMap;
use tokio::time::Instant;

const PEER_STREAM_SOURCE: &str = r#"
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
                return {baseURL: 'https://peerstream.invalid', async fetch(url) {
                    const old = await get();
                    if (url.endsWith('/peer')) {
                        await client.auth.set({id, body: {...old, access: 'synthetic-peer-updated'}});
                        return new Response(null);
                    }
                    const enc = new TextEncoder();
                    const body = new ReadableStream({
                        async start(controller) {
                            controller.enqueue(enc.encode('head'));
                            mark('ready');
                            await wait('do-set');
                            await client.auth.set({id, body: {...old, access: 'synthetic-next', refresh: 'synthetic-rotated'}});
                            mark('set-ok');
                            controller.enqueue(enc.encode('-end'));
                            controller.close();
                        },
                    });
                    return new Response(body, {status: 200});
                }};
            }},
        };
    };
"#;

const NOOP_AND_ABC_SOURCE: &str = r#"
    import { existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    export default ({client}, {control, id, kind}) => {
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
                return {baseURL: 'https://dev11.invalid', async fetch(_url, init) {
                    const old = await get();
                    if (kind === 'noop') {
                        // Unchanged set while live.
                        await client.auth.set({id, body: {...old}});
                        mark('noop-done');
                    }
                    init.signal.addEventListener('abort', () => mark('aborted'), {once: true});
                    mark('exchanged');
                    await wait('release');
                    const rotated = {...old, access: 'synthetic-next', refresh: 'synthetic-rotated'};
                    if (kind === 'abc') {
                        const a = client.auth.set({id, body: rotated});
                        const b = client.auth.remove({id}).then(() => mark('b-bad'), () => mark('b-failed'));
                        await b;
                        const c = client.auth.set({id, body: {...rotated, access: 'synthetic-next-2', refresh: 'synthetic-rotated-2'}})
                            .then(() => mark('c-ok'), () => mark('c-refused'));
                        await a.then(() => mark('a-ok'), () => mark('a-refused'));
                        await c;
                    } else {
                        try {
                            await client.auth.set({id, body: rotated});
                            mark('saved');
                        } catch { mark('refused'); }
                    }
                    mark('done');
                    return new Response(null);
                }};
            }},
        };
    };
"#;

const NON_STREAM_SOURCE: &str = r#"
    import { writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    export default (_ctx, {control, id}) => ({
        provider: {id, models() { return {demo: {}}; }},
        auth: {
            provider: id,
            async refresh(stored) {
                writeFileSync(join(control, 'refresh-entered'), '', {flag: 'a'});
                return {...stored, access: 'synthetic-refreshed', expires: 4102444800000};
            },
            async usage() { return {used: 1}; },
            async checkin() { return {ok: true}; },
        },
    });
"#;

const RESERVE_DELAY_WRAPPER: &str = r#"
    import { appendFileSync, existsSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    const out = process.env.MOEPIE_TEST_TRACE!;
    const control = process.env.MOEPIE_TEST_CONTROL!;
    const log = (dir: string, line: string): number | undefined => {
        try {
            const m = JSON.parse(line);
            if (m.type === 'reserveAuth') {
                appendFileSync(out, JSON.stringify({dir, type: m.type, id: m.id, ticket: m.ticket, key: m.key, binding: m.binding ?? null}) + '\n');
                return m.ticket;
            }
            if (m.method === 'authReserved') {
                appendFileSync(out, JSON.stringify({dir, method: m.method, id: m.id, ticket: m.ticket, granted: m.granted}) + '\n');
            }
        } catch {}
    };
    let outBuf = '';
    const origOut = process.stdout.write.bind(process.stdout);
    process.stdout.write = ((chunk, ...rest) => {
        const text = typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf8');
        outBuf += text;
        let heldTicket: number | undefined;
        for (let i = outBuf.indexOf('\n'); i >= 0; i = outBuf.indexOf('\n')) {
            const ticket = log('out', outBuf.slice(0, i));
            if (ticket !== undefined) heldTicket = ticket;
            outBuf = outBuf.slice(i + 1);
        }
        if (heldTicket !== undefined) {
            writeFileSync(join(control, `reserve-held-${heldTicket}`), '', {flag: 'wx'});
            const end = performance.now() + 8000;
            while (!existsSync(join(control, `reserve-send-${heldTicket}`)) && performance.now() < end) {
                Bun.sleepSync(2);
            }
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

#[tokio::test]
async fn stream_set_survives_other_seat_save() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = r#"{"seed":{"type":"oauth","refresh":"synthetic-refresh","access":"synthetic-old","accountId":"same"},"seed#peer":{"type":"oauth","refresh":"synthetic-other","access":"synthetic-peer","accountId":"peer"}}"#;
        fs::write(case.root.join("plugin-auth.json"), initial).unwrap();
        let home = TestSandbox::create();
        let file = home.path("peerstream.ts");
        fs::write(&file, PEER_STREAM_SOURCE).unwrap();
        let (host, snapshot, listing) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control}),
            Logs::default(),
        )
        .await;
        let published = listing.current();
        let accounts = &published.serving("seed").unwrap().1.accounts;
        let seed = accounts.iter().find(|r| r.key == "seed").unwrap();
        let other = accounts.iter().find(|r| r.key == "seed#peer").unwrap();
        let params = rpc::Fetch {
            provider: "seed".into(),
            account: "seed".into(),
            binding: seed.binding.clone(),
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
        case.wait("ready").await;
        sleep(Duration::from_millis(1_150)).await;
        fetch(&snapshot, &other.binding, "/peer").await;
        case.signal("do-set");
        let text = String::from_utf8(read_all(&mut resp.body).await).unwrap();
        assert_eq!(text, "head-end");
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert!(case.control.join("set-ok").exists());
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-rotated");
        assert_eq!(case.auth()["seed#peer"]["access"], "synthetic-peer-updated");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn noop_set_then_late_rotation_saves_in_window() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}});
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("noop.ts");
        fs::write(&file, NOOP_AND_ABC_SOURCE).unwrap();
        let (host, snapshot, listing) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "noop"}),
            Logs::default(),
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
        assert!(case.control.join("noop-done").exists());
        drop(call);
        case.wait("aborted").await;
        case.signal("release");
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("saved").exists());
        assert!(published.take_sign_in().is_empty());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-rotated");
        assert_eq!(case.auth()["seed"]["access"], "synthetic-next");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn noop_set_then_late_timeout_notifies_once() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}});
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("noop-timeout.ts");
        fs::write(&file, NOOP_AND_ABC_SOURCE).unwrap();
        let (host, snapshot, listing) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "noop"}),
            Logs::default(),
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
        sleep(Duration::from_millis(15_100)).await;
        case.signal("release");
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("refused").exists());
        let notices = published.take_sign_in();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].said, SignIn::Expired);
        assert!(
            published
                .note_sign_in(&case.root, Arc::new(SystemClock), &notices[0], || true)
                .unwrap()
        );
        assert!(case.lapsed());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth(), initial);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn abc_barrier_fast_fail_preserves_prior_write_order() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        let initial = json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}});
        fs::write(case.root.join("plugin-auth.json"), initial.to_string()).unwrap();
        let home = TestSandbox::create();
        let file = home.path("abc.ts");
        fs::write(&file, NOOP_AND_ABC_SOURCE).unwrap();
        let (host, snapshot, listing) = launch_file(
            case,
            &home,
            &file,
            json!({"id": "seed", "control": case.control, "kind": "abc"}),
            Logs::default(),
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
        case.wait("b-failed").await;
        sleep(Duration::from_millis(200)).await;
        snapshot.providers(end()).await.unwrap();
        assert!(
            published.take_sign_in().is_empty(),
            "C bypassed A after fast-failing B and emitted expired"
        );
        drop(lock);
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
        assert!(case.control.join("a-ok").exists());
        assert!(case.control.join("c-refused").exists());
        assert!(published.take_sign_in().is_empty());
        assert!(!case.lapsed());
        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        assert_eq!(case.auth()["seed"]["refresh"], "synthetic-rotated");
    })
    .await
    .unwrap();
}

async fn launch_delayed_reserve(case: &Case, home: &TestSandbox) -> (Host, Arc<Snapshot>, PathBuf) {
    let file = home.path("nonstream.ts");
    fs::write(&file, NON_STREAM_SOURCE).unwrap();
    let wrapper = home.path("delay-reserve.ts");
    fs::write(&wrapper, RESERVE_DELAY_WRAPPER).unwrap();
    let trace_file = case.control.join("reserve-trace.jsonl");
    let env = Environment {
        root: case.root.clone(),
        cache: home.path("cache"),
        vars: home.environment(),
    };
    let exe = PathBuf::from(env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into()));
    let mut launch = env.launch(exe.clone(), Arc::new(|_| {})).unwrap();
    let main = env.cache.join("plugin-host/v1/main.ts");
    let env_copy = env.clone();
    let trace_copy = trace_file.clone();
    let control_copy = case.control.clone();
    launch.command = Arc::new(move || {
        env_copy
            .command(&exe, &env_copy.root)
            .env("MOEPIE_PLUGIN_PUBLIC_ONLY", "0")
            .env("MOEPIE_TEST_MAIN", &main)
            .env("MOEPIE_TEST_TRACE", &trace_copy)
            .env("MOEPIE_TEST_CONTROL", &control_copy)
            .arg("--no-install")
            .arg(&wrapper)
    });
    let init = Init {
        plugins: vec![Plugin {
            spec: "seed".into(),
            target: file.to_str().unwrap().into(),
            options: Some(
                serde_json::from_value(json!({"id": "seed", "control": case.control})).unwrap(),
            ),
        }],
        directory: home.home().to_str().unwrap().into(),
        serial: true,
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        heavy_mb: 0,
        gateway: None,
    };
    let host = Host::new(launch, init);
    let snapshot = Arc::new(timeout(LIMIT, host.get()).await.unwrap().unwrap());
    assert!(snapshot.plugins.iter().all(|p| p.ok));
    (host, snapshot, trace_file)
}

async fn run_expired_reserve<T, F>(
    case: &Case,
    trace_file: &std::path::Path,
    ticket: u32,
    call: F,
) where
    F: std::future::Future<Output = Result<T, rpc::Error>>,
{
    let held = format!("reserve-held-{ticket}");
    let (res, ()) = tokio::join!(call, case.wait(&held));
    assert!(matches!(res, Err(rpc::Error::Host(Failure::Timeout))));
    case.signal(&format!("reserve-send-{ticket}"));
    timeout(Duration::from_secs(5), async {
        let needle = r#""method":"authReserved""#;
        let match_ticket = format!(r#""ticket":{ticket}"#);
        loop {
            let found = fs::read_to_string(trace_file)
                .unwrap_or_default()
                .lines()
                .any(|l| l.contains(needle) && l.contains(&match_ticket));
            if found {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing authReserved reply for ticket {ticket}"));
}

#[tokio::test]
async fn non_streaming_calls_after_deadline_refuse_and_skip_refresh() {
    timeout(LIMIT, async {
        let rig = Rig::new();
        let case = &rig.case;
        fs::write(
            case.root.join("plugin-auth.json"),
            json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","expires":1,"accountId":"same"}}).to_string(),
        )
        .unwrap();
        let home = TestSandbox::create();
        let (host, snapshot, trace_file) = launch_delayed_reserve(case, &home).await;
        // Cold inventory yields the real seat binding without running refresh.
        let inventory = snapshot
            .list(
                rpc::ListingRoutes {
                    inventory: true,
                    ..Default::default()
                },
                end(),
            )
            .await
            .unwrap();
        let binding = inventory[0].accounts[0].binding.clone();
        assert!(!binding.is_empty());
        assert!(!case.control.join("refresh-entered").exists());

        let bindings: rpc::Proxies = BTreeMap::from([(
            "seed".into(),
            BTreeMap::from([("seed".into(), binding.clone())]),
        )]);
        run_expired_reserve(
            case,
            &trace_file,
            1,
            snapshot.list(
                rpc::ListingRoutes {
                    bindings: Some(bindings),
                    inventory: false,
                    ..Default::default()
                },
                Instant::now() + Duration::from_millis(600),
            ),
        )
        .await;

        let target = rpc::Target {
            provider: "seed".into(),
            account: "seed".into(),
            binding: binding.clone(),
            proxy: "direct".into(),
            global: None,
        };
        run_expired_reserve(
            case,
            &trace_file,
            2,
            snapshot.usage(target.clone(), Instant::now() + Duration::from_millis(600)),
        )
        .await;
        run_expired_reserve(
            case,
            &trace_file,
            3,
            snapshot.checkin(target, Instant::now() + Duration::from_millis(600)),
        )
        .await;

        timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
        let events: Vec<serde_json::Value> = fs::read_to_string(&trace_file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let reserved: Vec<_> = events.iter().filter(|e| e["type"] == "reserveAuth").collect();
        let replies: Vec<_> = events
            .iter()
            .filter(|e| e["method"] == "authReserved")
            .collect();
        assert_eq!(
            reserved.len(),
            3,
            "all 3 non-streaming calls must send reserveAuth"
        );
        assert_eq!(
            replies.len(),
            3,
            "Rust must reply to all 3 reserveAuth frames"
        );
        for req in &reserved {
            assert_eq!(req["key"], "seed");
            assert_eq!(req["binding"], binding);
        }
        assert!(
            replies.iter().all(|r| r["granted"] == false),
            "every late reserveAuth must be refused: {replies:?}"
        );
        assert!(
            !case.control.join("refresh-entered").exists(),
            "non-streaming call entered refresh after deadline"
        );
    })
    .await
    .unwrap();
}
