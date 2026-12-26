use super::*;

#[test]
fn list_move_rotate_remove_and_stale_writes() {
    let s = fixture();
    let store = keys(&s);
    let secret = invoke(&s, "gateway-key add first --key synthetic-first");
    assert_eq!(secret, "synthetic-first\n");
    let other = invoke(&s, "gateway-key add second");
    let list = store.list().unwrap();
    let id = &list.keys[0].id;
    let shown = invoke(&s, "gateway-key");
    assert!(shown.contains("first") && shown.contains("second") && shown.contains("enabled"));
    assert!(shown.contains("\tall\tall\n"));
    assert!(!shown.contains(secret.trim()) && !shown.contains(other.trim()));
    assert_eq!(
        invoke(&s, &format!("gateway-key move {id} 2")),
        "Gateway key moved to place 2\n"
    );
    assert!(store.rotate(id, &list.revision).is_err());
    assert_eq!(&store.list().unwrap().keys[1].id, id);
    let rotated = invoke(&s, &format!("gateway-key rotate {id}"));
    assert!(store.check(rotated.trim(), now()).is_ok());
    assert!(store.check(secret.trim(), now()).is_err());
    assert_eq!(
        invoke(&s, &format!("gateway-key remove {id}")),
        "Gateway key removed\n"
    );
    assert_eq!(store.list().unwrap().keys.len(), 1);
}
#[test]
fn issue_requires_a_live_issuer_and_cannot_expand_its_scope() {
    let s = fixture();
    let key = seed(&s);
    let store = keys(&s);
    invoke(&s, "gateway-key add owner");
    let id = &store.list().unwrap().keys[0].id;
    let action = |verb: &str, args: &str| invoke(&s, &format!("gateway-key {verb} {id} {args}"));
    assert!(action("accounts", "relay/blue").contains(&key));
    assert!(action("accounts", "").contains(&key));
    assert!(action("models", "").contains("relay/*"));
    assert!(action("models", "relay/a relay/a").ends_with("only relay/a\n"));
    assert!(action("quotas", "on").contains("told the quotas"));
    let issue = |model: &str| {
        run(
            s.home(),
            &[
                "gateway-key",
                "issue",
                "--ttl",
                "1h30m",
                "--from",
                id,
                "--models",
                model,
                "--accounts",
                "relay/blue",
                "--cost",
                "5",
                "--tokens",
                "1500",
                "--json",
            ],
        )
    };
    assert!(issue("relay/a").is_err());
    assert!(action("issuer", "on").contains("may issue"));
    assert!(issue("relay/b").is_err());
    let result: serde_json::Value = serde_json::from_str(&issue("relay/a").unwrap()).unwrap();
    let local = moepie_core::clock::TimeZone::system().to_datetime(now());
    assert_eq!(
        result["name"],
        local.strftime("Issued %Y-%m-%d %H:%M").to_string()
    );
    assert_eq!(result["issuer"], *id);
    assert_eq!(result["models"], serde_json::json!(["relay/a"]));
    assert_eq!(
        result["accounts"],
        serde_json::json!([format!("relay/{key}")])
    );
    let list = invoke(&s, "gateway-key list");
    assert!(
        list.contains("issues keys")
            && list.contains(&format!("(issued by {id})"))
            && list.contains("until ")
    );
    assert!(!list.contains("expired") && !list.contains("browser only"));
    assert_eq!(result["limit"]["tokens"], 1500);
    assert_eq!(result["limit"]["cost"], 5.0);
    assert_eq!(result["limit"]["hours"], 2);
    for field in ["cacheReads", "days"] {
        assert!(result["limit"].get(field).is_none(), "{field}");
    }
    let child = result["key"].as_str().unwrap();
    let who = store.check(child, now()).unwrap();
    assert_eq!(who.models, ["relay/a"]);
    assert_eq!(who.accounts, [format!("relay/{key}")]);
    assert!(
        store
            .check(
                child,
                now()
                    .checked_add(std::time::Duration::from_secs(5400))
                    .unwrap()
            )
            .is_err()
    );
    assert!(action("issuer", "off").contains("issues no keys"));
    assert!(action("accounts", "all").contains("every account"));
    assert!(action("models", "all").contains("every model"));
    assert!(action("quotas", "off").contains("told no quotas"));
}
#[test]
fn issued_token_cap_omits_the_unused_cost() {
    let s = fixture();
    let text = invoke(&s, "gateway-key issue --ttl 1h --tokens 1000 --json");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let limit = &value["limit"];
    assert_eq!(limit["tokens"], 1000);
    assert!(limit.get("cost").is_none());
}
#[test]
fn limits_replace_by_window_and_reset_only_the_requested_slot() {
    let s = fixture();
    invoke(&s, "gateway-key add limited");
    let store = keys(&s);
    let id = &store.list().unwrap().keys[0].id;
    let limit = |a: &str| invoke(&s, &format!("gateway-key limit {id} {a}"));
    assert!(limit("list").contains("no limit"));
    let first = limit("day --tokens=1.5k --cache-reads");
    assert!(
        first.contains("1500 left")
            && first.contains("and cache reads")
            && first.contains("State\topen")
    );
    assert!(!first.contains("without a known price"));
    let second = limit("add 5h --cost $2.50");
    assert!(second.contains("Limit 2") && second.contains("$2.50 left"));
    assert!(!second.contains("spent"));
    assert!(limit("day --tokens 2m").contains("2000000 left"));
    let summary = invoke(&s, "gateway-key list");
    assert!(
        summary.contains("$0.00/$2.50 every 5 hours")
            && summary.contains("0/2000000 tokens")
            && !summary.contains("spent until")
    );
    for bad in [
        "reset 0",
        "remove 3",
        "week --cost 2",
        "add 0h --cost 1",
        "add 3651d --tokens 2",
        "off --cost 1",
        "add day --tokens 2",
        "add 5d --cost NaN",
        "add 5d --tokens -2",
        "add 5d --tokens 0",
    ] {
        let cmd = format!("gateway-key limit {id} {bad}");
        let revision = store.list().unwrap().revision;
        assert!(
            run(s.home(), &cmd.split_whitespace().collect::<Vec<_>>()).is_err(),
            "{bad}"
        );
        assert_eq!(store.list().unwrap().revision, revision);
    }
    limit("reset 1");
    assert_eq!(
        store.list().unwrap().keys[0].limits.as_slice()[0].since,
        Some(now())
    );
    assert!(!limit("remove 2").contains("Limit 2"));
    assert!(limit("7d --cost 10").contains("every 7 days"));
    assert!(limit("off").contains("no limit"));
}
#[test]
fn key_report_reads_the_live_ledger_without_starting_a_second_writer() {
    use moepie_core::{access::Edit, clock::TimeZone, usage::Record};
    let s = fixture();
    let store = keys(&s);
    invoke(&s, "gateway-key add report");
    let id = &store.list().unwrap().keys[0].id;
    let db = SqliteLedger::open(&s.path("v2")).unwrap();
    let record = Record {
        provider: "relay".into(),
        model: "unknown".into(),
        caller_key_id: id.clone(),
        input: 105,
        status: 200,
        ..Record::start(now(), &TimeZone::UTC)
    };
    db.try_append(record.recorded().unwrap()).unwrap();
    db.flush().unwrap();
    let out = invoke(&s, &format!("gateway-key limit {id} day --tokens 100"));
    assert!(
        out.contains("105 used of 100, 0 left")
            && out.contains("spent: requests are refused until"),
        "{out}"
    );
    let list = invoke(&s, "gateway-key list");
    let until = list
        .split_once("spent until ")
        .unwrap()
        .1
        .split_once(')')
        .unwrap()
        .0;
    assert_eq!(until.len(), "12-31 23:59".len(), "{until}");
    for (edit, expected) in [
        (Edit::BrowserOnly, "browser only"),
        (Edit::Enabled(false), "disabled"),
    ] {
        store
            .edit(id, &store.list().unwrap().revision, edit, now())
            .unwrap();
        assert!(invoke(&s, "gateway-key list").contains(expected));
    }
    db.close().unwrap();
    let raw = invoke(&s, "gateway-key issue --ttl 15m");
    assert!(store.check(raw.trim(), now()).is_ok());
    for flag in ["--tokens", "--cost"] {
        assert!(
            run(
                s.home(),
                &["gateway-key", "issue", "--ttl", "1h", flag, "0"]
            )
            .is_err()
        );
    }
}
