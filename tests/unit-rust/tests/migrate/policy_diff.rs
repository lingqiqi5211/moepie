//! The optional 0.1.17 probe calls Go functions only, with HOME and all
//! configuration paths inside this case. No processes from the user's install.
use super::*;
use axum::{
    body::Body,
    extract::{ConnectInfo, Request},
};
use moepie_core::routes::groups::RuleRequest;
use moepie_gateway::guard::{Guard, Policy};
use serde_json::Value;
use std::{net::SocketAddr, process::Command};

struct Seed(u64);
impl Seed {
    fn draw(&mut self, limit: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) % limit
    }
}
fn item_cases(root: &Path, n: usize, providers: &mut Value, settings: &mut Value) {
    providers["groups"].as_array_mut().unwrap().extend([
        json!({"id":"fast-code","name":"Code","members":["east/a"]}),
        json!({"id":"deep-code","name":if n.is_multiple_of(2) {"Code"} else {"code"},"members":["east/b"]}),
    ]);
    settings["proxy"] = json!(["direct", "http://bad host", "ftp://bad.invalid", ""][n % 4]);
    let bad = if n.is_multiple_of(2) {
        json!({"provider":"east","model":" ","at":1767312000000_i64})
    } else {
        json!({"at":0})
    };
    settings["usageCleared"] = json!([bad,{"provider":"east","model":if n.is_multiple_of(2) {"a"} else {"b"},"at":1767312000000_i64}]);
    fs::write(root.join("providers.json.bak"), r#"{"groups":[]}"#).unwrap();
    fs::write(
        root.join("settings.json.bak"),
        r#"{"port":6137,"proxy":"direct","usageCleared":[{"at":1767312000000}]}"#,
    )
    .unwrap();
    super::items::usage_rows(root);
}
fn case(root: &Path, n: usize, seed: &mut Seed) -> u64 {
    let mut providers: Value = serde_json::from_str(GROUPS).unwrap();
    providers["groups"].as_array_mut().unwrap().truncate(2);
    let first = n.is_multiple_of(2);
    let members = if first {
        json!(["group/sub", "east/c"])
    } else {
        json!(["east/c", "group/sub"])
    };
    let weight = 2 + seed.draw(999);
    providers["providers"][0]["models"] = json!(["a", "b", "c", "shared", "hidden"]);
    providers["providers"][1] = json!({"id":"west","key":"synthetic-west","chat":"https://west.invalid/v1","models":["shared","hidden"]});
    providers["noAutoGroups"] = json!(false);
    providers["autoGroupSkip"] = if n % 3 == 1 {
        json!(["west"])
    } else {
        json!([])
    };
    let from = if first { "00:00" } else { "01:00" };
    let until = format!("{:02}:00", 2 + seed.draw(21));
    let time = json!({"from":from,"to":until,"days":["fri"],"zone":"UTC"});
    let target = if seed.draw(2) == 0 {
        "east/c"
    } else {
        "group/sub"
    };
    providers["groups"][0] = json!({
        "id":"main", "name":"Main", "members":members, "weights":{"group/sub":weight},
        "routing": (["order","rotate","weight","usage"][n%4]),
        "patience": ([0,9,-1,240][n%4]), "firstToken": ([0,3,-1][n%3]),
        "noSink": n.is_multiple_of(3), "rules":[{"use":target,"images":n%3!=1,"time":time},
          {"use":"east/c","agents":["codex"],"pause":true,"time":time}]
    });
    providers["groups"].as_array_mut().unwrap().extend([
        json!({"id":"auto-hidden","hidden":true}),
        json!({"id":"pattern","match":[if first {"east/a*"}else{"east/b*"}]}),
    ]);
    if n.is_multiple_of(3) {
        providers["groups"][1]["members"] = json!(["east/a", "east/b"]);
    }
    let mut settings: Value = serde_json::from_str(SETTINGS).unwrap();
    settings["port"] = json!(10000 + seed.draw(50000));
    settings["allowIPs"] = match n % 3 {
        0 => json!([]),
        1 => json!(["192.0.2.0/24"]),
        _ => json!(["198.51.100.1"]),
    };
    settings["corsOrigins"] = match n % 3 {
        0 => json!(["https://a.invalid"]),
        1 => json!(["https://b.invalid"]),
        _ => json!([]),
    };
    settings["lanKey"] = json!("synthetic-mirror");
    settings["retryAfterCap"] = json!(seed.draw(90));
    settings["refusalRetries"] = json!(seed.draw(4));
    settings["busyLoad"] = json!(50 + seed.draw(50));
    settings["fallback"] = json!([if first { "group/main" } else { "group/sub" }]);
    settings["groupFirstToken"] = json!(1 + seed.draw(40));
    settings["groupPatience"] = json!(1 + seed.draw(240));
    settings["hiddenModels"] = json!({"east":[format!("private-{}",seed.draw(100000))]});
    settings["lan"] = json!(first);
    settings["classifyTimeout"] = json!([0, 2, 60][n % 3]);
    settings["groupSink"] = json!(n % 4 < 2);
    settings["noLoopGuard"] = json!(!first);
    settings["memberModel"] = json!(first);
    item_cases(root, n, &mut providers, &mut settings);
    settings["modelIDs"] = json!({"east/c":format!("mapped-{}",seed.draw(100000))});
    let rules = json!([{"id":format!("ci-{}",seed.draw(9999)),"key":"owner","issuer":"https://issuer.invalid","audience":"ci","claims":{"repository":format!("org/{}",seed.draw(9999))},"ttl":600+seed.draw(3000)}]);
    let mut keys: Value = serde_json::from_str(KEYS).unwrap();
    keys[3] = json!({"id":"off","secret":"synthetic-off","off":true});
    keys[0]["lan"] = json!(n.is_multiple_of(4));
    keys[1]["browser"] = json!(!first);
    keys[1]["models"] = json!([if first { "east/a" } else { "east/b" }]);
    for (name, v) in [
        ("oidc-rules", rules),
        ("settings", settings),
        ("providers", providers),
        ("caller-keys", keys),
    ] {
        fs::write(root.join(format!("{name}.json")), v.to_string()).unwrap();
    }
    weight
}
fn old(exe: &Path, root: &Path, mirror_only: bool) -> Value {
    let base = root.parent().unwrap();
    let home = base.join("home");
    fs::create_dir(&home).unwrap();
    let cache = base.join("cache");
    fs::create_dir(&cache).unwrap();
    let output = Command::new(exe)
        .env_clear()
        .current_dir(&home)
        .env("T18_ROOT", root)
        .env("T18_MIRROR_ONLY", if mirror_only { "1" } else { "0" })
        .env("HOME", &home)
        // Go reads USERPROFILE on Windows even with an explicit XDG cache.
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", base)
        .env("XDG_CACHE_HOME", &cache)
        .env("TMPDIR", &cache)
        .env("TEMP", &cache)
        .env("TMP", &cache)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Go serializes a nil map as null. Rust uses an empty map for the
    // same absence of overrides. Compare the effective mappings.
    let mut result: Value = serde_json::from_slice(&output.stdout).unwrap();
    if !mirror_only {
        for index in [12, 13] {
            if result["settings"][index].is_null() {
                result["settings"][index] = json!({});
            }
        }
    }
    result
}
async fn guard(root: &Path, policy: Policy) -> Vec<bool> {
    let mut result: Vec<_> = ["192.0.2.7", "198.51.100.1"]
        .map(|ip| policy.allow.permits(ip.parse().unwrap(), &[]))
        .into();
    let guard = Guard {
        policy: Arc::new(policy),
        clock: Arc::new(Fixed),
        keys: keyring(root),
        throttle: Arc::default(),
    };
    for origin in ["https://a.invalid", "https://b.invalid"] {
        let mut req = Request::builder()
            .uri("/v1/models")
            .header("host", "localhost")
            .header("origin", origin)
            .header("x-api-key", "synthetic-owner")
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<SocketAddr>().unwrap(),
            ))
            .body(Body::empty())
            .unwrap();
        result.push(guard.authorize(&mut req).await.is_ok_and(|c| {
            c.headers
                .get("access-control-allow-origin")
                .is_some_and(|h| h == origin)
        }));
    }
    result
}
async fn current(root: &Path) -> Value {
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
    let extra = [
        "auto-shared",
        "auto-hidden",
        "pattern",
        "fast-code",
        "deep-code",
    ]
    .map(|id| match groups.find(&format!("group/{id}")) {
        Some((_, ms)) => json!([true, ms.iter().map(|m| &m.path[0]).collect::<Vec<_>>()]),
        None => json!([false, []]),
    });
    let q = RuleRequest {
        at: Some(Fixed.now()),
        agent: "codex".into(),
        images: true,
        ..Default::default()
    };
    let decisions = guard(root, Policy::new(Some(s), "")).await;
    let mirror = keyring(root).check("synthetic-mirror", Fixed.now()).is_ok();
    let direct = ["https://192.0.2.1/", "https://192.168.1.2/"].map(|url| {
        !s.proxy.is_empty()
            && matches!(
                f.connections
                    .clients
                    .proxy(&url.parse().unwrap(), None, &[]),
                Ok(None)
            )
    });
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    let visible = ["a", "b", "c"].map(|m| {
        db.totals(&Filter {
            model: Some(m.into()),
            ..Default::default()
        })
        .unwrap()
        .requests
            == 1
    });
    db.close().unwrap();
    json!({"paths":paths,"extra":extra,"bare":groups.group_for("Code").is_some(),"direct":direct,"visible":visible,
        "group":[g.routing,policy.first_token,policy.patience,policy.sink,g.weights["group/sub"],g.rules[0].target,g.rules[0].images,g.rules[0].matches(&q),g.rules[1].pauses(&q)],
        "keys":keys,"mirror":mirror,"oidc":json(root.join("v2/oidc-rules.json")),"guard":decisions,
        "settings":[format!("127.0.0.1:{}",s.listen_port()),s.lan,s.allow_ips,s.cors_origins,s.proxy,s.retry_after_cap,s.refusal_retries,s.classify_wait().as_secs(),s.member_model,s.no_loop_guard,s.busy_load,s.fallback,s.preferences.hidden_models,s.preferences.model_ids,s.group_first_token,s.group_patience,s.group_sink]})
}
#[tokio::test]
async fn differential() {
    let seed = std::env::var("T18_SEED").map_or(20261226, |s| s.parse::<u64>().unwrap());
    let mut generator = Seed(seed);
    let probe = std::env::var_os("T18_ORACLE").map(std::path::PathBuf::from);
    if probe.is_none() {
        use std::io::Write;
        writeln!(
            std::io::stderr(),
            "未做对照 (T18_ORACLE unset), Rust assertions only"
        )
        .unwrap();
    }
    for n in 0usize..=12 {
        eprintln!("T18_SEED={seed} case {n}");
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let weight = case(&root, n, &mut generator);
        if n == 12 {
            fs::write(root.join("settings.json"), "{}").unwrap();
        }
        let expected = probe.as_ref().map(|p| old(p, &root, false));
        let report = standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        assert!(!report.contains(".bak"));
        let actual = current(&root).await;
        if let Some(expected) = expected {
            assert_eq!(actual, expected, "case {n}");
        }
        assert_eq!(actual["paths"].as_array().unwrap().len(), 3);
        assert_eq!(actual["keys"][1][5], n.is_multiple_of(2));
        assert_eq!(actual["group"][4], weight);
        assert_eq!(actual["group"][8], n.is_multiple_of(2));
        assert_eq!(actual["mirror"], n % 4 == 2);
        assert_eq!(actual["bare"], false);
        assert_eq!(actual["extra"][3], json!([true, ["east/a"]]));
        assert_eq!(actual["extra"][4], json!([true, ["east/b"]]));
        if n == 12 {
            assert_eq!(actual["visible"], json!([true, true, true]));
            assert_eq!(actual["settings"][1], false);
            assert_eq!(actual["settings"][7], 8);
            assert_eq!(actual["guard"], json!([true, true, false, false]));
            continue;
        }
        assert_eq!(
            actual["direct"],
            json!([n.is_multiple_of(4), n.is_multiple_of(2)])
        );
        assert_eq!(
            actual["visible"],
            json!([!n.is_multiple_of(2), n.is_multiple_of(2), true])
        );
        assert_eq!(actual["extra"][0][0], n % 3 != 1);
        assert_eq!(actual["extra"][1][0], false);
        assert_eq!(actual["extra"][2][1].as_array().unwrap().len(), 1);
        assert_eq!(
            actual["guard"],
            json!([n % 3 != 2, n % 3 != 1, n % 3 == 0, n % 3 == 1])
        );
    }
    if let Some(exe) = probe {
        for body in [
            "[123]",
            r#"[{"id":"a","secret":"synthetic-key","lan":"yes"}]"#,
            "[null]",
            "[]",
        ] {
            let (_tmp, env) = sandbox("standard");
            let root = env.locate().unwrap().unwrap();
            fs::write(
                root.join("settings.json"),
                r#"{"lan":true,"lanKey":"synthetic-mirror"}"#,
            )
            .unwrap();
            fs::write(root.join("caller-keys.json"), body).unwrap();
            eprintln!("T18_SEED={seed} sharing fallback {body}");
            let want = old(&exe, &root, true);
            standard(&Control::default(), &env)
                .import_legacy(false)
                .unwrap();
            assert_eq!(
                keyring(&root)
                    .check("synthetic-mirror", Fixed.now())
                    .is_ok(),
                want
            );
        }
        eprintln!(
            "T18_SEED={seed} compared 12 generated cases, defaults and 4 mirror decisions with 0.1.17"
        );
    }
}
