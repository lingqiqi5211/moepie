use super::calendar::*;
use super::*;
use std::{fs, path::PathBuf};

fn load(db: &SqliteLedger, file: PathBuf) {
    use std::io::{BufRead, BufReader};
    for (i, line) in BufReader::new(fs::File::open(file).unwrap())
        .lines()
        .enumerate()
    {
        let row: Record = serde_json::from_str(&line.unwrap()).unwrap();
        db.try_append(row.recorded().unwrap()).unwrap();
        if i % 1000 == 999 {
            db.flush().unwrap();
        }
    }
    db.flush().unwrap();
}
fn check_groups(a: &Value, b: &Value, key: &str) {
    let list = |v: &Value| {
        v[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|g| {
                json!([
                    g["id"],
                    g["calls"],
                    g["input"],
                    g["output"],
                    g["rows"],
                    g["agent"],
                    g["model"],
                    g["provider"],
                    g["account"],
                    g["host"],
                    g["asked"],
                    g["sub"],
                    g["billing"],
                    g["first"],
                    g["last"]
                ])
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(list(a), list(b), "{key}");
}
fn check_chart(a: &Value, b: &Value) {
    assert_eq!(a["bucket"], b["bucket"]);
    let points = |v: &Value| {
        v["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p["label"], p["time"], p["calls"], p["input"], p["output"]]))
            .collect::<Vec<_>>()
    };
    assert_eq!(points(a), points(b));
    for (p, r) in a["series"]
        .as_array()
        .unwrap()
        .iter()
        .zip(b["series"].as_array().unwrap())
    {
        for dim in ["provider", "modelAt", "agent", "callerKey", "model"] {
            let parts = |p: &Value| {
                p["by"][dim]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            json!([
                                v["calls"],
                                v["tokens"],
                                v["cost"].as_f64().unwrap_or_default()
                            ]),
                        )
                    })
                    .collect::<std::collections::BTreeMap<_, _>>()
            };
            assert_eq!(parts(p), parts(r), "{dim}");
        }
    }
}
#[tokio::test]
#[ignore = "requires OWN_BENCH and an isolated 200000-record fixture"]
async fn bench() {
    let dir = PathBuf::from(std::env::var_os("OWN_BENCH_DIR").unwrap());
    let db = SqliteLedger::open(&dir.join("measurement")).unwrap();
    if std::env::var("OWN_BENCH").unwrap() == "setup" {
        load(&db, dir.join("large.jsonl"));
        return;
    }
    let zone = TimeZone::get("America/New_York").unwrap();
    let d = local(&db, &zone);
    let r = request("/?period=all&limit=100");
    let start = std::time::Instant::now();
    let out = text(requests(call(&r, None), &d), 200).await;
    eprintln!("Rust {} bytes {:?}", out.len(), start.elapsed());
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["total"], 200000);
    assert_eq!(v["rows"].as_array().unwrap().len(), 100);
}
#[tokio::test]
#[ignore = "requires OWN_CALENDAR with 0.1.17 fixture.jsonl and expected.jsonl"]
async fn replay_calendar() {
    let dir = PathBuf::from(std::env::var_os("OWN_CALENDAR").unwrap());
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    load(&db, dir.join("fixture.jsonl"));
    let zone = TimeZone::get("America/New_York").unwrap();
    let d = local(&db, &zone);
    let expected = fs::read_to_string(dir.join("expected.jsonl")).unwrap();
    assert_eq!(expected.lines().count(), 14);
    for line in expected.lines() {
        let (raw, v): (String, Value) = serde_json::from_str(line).unwrap();
        eprintln!("{raw}");
        let got = if raw == "summary" {
            body(summary(call(&request("/?period=all"), None), &d), 200).await
        } else {
            query(&d, &raw).await
        };
        for key in [
            "total",
            "offset",
            "calls",
            "input",
            "output",
            "errors",
            "since",
            "sessionCount",
            "groupCount",
        ] {
            assert_eq!(got[key], v[key], "{key}")
        }
        let cost = |v: &Value| v["cost"].as_f64().unwrap();
        if raw == "summary" && v["unpriced"] == 7 {
            // 0.1.17's indexed summary discarded the explicit costs of
            // these synthetic gateway records. Its request page kept them.
            assert_eq!(cost(&v), 0.0);
            assert_eq!(cost(&got), 1.75);
            assert_eq!(got["unpriced"], 0);
            assert_eq!(v["billing"]["sub_value"], 0);
            assert_eq!(
                got["billing"],
                json!({"sub_calls":7,"sub_value":1.75,"actual_calls":0,"actual_cost":0.0})
            );
        } else {
            assert_eq!(cost(&got), cost(&v), "cost {raw}");
            assert_eq!(got["unpriced"], v["unpriced"]);
        }
        check_chart(&got, &v);
        for key in [
            "groups",
            "callerKeys",
            "agents",
            "providers",
            "accounts",
            "models",
            "sessions",
            "providerKeys",
        ] {
            check_groups(&got, &v, key)
        }
        for panel in ["by", "chartBy"] {
            for dim in ["provider", "modelAt", "agent", "callerKey", "model"] {
                for (a, b) in got[panel][dim]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .zip(v[panel][dim].as_array().into_iter().flatten())
                {
                    assert_eq!(
                        a["cost"].as_f64().unwrap_or_default(),
                        b["cost"].as_f64().unwrap_or_default(),
                        "{panel} {dim}"
                    );
                }
                check_groups(&got[panel], &v[panel], dim)
            }
        }
        let ids = |v: &Value| {
            v["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| json!([r["session"], r["in"], r["model"]]))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&got), ids(&v));
    }
}
