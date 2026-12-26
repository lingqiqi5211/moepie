//! Read JSON lines produced by tests/retry/oracle.py against the legacy checkout.
use moepie_gateway::retry::{Budget, Refusal, Route, Sent, effort, resume};
use moepie_protocol::{Protocol, quirks::Rules, string};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, BufRead},
};

fn compare(row: &Value) -> (bool, String) {
    let wire: Protocol = serde_json::from_value(row["wire"].clone()).unwrap();
    let msg = string(&row["msg"]);
    let err = Refusal {
        message: msg,
        status: row["status"].as_u64().unwrap().try_into().unwrap(),
    };
    let body = string(&row["body"]).as_bytes();
    let r = Route {
        provider: "p",
        model: "m",
        wire,
        account: Some("a"),
    };
    match string(&row["kind"]) {
        "channel" => {
            return (
                moepie_gateway::retry::endpoint(err, true).is_some(),
                String::new(),
            );
        }
        "account" => {
            return (
                effort::account(r, err, "high", &[]).is_some(),
                String::new(),
            );
        }
        "stream" => return (effort::stream(err, "none", None), String::new()),
        "echo" => {
            let cut = resume::Cut {
                text: msg,
                ..resume::Cut::default()
            };
            let mut echo = resume::plan(
                Rules::new("localhost", "", "kimi"),
                wire,
                br#"{"messages":[]}"#,
                cut,
            )
            .unwrap()
            .echo;
            let output = row["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| echo.text(string(v)))
                .collect();
            return (true, output);
        }
        _ => (),
    }
    let d = Budget::default().decide(
        r,
        Sent {
            body,
            chat_only: row["kind"] == "tools",
            ..Sent::default()
        },
        err,
    );
    (
        d.body.is_some(),
        String::from_utf8(d.body.unwrap_or_default()).unwrap(),
    )
}
fn main() {
    let mut counts = BTreeMap::new();
    let mut failed = 0;
    for line in io::stdin().lock().lines().take(50000) {
        let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let (retry, bytes) = compare(&row);
        let key = format!("{}/{}", string(&row["kind"]), string(&row["wire"]));
        let group = counts.entry(key).or_insert([0usize; 4]);
        group[usize::from(retry)] += 1;
        if row["retry"] != retry || row["out"] != bytes {
            let semantic = serde_json::from_str::<Value>(&bytes)
                .ok()
                .is_some_and(|v| Some(v) == serde_json::from_str(string(&row["out"])).ok());
            if group[2] + group[3] == 0 {
                eprintln!("{row} => {retry} {bytes}");
            }
            group[if semantic { 2 } else { 3 }] += 1;
            failed += 1;
        }
    }
    assert!(!counts.is_empty());
    for (name, c) in counts {
        println!(
            "{name} stop={} retry={} spelling={} mismatch={}",
            c[0], c[1], c[2], c[3]
        );
    }
    assert_eq!(failed, 0);
}
