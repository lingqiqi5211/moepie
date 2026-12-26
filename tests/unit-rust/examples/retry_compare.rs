//! Read JSON lines produced by tests/retry/oracle.py against the legacy checkout.
use moepie_gateway::retry::{Budget, Fact, Refusal, Route, RouteRequest, Sent, effort, resume};
use moepie_protocol::ir::{Choice, Content, Opaque, Part, Request, Role, Turn};
use moepie_protocol::{Protocol, quirks::Rules, string};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, BufRead},
};

fn vertex(err: Refusal<'_>) -> bool {
    let mut req = Request::default();
    let mut call = Part::from(Content::Call {
        id: "id".into(),
        name: "f".into(),
        arguments: "{}".into(),
    });
    call.signature = Some(Opaque {
        issuer: "gemini".into(),
        data: "sig".into(),
    });
    req.turns.push(Turn {
        role: Role::Assistant,
        parts: vec![call],
    });
    let mut first = RouteRequest(req);
    let changed = Budget::default().vertex(&mut first, err);
    if changed {
        assert!(first.0.turns[0].parts[0].signature.is_none());
    }
    changed
}

fn refuse(message: &str) -> Refusal<'_> {
    Refusal {
        status: 400,
        message,
    }
}
fn filled(r: Route<'_>, sent: Sent<'_>, err: Refusal<'_>) -> Vec<u8> {
    let first = Budget::default().decide(
        r,
        Sent {
            filled: Some("max_tokens"),
            ..sent
        },
        err,
    );
    let next = Sent {
        body: first.body.as_ref().unwrap(),
        filled: Some("max_completion_tokens"),
        ..sent
    };
    let second = first.next.decide(
        r,
        next,
        refuse(r#"{"param":"max_completion_tokens","message":"Invalid value"}"#),
    );
    let renamed = first.replay.apply(r, sent).unwrap().0;
    let replayed = second
        .replay
        .apply(
            r,
            Sent {
                body: &renamed,
                ..sent
            },
        )
        .unwrap()
        .0;
    assert_eq!(second.body.unwrap(), replayed);
    replayed
}

fn trial(r: Route<'_>, sent: Sent<'_>, err: Refusal<'_>) -> bool {
    let s = Sent {
        chat_only: true,
        translated_turn: true,
        ..sent
    };
    let first = Budget::default().decide(
        r,
        s,
        refuse("tools with reasoning_effort are not supported, set reasoning_effort to 'none'"),
    );
    let next = Sent {
        body: first.body.as_ref().unwrap(),
        ..s
    };
    let d = first.next.decide(r, next, err);
    let stream = first
        .next
        .stream(r, next, Refusal { status: 502, ..err }, None);
    assert_eq!(stream.restore_tools_error, d.restore_tools_error);
    for result in [&stream, &d] {
        assert!(result.body.is_none());
        assert_eq!(result.now.contains(&Fact::Off), result.restore_tools_error);
    }
    d.restore_tools_error
}

fn review(
    row: &Value,
    r: Route<'_>,
    sent: Sent<'_>,
    err: Refusal<'_>,
) -> Option<(bool, String, String)> {
    let bytes = |body: Vec<u8>| Some((true, String::from_utf8(body).unwrap(), String::new()));
    match string(&row["kind"]) {
        "merged" => {
            let cut = resume::Cut {
                text: err.message,
                ..Default::default()
            };
            let plan = resume::plan(Rules::new("", "", ""), r.wire, sent.body, cut).unwrap();
            let v: Value = serde_json::from_slice(&plan.body).unwrap();
            bytes(serde_json::to_vec(&v).unwrap())
        }
        "cap" if row["sent"] == "adaptive" => {
            let body = br#"{"max_tokens":32000,"thinking":{"type":"adaptive"}}"#;
            let adapted = Sent {
                body,
                before_adaptive: Some(sent.body),
                ..sent
            };
            let enabled = refuse("thinking.type must be enabled");
            let mut results = Vec::new();
            for (a, b) in [(enabled, err), (err, enabled)] {
                let first = Budget::default().decide(r, adapted, a);
                let next = Sent {
                    body: first.body.as_ref().unwrap(),
                    ..adapted
                };
                let second = first.next.decide(r, next, b);
                results.push(second.body.unwrap());
            }
            assert_eq!(results[0], results[1]);
            bytes(results.pop().unwrap())
        }
        "filled" => bytes(filled(r, sent, err)),
        "update" => {
            let d = Budget::default().decide(r, sent, err);
            let encoded = Sent {
                body: sent.before_updates.unwrap(),
                ..Sent::default()
            };
            let replayed = d.replay.apply(r, encoded).unwrap().0;
            assert_eq!(d.body.unwrap(), replayed);
            bytes(replayed)
        }
        "trial" => Some((trial(r, sent, err), String::new(), String::new())),
        _ => None,
    }
}
fn compare(row: &Value) -> (bool, String, String) {
    let flag = |ok| (ok, String::new(), String::new());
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
        key_id: None,
        account: Some("a"),
    };
    let sent = Sent {
        body,
        before_updates: (row["kind"] == "update").then(|| string(&row["plain"]).as_bytes()),
        chat_only: row["kind"] == "tools",
        ..Sent::default()
    };
    if row["format"] == "review"
        && let Some(result) = review(row, r, sent, err)
    {
        return result;
    }
    match string(&row["kind"]) {
        "channel" => return flag(moepie_gateway::retry::endpoint(err, true).is_some()),
        "account" => {
            return match effort::account(r, err, string(&row["sent"]), &[]) {
                Some(Fact::Account { takes, .. }) => (true, String::new(), takes.join(",")),
                _ => flag(false),
            };
        }
        "forced" => {
            let req = Request {
                choice: Some(Choice::Required),
                ..Request::default()
            };
            return flag(
                Budget::default()
                    .unforce(&mut RouteRequest(req), err)
                    .is_some(),
            );
        }
        "vertex" => return flag(vertex(err)),
        "stream" => return flag(effort::stream(err, string(&row["sent"]), None)),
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
            if row["format"] == "review" {
                assert!(echo.end(resume::End::Retry).is_none());
            }
            return (true, output, String::new());
        }
        _ => (),
    }
    let d = Budget::default().decide(r, sent, err);
    (
        d.body.is_some(),
        String::from_utf8(d.body.unwrap_or_default()).unwrap(),
        if row["kind"] == "effort" {
            match d.now.first() {
                Some(Fact::Level(e)) => e.clone(),
                Some(Fact::Off) => "off".into(),
                _ => String::new(),
            }
        } else {
            String::new()
        },
    )
}
// Only known envelope artifacts can differ from Go on the raw JSON. Require
// the same decision, bytes and learned values as Go on that row's plain text.
fn decoded_difference(row: &Value, plain: &Value, actual: &(bool, String, String)) -> bool {
    let kind = string(&row["kind"]);
    let format = string(&row["format"]);
    let allowed = match (kind, format) {
        ("message" | "token" | "refs" | "shape", "unicode") | ("channel" | "thinking", "relay") => {
            !row["retry"].as_bool().unwrap() && actual.0
        }
        ("refs", "openai" | "gemini") => {
            row["retry"] == true
                && !actual.0
                && plain["msg"] == "tool_reference forgot required field"
        }
        ("account", "openai" | "anthropic" | "gemini" | "relay" | "unicode") => {
            row["mark"] == "" && actual.2 == "none,low"
        }
        _ => false,
    };
    allowed
        && ["kind", "wire", "body", "status", "sent"]
            .iter()
            .all(|&k| row[k] == plain[k])
        && plain["retry"] == actual.0
        && plain["out"] == actual.1
        && plain["mark"] == actual.2
}
// The old parser can learn a code as the cap or retry an unrelated field.
// Check both outcomes explicitly, including bytes for the corrected cap.
fn guarded_difference(row: &Value, actual: &(bool, String, String)) -> bool {
    if row["retry"] != true || row["mark"] != "" || !actual.2.is_empty() {
        return false;
    }
    let msg: Value = serde_json::from_str(string(&row["msg"])).unwrap();
    let stop = !actual.0 && actual.1.is_empty();
    match (string(&row["format"]), string(&row["kind"])) {
        ("parentheses", "cap") => {
            let body = string(&row["body"]);
            let text = string(&msg["error"]["message"]);
            if text.ends_with("8192 (2013)") {
                row["out"] == body.replace("200000", "2013")
                    && actual.0
                    && actual.1 == body.replace("200000", "8192")
            } else {
                text.ends_with("error (1210)")
                    && row["out"] == body.replace("200000", "1210")
                    && stop
            }
        }
        ("param", "required" | "stream") => {
            let error = msg.pointer("/response/error").unwrap_or(&msg["error"]);
            matches!(
                string(&error["param"]),
                "messages[1].reasoning_content" | "reasoning.summary"
            ) && stop
        }
        _ => false,
    }
}
// Check both sides of a legacy blind spot. Never accept a different cap,
// effort, output spelling or account restriction merely because it was nested.
fn envelope_difference(row: &Value, actual: &(bool, String, String)) -> bool {
    if row["format"] != "envelope" || row["status"] != 400 || !actual.2.is_empty() {
        return false;
    }
    let msg = string(&row["msg"]);
    let kind = string(&row["kind"]);
    if msg.contains("text.verbosity") {
        if actual.0 || !actual.1.is_empty() || row["retry"] != true {
            return false;
        }
        return match kind {
            "account" | "stream" => row["out"] == "" && row["mark"] == "",
            "effort" => row["out"] == r#"{"reasoning":{"effort":"low"}}"# && row["mark"] == "off",
            _ => false,
        };
    }
    if row["retry"] != false || row["out"] != "" || row["mark"] != "" || !actual.0 {
        return false;
    }
    match kind {
        "thinking" if msg.contains(r#"\u601d"#) || msg.contains(r#"\"none"#) => actual.1 == "{}",
        "refs" if msg == "Unexpected 'tool_reference' block" => {
            actual.1
                == r#"{"messages":[{"content":[{"content":[{"text":"Tool f is loaded and can be called now.","type":"text"}],"type":"tool_result"}]}]}"#
        }
        "forced" if msg.contains(r#"\u0022tool\u0022"#) => actual.1.is_empty(),
        _ => false,
    }
}
fn main() {
    let mut counts = BTreeMap::new();
    let mut plain = Value::Null;
    let mut failed = 0;
    for line in io::stdin().lock().lines().take(50000) {
        let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if row["format"] == "plain" {
            plain = row.clone();
        }
        let actual = compare(&row);
        let (retry, ref bytes, ref mark) = actual;
        let key = format!("{}/{}", string(&row["kind"]), string(&row["wire"]));
        let group = counts.entry(key).or_insert([0usize; 6]);
        group[usize::from(retry)] += 1;
        let expected = &row["contract"];
        if !expected.is_null() {
            assert_eq!(row["format"], "review");
            let reference = serde_json::json!([row["retry"], row["out"], row["mark"]]);
            assert_eq!(reference, expected[0], "legacy outcome for {row}");
            assert_eq!(
                serde_json::json!(actual),
                expected[1],
                "retry contract for {row}"
            );
            group[5] += usize::from(expected[0] != expected[1]);
            continue;
        }
        if row["retry"] != retry || row["out"] != *bytes || row["mark"] != *mark {
            if decoded_difference(&row, &plain, &actual) {
                group[4] += 1;
                continue;
            }
            if envelope_difference(&row, &actual)
                || (matches!(string(&row["format"]), "parentheses" | "param")
                    && guarded_difference(&row, &actual))
            {
                group[5] += 1;
                continue;
            }
            let semantic = serde_json::from_str::<Value>(bytes)
                .ok()
                .is_some_and(|v| Some(v) == serde_json::from_str(string(&row["out"])).ok());
            eprintln!(
                "{}",
                serde_json::json!({"row":row,"actual":bytes,"retry":retry,"mark":mark})
            );
            group[if semantic { 2 } else { 3 }] += 1;
            failed += 1;
        }
    }
    assert!(!counts.is_empty());
    for (name, c) in counts {
        println!(
            "{name} stop={} retry={} spelling={} mismatch={} decoded={} guarded={}",
            c[0], c[1], c[2], c[3], c[4], c[5]
        );
    }
    assert_eq!(failed, 0);
}
