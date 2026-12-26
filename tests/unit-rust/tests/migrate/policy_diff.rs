//! The optional 0.1.17 probe calls Go functions only, with HOME and all
//! configuration paths inside this case. No processes from the user's install.
use super::*;
use serde_json::Value;
use std::process::Command;

fn case(root: &Path, n: usize) {
    let mut providers: Value = serde_json::from_str(GROUPS).unwrap();
    providers["groups"].as_array_mut().unwrap().truncate(2);
    let first = n.is_multiple_of(2);
    let members = if first {
        json!(["group/sub", "east/c"])
    } else {
        json!(["east/c", "group/sub"])
    };
    providers["providers"][0]["models"] = json!(["a", "b", "c"]);
    providers["groups"][0] = json!({
        "id":"main", "name":"Main", "members":members, "weights":{"group/sub":n+2},
        "routing": (["order","rotate","weight","usage"][n%4]),
        "patience": ([0,9,-1,240][n%4]), "firstToken": ([0,3,-1][n%3]),
        "noSink": n.is_multiple_of(3), "rules":[{"use":"east/c","images":true}]
    });
    if n.is_multiple_of(3) {
        providers["groups"][1]["members"] = json!(["east/a", "east/b"]);
    }
    let mut settings: Value = serde_json::from_str(SETTINGS).unwrap();
    settings["port"] = json!(5100 + n);
    settings["lan"] = json!(first);
    settings["classifyTimeout"] = json!([0, 2, 60][n % 3]);
    settings["groupSink"] = json!(n % 4 < 2);
    settings["noLoopGuard"] = json!(!first);
    settings["memberModel"] = json!(first);
    settings["proxy"] = json!(if first { "direct" } else { "" });
    settings["modelIDs"] = json!({"east/unused":"alias"});
    let mut keys: Value = serde_json::from_str(KEYS).unwrap();
    keys[3] = json!({"id":"off","secret":"synthetic-off","off":true});
    keys[0]["lan"] = json!(first);
    keys[1]["browser"] = json!(!first);
    keys[1]["models"] = json!([if first { "east/a" } else { "east/b" }]);
    for (name, v) in [
        ("settings", settings),
        ("providers", providers),
        ("caller-keys", keys),
    ] {
        fs::write(root.join(format!("{name}.json")), v.to_string()).unwrap();
    }
}
fn old(exe: &Path, root: &Path) -> Value {
    let base = root.parent().unwrap();
    let home = base.join("home");
    fs::create_dir(&home).unwrap();
    let cache = base.join("cache");
    fs::create_dir(&cache).unwrap();
    let output = Command::new(exe)
        .env_clear()
        .current_dir(&home)
        .env("T18_ROOT", root)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", base)
        .env("XDG_CACHE_HOME", &cache)
        .env("TMPDIR", &cache)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn current(root: &Path) -> Value {
    let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
    let f = runtime.pin();
    let s = &f.generation.settings;
    let groups = &f.generation.groups;
    let (g, members) = groups.find("group/main").unwrap();
    let paths = members.iter().map(|m| &m.path).collect::<Vec<_>>();
    let policy = g.policy(&s.group_defaults());
    let mapped = json(root.join("v2/key-ids.json"))["east"]["f554c0039f"]
        .as_str()
        .unwrap()
        .to_owned();
    let keys = [
        "synthetic-owner",
        "synthetic-child",
        "synthetic-expired",
        "synthetic-off",
        "synthetic-other",
    ]
    .map(|secret| {
        let Ok(k) = keyring(root).check(secret, Fixed.now()) else {
            return json!(false);
        };
        json!([
            k.key_id,
            k.default,
            k.browser,
            k.issues,
            k.quotas,
            k.allows_model(groups, "east", "a"),
            k.allows_model(groups, "east", "b"),
            k.allows_model(groups, "west", "m"),
            k.allows_account("east", &mapped),
            k.allows_account("east", "other"),
            k.limits.as_slice().len()
        ])
    });
    json!({"paths":paths,"group":[g.routing,policy.first_token,policy.patience,policy.sink,g.weights["group/sub"],g.rules[0].target],"keys":keys,"settings":[format!("127.0.0.1:{}",s.listen_port()),s.lan,s.allow_ips,s.cors_origins,s.proxy,s.retry_after_cap,s.refusal_retries,s.classify_wait().as_secs(),s.member_model,s.no_loop_guard,s.busy_load,s.fallback,s.preferences.hidden_models,s.preferences.model_ids]})
}
#[test]
fn differential() {
    let seed = std::env::var("T18_SEED").map_or(20261226, |s| s.parse::<usize>().unwrap());
    let probe = std::env::var_os("T18_ORACLE").map(std::path::PathBuf::from);
    for index in 0..12 {
        let n = (seed % 12 + index * 5) % 12;
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        case(&root, n);
        let expected = probe.as_ref().map(|p| old(p, &root));
        standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        let actual = current(&root);
        if let Some(expected) = expected {
            assert_eq!(actual, expected, "case {n}");
        }
        assert_eq!(actual["paths"].as_array().unwrap().len(), 3);
        assert_eq!(actual["keys"][1][5], n.is_multiple_of(2));
        assert_eq!(actual["group"][4], n + 2);
    }
    eprintln!(
        "seed {seed}, 12 cases, 60 key decisions, Go 0.1.17 comparison = {}",
        probe.is_some()
    );
}
