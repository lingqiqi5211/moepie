use super::*;
use std::collections::BTreeMap;

/// Build oracle.go with the local Go standard library and pass its absolute
/// path as MOEPIE_ACCOUNT_ORACLE. Neither executable loads real agent settings.
#[tokio::test]
#[ignore = "requires the offline 0.1.17 reader"]
async fn random_legacy_readback() {
    let oracle = std::env::var_os("MOEPIE_ACCOUNT_ORACLE").unwrap();
    let seed = std::env::var("MOEPIE_ACCOUNT_SEED").map_or(53919, |v| v.parse().unwrap());
    let mut generator = Generator {
        seed,
        counts: BTreeMap::new(),
    };
    let home = TestSandbox::new();
    let mut cases = vec![];
    let mut actual = vec![];
    for i in 0..128 {
        let root = home.path(&format!("case-{i}"));
        fs::create_dir(&root).unwrap();
        let case = generator.sample(&root);
        actual.push(round_trip(&root, &case));
        cases.push(case);
    }
    eprintln!("seed={seed} 128 files, 512 rows: {:?}", generator.counts);
    let extra = home.path("nullable");
    fs::create_dir(&extra).unwrap();
    let case = null_case(&extra);
    actual.push(round_trip(&extra, &case));
    cases.push(case);
    fs::write(home.path("cases.json"), serde_json::to_vec(&cases).unwrap()).unwrap();
    let output = home
        .command(oracle)
        .arg("cases.json")
        .output(Duration::from_secs(30))
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), actual.len());
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(*a, b, "seed={seed}, case {i}");
    }
}

fn null_case(root: &Path) -> Value {
    json!({
        "After":root.join("logins.json"),
        "Before":[{"agent":"pool","user":"North","id":null,"order":null,
            "plan":null,"seen":null,"on":null,"paused":null,"offUntil":null,
            "lapsed":null,"hidden":null,"accessSku":null,"home":null,"first":null,
            "project":null,"agyUnified":null,"renewed":null,"accessOnly":null,
            "refused":null,"held":null,"auth":null,"profile":null,"unknown":{"preserve":42}},
            {"agent":"pool","user":"South","unknown":{"preserve":42}}],
        "Names":{"north":null},"Modes":{"north":null},"Weights":{"north":null},
        "Models":{"north":null,"south":[null,"model"]},"Caps":{"north":null},
        "Windows":{"north":null,"south":{"week":null}}
    })
}

#[test]
fn explicit_nulls_match_zero_values_and_round_trip() {
    let home = TestSandbox::new();
    let actual = round_trip(home.home(), &null_case(home.home()));
    assert_eq!(actual[0][1], "North");
    assert_eq!(actual[0][2], false);
    assert_eq!(actual[0][8], 1);
    assert_eq!(actual[1][9], json!(["model"]));
}

struct Generator {
    seed: u64,
    counts: BTreeMap<String, usize>,
}
impl Generator {
    fn pick<T: Copy>(&mut self, field: &str, choices: &[T]) -> T {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let i = (self.seed >> 32) as usize % choices.len();
        *self.counts.entry(format!("{field}{i}")).or_default() += 1;
        choices[i]
    }
    fn sample(&mut self, root: &Path) -> Value {
        let mut rows = vec![];
        let mut case = json!({"After":root.join("logins.json")});
        for (i, user) in ["Zed", "alice", "NORTH", "南"].into_iter().enumerate() {
            let id = if self.pick("id", &[false, true]) {
                format!("old-{i}")
            } else {
                String::new()
            };
            rows.push(json!({
                "id":id,"agent":"pool","user":user,"order":self.pick("rank",&[0,1,2]),
                "plan":self.pick("plan",&["","Team"]),"on":self.pick("on",&[false,true]),
                "paused":self.pick("pause",&[false,true]),"lapsed":self.pick("lapse",&["","private-note"]),
                "offUntil":self.pick("time",&["","bad","1969-12-31T23:59:59Z","1970-01-01T00:00:00Z","1970-01-01T00:01:30Z"]),
                "accessSku":"sample","seen":"2025-01-01T00:00:00Z","auth":{"token":"example"},
                "profile":{"field":2},"home":"unopened","first":true,"project":"example",
                "agyUnified":"sample","renewed":"2025-01-02T00:00:00Z","accessOnly":true,
                "refused":"example","hidden":"","held":true,"unknown":{"preserve":42}
            }));
            let k = format!(" {user} ");
            case["Names"][&k] = json!(self.pick("name", &["", "A\n B", " Home "]));
            case["Modes"][&k] =
                json!(self.pick("mode", &[" AcP ", "direct", "switch", "proxy", "other"]));
            case["Weights"][&k] = json!(self.pick("weight", &[-1, 1, 5, 1001]));
            case["Models"][&k] = if self.pick("models", &[false, true]) {
                json!([" x ", "y", "x", ""])
            } else {
                json!([])
            };
            case["Caps"][&k] = json!(self.pick("cap", &[0, 1, 90, 99, 100]));
            case["Windows"][&k] = json!({" Week ":self.pick("window", &[0,1,75,100,101])});
        }
        case["Before"] = json!(rows);
        case
    }
}

fn round_trip(root: &Path, case: &Value) -> Value {
    let mut p = provider();
    for name in ["Names", "Modes", "Weights", "Models"] {
        p.accounts
            .insert(format!("account{name}"), to_raw_value(&case[name]).unwrap());
    }
    p.billing
        .insert("accountCaps".into(), to_raw_value(&case["Caps"]).unwrap());
    p.billing.insert(
        "accountWindowCaps".into(),
        to_raw_value(&case["Windows"]).unwrap(),
    );
    let providers = Arc::new(ProviderSet {
        version: 1,
        providers: vec![p],
    });
    let path = root.join("logins.json");
    fs::write(&path, serde_json::to_vec(&case["Before"]).unwrap()).unwrap();
    let store = library(root);
    store.reload(NOW).unwrap();
    let first = store.snapshot(&providers, NOW).unwrap();
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&first.accounts["pool"][0].login.key).unwrap();
    saved
        .save(
            &[Replacement {
                previous: Some(&old),
                record: &to_raw_value(&json!({})).unwrap(),
                state: None,
            }],
            NOW,
        )
        .unwrap();
    let file: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(file.iter().all(|row| row["unknown"]["preserve"] == 42));
    let actual = first.accounts["pool"]
        .iter()
        .map(|row| {
            let l = &row.login;
            let mode = match row.mode {
                Mode::Acp => "acp",
                Mode::Proxy => "proxy",
                Mode::Switch => "switch",
            };
            json!([
                l.key.id,
                l.user,
                l.on,
                l.paused,
                l.off_until.map(|t| t.to_string()).unwrap_or_default(),
                l.plan,
                l.lapsed.is_some(),
                row.label,
                row.weight,
                row.models,
                row.caps.percent,
                row.caps.windows.get("week").copied().unwrap_or_default(),
                mode
            ])
        })
        .collect::<Vec<_>>();
    json!(actual)
}
