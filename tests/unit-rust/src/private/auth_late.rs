//! A provider can already have a rotated token when the client goes away.
//! Use a real pipe pair and gate a synthetic provider at that boundary.
use super::{Case, LIMIT, Rig, end, rpc};

#[path = "auth_dev11.rs"]
mod dev11;
#[path = "auth_dev12.rs"]
mod dev12;
#[path = "auth_dev13.rs"]
mod dev13;
#[path = "auth_late_extra.rs"]
mod extra;
use crate::{
    clock::SystemClock,
    plugins::{Host, Init, Plugin, SignIn, Snapshot, environment::Environment, listed::Listed},
    test_home::TestSandbox,
};
use serde_json::json;
use std::{
    env, fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const SOURCE: &str = r#"
    import {existsSync,writeFileSync} from 'node:fs';
    import {join} from 'node:path';
    let foreign;
    export default ({client}, {control, mode, id}) => {
        if (id === 'other') foreign = client;
        const mark = name => writeFileSync(join(control,name),'',{flag:'wx'});
        async function wait(name) {
            const end = performance.now() + 26000;
            while (!existsSync(join(control,name))) {
                if (performance.now() >= end) throw new Error('missing release');
                await Bun.sleep(5);
            }
        }
        return {provider:{id,models(){return {demo:{}}}},auth:{provider:id,loader(get){
            return {baseURL:'https://late.invalid',async fetch(url,init) {
                if (url.endsWith('/hold')) { mark('holding'); await wait('release-hold'); return new Response(null); }
                const old = await get();
                if (url.endsWith('/peer')) {
                    if (old.access !== 'synthetic-peer') throw new Error('unexpected peer');
                    await client.auth.set({id,body:{...old,access:'synthetic-peer-updated'}});
                    return new Response(null);
                }
                if (old.access !== 'synthetic-old') throw new Error('unexpected selection');
                const body = {...old,access:'synthetic-next',refresh:'synthetic-rotated'};
                if (mode === 'access-timeout') body.refresh = old.refresh;
                if (mode === 'empty') { body.access = ''; body.refresh = ''; }
                if (mode === 'downgrade') delete body.refresh;
                if (mode === 'identity') body.accountId = 'different';
                if (mode === 'uid') body.uid = 'other-uid';
                const save = async () => {
                    if (mode === 'in-flight') {
                        // Rust drops the request first. Keep Abort in the pipe until
                        // this plugin has called set under the still-live Bun scope.
                        const until = performance.now() + 8000;
                        while (!existsSync(join(control,'release')) && performance.now() < until) Bun.sleepSync(2);
                        if (init.signal.aborted || !existsSync(join(control,'release'))) throw new Error('missed race');
                        mark('before-abort');
                    } else await wait('release');
                    try {
                        if (mode === 'remove') await client.auth.remove({id});
                        else await (mode === 'foreign' ? foreign : client).auth.set({id,body});
                        mark('saved');
                    } catch { mark('refused'); }
                    mark('done');
                };
                init.signal.addEventListener('abort',()=>mark('aborted'),{once:true});
                mark('exchanged');
                if (mode === 'returned') void save();
                else await save();
                return new Response(null);
            }};
        }}};
    };
"#;

type Logs = Arc<Mutex<Vec<String>>>;

async fn launch(
    case: &Case,
    mode: &str,
    home: &TestSandbox,
    log: Logs,
    configure: impl FnOnce(&mut Init),
) -> (Host, Snapshot, Listed) {
    let file = home.path("late.ts");
    fs::write(&file, SOURCE).unwrap();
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
    if mode == "retired" {
        let tee = home.path("tee.ts");
        fs::write(
            &tee,
            concat!(
                "import { appendFileSync } from 'node:fs';\n",
                "const out = process.env.MOEPIE_TEST_TEE!;\n",
                "const orig = process.stdout.write.bind(process.stdout);\n",
                "process.stdout.write = ((chunk, ...rest) => { appendFileSync(out, chunk); return orig(chunk, ...rest); }) as typeof process.stdout.write;\n",
                "await import(process.env.MOEPIE_TEST_MAIN!);\n",
            ),
        )
        .unwrap();
        let main = env.cache.join("plugin-host/v1/main.ts");
        let out = case.control.join("bun-stdout.jsonl");
        let env_copy = env.clone();
        launch.command = Arc::new(move || {
            env_copy
                .command(&exe, &env_copy.root)
                .env("MOEPIE_PLUGIN_PUBLIC_ONLY", "0")
                .env("MOEPIE_TEST_MAIN", &main)
                .env("MOEPIE_TEST_TEE", &out)
                .arg("--no-install")
                .arg(&tee)
        });
    }
    let mut init = Init {
        plugins: ["other", "seed"]
            .map(|id| Plugin {
                spec: id.into(),
                target: file.to_str().unwrap().into(),
                options: Some(
                    serde_json::from_value(json!({"id":id,"control":case.control,"mode":mode}))
                        .unwrap(),
                ),
            })
            .into(),
        directory: home.home().to_str().unwrap().into(),
        serial: true,
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        heavy_mb: 0,
        gateway: None,
    };
    configure(&mut init);
    let mut listing = Listed::new(&case.root, &init);
    let host = Host::new(launch, init);
    let snapshot = timeout(LIMIT, host.get()).await.unwrap().unwrap();
    assert!(snapshot.plugins.iter().all(|p| p.ok));
    assert!(listing.start(&host, Default::default(), Some(end())));
    listing.finish().await.unwrap();
    (host, snapshot, listing)
}

async fn fetch(snapshot: &Arc<Snapshot>, binding: &str, path: &str) {
    let params = rpc::Fetch {
        provider: "seed".into(),
        account: if path == "/peer" { "seed#peer" } else { "seed" }.into(),
        binding: binding.into(),
        method: "GET".into(),
        path: path.into(),
        model: "demo".into(),
        proxy: "direct".into(),
        ..Default::default()
    };
    let mut response = snapshot
        .fetch(
            params,
            &[],
            |_| -> Option<rpc::Charge> { Some(Arc::new(())) },
            end(),
        )
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body.read(&mut [0; 1]).await.unwrap(), 0);
}

