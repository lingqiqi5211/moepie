//! Consume synthetic cases produced by tests/access/oracle_test.go (0.1.17).
use jiff::Timestamp;
use moepie_core::{
    access::{FILE_NAME, KeyStore},
    routes::groups::{Config, Group, Member, Snapshot},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead},
};

// Fixture adapter only. Production migration belongs to 8b.
fn record(k: &Value) -> Value {
    let flag = |field: &str| k[field].as_bool().unwrap_or(false);
    let list = |field: &str| k[field].as_array().cloned().unwrap_or_default();
    let mut limits = Vec::new();
    if !k["limit"].is_null() {
        limits.push(k["limit"].clone());
    }
    limits.extend(list("moreLimits"));
    json!({"secret":k["secret"],"key":{
        "id":k["id"],"name":k["name"],"off":flag("off"),"lan":flag("lan"),
        "browser":flag("browser"),"issues":flag("issues"),"quotas":flag("quotas"),
        "expires":k["expires"],"issuer":k["issuer"].as_str().unwrap_or_default(),
        "models":list("models"),"accounts":list("accounts"),"limits":limits
    }})
}

fn disjoint(row: &Value, p: &str) -> bool {
    let keys = row["keys"].as_array().unwrap();
    if keys.len() != 2 || keys[1]["secret"] != row["secret"] || keys[1]["issuer"] != keys[0]["id"] {
        return false;
    }
    let ids = |k: &Value| {
        k["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .filter(|id| id.starts_with(&format!("{p}/")))
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let a = ids(&keys[0]);
    let b = ids(&keys[1]);
    !a.is_empty() && !b.is_empty() && !a.iter().any(|id| b.contains(id))
}

fn empty_groups() -> Snapshot {
    let providers = moepie_core::providers::ProviderSet {
        version: 1,
        providers: vec![],
    };
    let preferences = Default::default();
    let now = Timestamp::UNIX_EPOCH;
    let (catalog, metadata) = moepie_core::catalog::Snapshot::build_shared(
        &providers,
        &preferences,
        Default::default(),
        &Default::default(),
        now,
    )
    .unwrap();
    Snapshot::build(
        moepie_core::routes::groups::Inputs {
            providers: providers.into(),
            catalog: catalog.into(),
            metadata,
            preferences: preferences.into(),
            now,
            defaults: Default::default(),
        },
        Config::default(),
    )
}

fn main() {
    let home = TestSandbox::new();
    let path = home.path(FILE_NAME);
    let store = KeyStore::new(&path);
    let groups = empty_groups();
    let root = Group {
        id: "outer".into(),
        ..Default::default()
    };
    let mut count = 0;
    let mut changes = 0;
    let mut checks = 0;
    for line in io::stdin().lock().lines() {
        let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
        count += 1;
        let records = row["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(record)
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&json!({"version":1,"generation":"fixture","keys":records}))
            .unwrap();
        fs::write(&path, bytes).unwrap();
        let result = store.check(row["secret"].as_str().unwrap(), Timestamp::UNIX_EPOCH);
        assert_eq!(result.is_ok(), row["ok"], "case {count}");
        let Ok(w) = result else { continue };
        assert_eq!(store.still_valid(&w, Timestamp::UNIX_EPOCH), row["current"]);
        assert_eq!(w.limited(), row["limited"]);
        assert_eq!(
            w.issuer.as_ref().map_or("", |k| k.key_id.as_str()),
            row["issuer"]
        );
        assert_eq!(w.browser, row["browser"]);
        assert_eq!(w.quotas, row["quotas"]);
        assert_eq!(w.issues, row["issues"]);
        assert_eq!(json!(w.models), row["models"]);
        let mut members = vec![];
        for c in row["checks"].as_array().unwrap() {
            let p = c["provider"].as_str().unwrap();
            let m = c["model"].as_str().unwrap();
            let path: Vec<String> = serde_json::from_value(c["path"].clone()).unwrap();
            let via = path.iter().filter_map(|v| v.strip_prefix("group/"));
            let via = via.map(|id| Group {
                id: id.into(),
                ..Default::default()
            });
            let member = Member {
                provider: p.into(),
                model: m.into(),
                via: via.map(Into::into).collect(),
                path,
                ..Default::default()
            };
            assert_eq!(
                w.allows_member(&groups, &member),
                c["member"],
                "member case {count}"
            );
            assert_eq!(
                w.allows_model(&groups, p, m),
                c["direct"],
                "model case {count}"
            );
            let actual = w.allows_account(p, c["account"].as_str().unwrap());
            if disjoint(&row, p) {
                assert!(!actual, "disjoint account granted at case {count}");
                changes += usize::from(c["accountOK"] == true);
            } else {
                assert_eq!(actual, c["accountOK"], "account case {count}");
            }
            members.push(member);
            checks += 1;
        }
        assert_eq!(w.allows_group(&groups, &root, &members), row["group"]);
    }
    assert_eq!(count, 1500);
    println!(
        "{count} authentication cases, {checks} candidate checks, {changes} stricter disjoint-account decisions"
    );
}