async fn retire(case: &Case, host: &Host, snapshot: &Arc<Snapshot>, binding: &str) {
    // Keep the old process draining while the late result arrives.
    let hold = fetch(snapshot, binding, "/hold");
    tokio::pin!(hold);
    tokio::select! {
        () = &mut hold => panic!("drain finished too early"),
        () = case.wait("holding") => (),
    }
    host.reload(Init {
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
    case.signal("release");
    case.wait("done").await;
    case.signal("release-hold");
    hold.await;
}

async fn apply_interference(file: &std::path::Path, mode: &str, initial: &mut serde_json::Value) {
    if mode == "other-account" {
        initial["seed"]["accountId"] = json!("other");
        fs::write(file, initial.to_string()).unwrap();
    } else if mode == "same-login" {
        let old = fs::metadata(file).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(old + Duration::from_secs(1))
            .unwrap();
    } else if matches!(mode, "timeout" | "peer-timeout" | "access-timeout") {
        sleep(Duration::from_millis(15_100)).await;
    }
}

fn assert_saved_and_logs(case: &Case, mode: &str, initial: &serde_json::Value, logs: &Logs) {
    let success = matches!(
        mode,
        "live" | "cancelled" | "returned" | "peer" | "in-flight"
    );
    if success {
        assert_eq!(
            case.auth()["seed"]["refresh"],
            "synthetic-rotated",
            "{mode}"
        );
        assert_eq!(case.auth()["seed"]["access"], "synthetic-next");
        assert_eq!(case.auth()["seed"]["accountId"], "same");
    } else {
        assert_eq!(case.auth(), *initial, "{mode}");
    }
    assert!(
        case.control
            .join(if success { "saved" } else { "refused" })
            .exists()
    );
    let log = logs.lock().unwrap();
    assert!(!log.iter().any(|line| line.contains("synthetic-")));
    let categories: Vec<_> = log
        .iter()
        .filter(|line| line.starts_with("plugin_auth_late_"))
        .map(String::as_str)
        .collect();
    match mode {
        "live" => assert!(categories.is_empty()),
        "cancelled" | "returned" | "peer" | "in-flight" => {
            assert_eq!(categories, ["plugin_auth_late_saved"])
        }
        _ => assert_eq!(categories, ["plugin_auth_late_rejected"], "{mode}"),
    }
}

async fn scenario(mode: &str) {
    let rig = Rig::new();
    let case = &rig.case;
    let file = case.root.join("plugin-auth.json");
    let mut initial = json!({"seed":{"type":"oauth","access":"synthetic-old","refresh":"synthetic-refresh","accountId":"same"}});
    let peer = matches!(mode, "peer" | "peer-timeout");
    if peer {
        initial["seed#peer"] = json!({"type":"oauth","access":"synthetic-peer","refresh":"synthetic-other","accountId":"peer"});
    }
    fs::write(&file, initial.to_string()).unwrap();
    let home = TestSandbox::create();
    let logs = Logs::default();
    let (host, snapshot, listing) = launch(case, mode, &home, logs.clone(), |_| {}).await;
    let snapshot = Arc::new(snapshot);
    let published = listing.current();
    let accounts = &published.serving("seed").unwrap().1.accounts;
    let binding = &accounts
        .iter()
        .find(|row| row.key == "seed")
        .unwrap()
        .binding;
    let mut call = Box::pin(fetch(&snapshot, binding, "/rotate"));
    tokio::select! {
        () = &mut call => assert_eq!(mode, "returned"),
        () = case.wait("exchanged") => if mode == "returned" { call.as_mut().await; },
    }
    if mode == "live" {
        case.signal("release");
        call.await;
    } else {
        if peer {
            let other = accounts.iter().find(|row| row.key == "seed#peer").unwrap();
            fetch(&snapshot, &other.binding, "/peer").await;
            initial["seed#peer"]["access"] = json!("synthetic-peer-updated");
            assert_eq!(case.auth(), initial);
        }
        drop(call);
        if !matches!(mode, "returned" | "in-flight") {
            case.wait("aborted").await;
        }
        apply_interference(&file, mode, &mut initial).await;
        if mode == "retired" {
            retire(case, &host, &snapshot, binding).await;
        } else {
            case.signal("release");
        }
    }
    case.wait("done").await;
    if mode != "retired" {
        // An ordinary reply is a barrier after any sign-in event on this pipe.
        snapshot.providers(end()).await.unwrap();
    }
    if mode == "in-flight" {
        assert!(case.control.join("before-abort").exists());
        assert!(case.control.join("aborted").exists());
    }
    if peer {
        assert_eq!(case.auth()["seed#peer"], initial["seed#peer"]);
    }
    let notices = published.take_sign_in();
    if mode == "retired" {
        let raw = fs::read_to_string(case.control.join("bun-stdout.jsonl")).unwrap();
        assert!(
            !raw.lines().any(|line| line.contains(r#""type":"signIn""#)),
            "retired Bun host must not emit signIn notices"
        );
    } else if matches!(mode, "timeout" | "peer-timeout") {
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].said, SignIn::Expired);
        assert!(
            published
                .note_sign_in(&case.root, Arc::new(SystemClock), &notices[0], || true)
                .unwrap()
        );
        assert!(case.lapsed());
    } else {
        assert!(
            notices.is_empty(),
            "{mode} cannot expire a different or current login"
        );
    }
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
    assert_saved_and_logs(case, mode, &initial, &logs);
}

const COMMUNITY: &str = "@magpie-community/opencode-seed-auth";

async fn package_rotation(specs: &[&str], prefer: Option<&str>) {
    let rig = Rig::new();
    let case = &rig.case;
    let original = json!({"seed":{"type":"oauth","accountId":"same","access":"synthetic-old",
        "refresh":"synthetic-refresh","__moepiePackage":COMMUNITY}});
    fs::write(case.root.join("plugin-auth.json"), original.to_string()).unwrap();
    let home = TestSandbox::create();
    let logs = Logs::default();
    let (host, snapshot, listing) = launch(case, "returned", &home, logs.clone(), |init| {
        // Each installed package declares the same provider with its own client.
        let plugin = init.plugins[1].clone();
        init.plugins = specs
            .iter()
            .map(|spec| Plugin {
                spec: (*spec).into(),
                ..plugin.clone()
            })
            .collect();
        if let Some(spec) = prefer {
            init.prefer.insert("seed".into(), spec.into());
        }
    })
    .await;
    let snapshot = Arc::new(snapshot);
    let published = listing.current();
    let selected = published.serving("seed");
    if let Some((_, provider)) = selected {
        // Release the detached rotation only after the response has ended.
        fetch(&snapshot, &provider.accounts[0].binding, "/rotate").await;
        case.signal("release");
        case.wait("done").await;
        snapshot.providers(end()).await.unwrap();
    }
    timeout(LIMIT, host.shutdown()).await.unwrap().unwrap();
    if specs == ["other"] {
        assert!(selected.is_none());
        assert_eq!(case.auth(), original);
    } else {
        assert_eq!(selected.unwrap().1.spec, format!("{COMMUNITY}@2"));
        assert_saved_and_logs(case, "returned", &original, &logs);
        assert_eq!(case.auth()["seed"]["__moepiePackage"], COMMUNITY);
    }
    assert!(published.take_sign_in().is_empty());
    for plugin in &snapshot.plugins {
        assert_eq!(
            plugin.provides.contains(&"seed".into()),
            plugin.spec != "other"
        );
    }
}

#[tokio::test]
async fn bound_package_late_rotation_with_outdated_preference() {
    package_rotation(
        &[&format!("{COMMUNITY}@2"), "other"],
        Some(&format!("{COMMUNITY}@1")),
    )
    .await;
}

#[tokio::test]
async fn bound_package_late_rotation_with_unrelated_preference() {
    package_rotation(&["other", &format!("{COMMUNITY}@2")], Some("other")).await;
}

#[tokio::test]
async fn bound_package_missing_has_no_auth_owner() {
    package_rotation(&["other"], None).await;
}

macro_rules! late_case {
    ($name:ident, $mode:literal) => {
        #[tokio::test]
        async fn $name() {
            timeout(LIMIT, scenario($mode)).await.unwrap();
        }
    };
}
late_case!(live_rotation, "live");
late_case!(cancelled_rotation, "cancelled");
late_case!(completed_rotation, "returned");
late_case!(same_bytes_relogin, "same-login");
late_case!(replaced_account, "other-account");
late_case!(expired_window_requires_signin, "timeout");
late_case!(retired_generation, "retired");
late_case!(late_remove, "remove");
late_case!(empty_tokens, "empty");
late_case!(missing_refresh, "downgrade");
late_case!(changed_identity, "identity");
late_case!(changed_uid, "uid");
late_case!(different_plugin, "foreign");
late_case!(other_seat_saved_before_cancel, "peer");
late_case!(other_seat_saved_before_lost_rotation, "peer-timeout");
late_case!(set_before_abort_delivery, "in-flight");
late_case!(access_only_timeout_keeps_login, "access-timeout");
