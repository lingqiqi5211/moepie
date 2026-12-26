use super::*;
use moepie_core::access::oidc;

fn owner(s: &TestSandbox) -> String {
    invoke(s, "gateway-key add ci --key synthetic-issuer");
    keys(s).list().unwrap().keys[0].id.clone()
}
fn reject(s: &TestSandbox, command: &str) -> String {
    let message = run(s.home(), &command.split_whitespace().collect::<Vec<_>>())
        .unwrap_err()
        .to_string();
    assert!(!message.contains("synthetic-issuer"));
    message
}
#[test]
fn github_issuance_defaults_and_ordered_claims() {
    let s = fixture();
    let id = owner(&s);
    let add = format!("gateway-key oidc add --key {id} --repo acme/app");
    assert!(reject(&s, &add).contains("issuer <id> on"));
    invoke(&s, &format!("gateway-key issuer {id} on"));
    let result = invoke(&s, &format!("{add} --environment prod --ttl 30m"));
    assert!(result.contains("audience magpie-") && result.contains("30m0s"));
    assert!(result.contains("2 claim(s)") && !result.contains("synthetic-issuer"));
    let list = invoke(&s, "gateway-key oidc list");
    assert_eq!(list, invoke(&s, "gateway-key oidc"));
    assert!(list.contains("environment=prod repository=acme/app"));
    assert!(list.contains(oidc::GITHUB) && !list.contains("synthetic-issuer"));
    let rule = list.lines().nth(1).unwrap().split('\t').next().unwrap();
    assert_eq!(
        invoke(&s, &format!("gateway-key oidc remove {rule}")),
        "OIDC rule removed\n"
    );
    assert!(invoke(&s, "gateway-key oidc").starts_with("No OIDC rules"));
    let second = invoke(
        &s,
        &format!(
            "{add} --claim repository=acme/next --ref refs/heads/main --owner acme --claim extra=a=b"
        ),
    );
    assert!(second.contains("1h0m0s"));
    let list = invoke(&s, "gateway-key oidc");
    assert!(
        list.contains("extra=a=b ref=refs/heads/main repository=acme/next repository_owner=acme")
    );
    invoke(
        &s,
        &format!(
            "gateway-key oidc add --key {id} --issuer https://ci.example/ --claim sub=job --audience build --ttl 1h2m3.5s"
        ),
    );
    let list = invoke(&s, "gateway-key oidc");
    assert!(list.contains("1h2m3s\tbuild\tsub=job\thttps://ci.example\n"));
    assert_eq!(oidc::rules(s.home()).unwrap().len(), 2);
}

#[test]
fn bad_flags_and_scopes_leave_no_rule_file() {
    let s = fixture();
    let id = owner(&s);
    invoke(&s, &format!("gateway-key issuer {id} on"));
    let prefix = format!("gateway-key oidc add --key {id}");
    for bad in [
        "--repo",
        "--owner *",
        "--repo --ref",
        "--ref refs/heads/main",
        "--claim invalid",
        "--unknown synthetic-issuer",
        "--repo acme/app --ttl soon",
        "--repo acme/app --ttl 0s",
        "--repo acme/app --ttl 100ms",
        "--repo acme/app --ttl 59s",
    ] {
        reject(&s, &format!("{prefix} {bad}"));
    }
    for bad in [
        "remove",
        "list x",
        "maybe",
        "add --repo acme/app",
        "add --key synthetic-issuer --repo acme/app",
    ] {
        reject(&s, &format!("gateway-key oidc {bad}"));
    }
    let help = parse(
        [
            "gateway-key",
            "oidc",
            "add",
            "--key",
            "synthetic-issuer",
            "--help",
        ]
        .into_iter()
        .map(Into::into)
        .collect(),
    )
    .unwrap_err();
    assert_eq!(help.code, 0);
    assert!(help.text.contains("gateway-key oidc add") && !help.text.contains("synthetic-issuer"));
    assert!(!oidc::path(s.home()).exists());
    assert!(!s.path("v2/oidc-rules.json.lock").exists());
}

#[test]
fn removal_handles_cannot_delete_a_different_broken_entry() {
    let s = fixture();
    let id = owner(&s);
    invoke(&s, &format!("gateway-key issuer {id} on"));
    invoke(
        &s,
        &format!("gateway-key oidc add --key {id} --repo acme/app"),
    );
    let p = oidc::path(s.home());
    let rule = oidc::read_raw(s.home())
        .unwrap()
        .entries
        .remove(0)
        .rule
        .unwrap();
    let rows = serde_json::json!([rule,rule,{"extra":"synthetic-issuer"},null]);
    fs::write(&p, rows.to_string()).unwrap();
    let list = invoke(&s, "gateway-key oidc list");
    assert_eq!(list.matches("problem:").count(), 4);
    assert!(list.contains("duplicate rule id") && list.contains("malformed rule fields"));
    assert!(!list.contains("synthetic-issuer"));
    assert!(reject(&s, &format!("gateway-key oidc remove {}", rule.id)).contains("Duplicate"));
    let ids: Vec<_> = list
        .lines()
        .skip(1)
        .map(|row| row.split('\t').next().unwrap())
        .collect();
    invoke(&s, &format!("gateway-key oidc remove {}", ids[0]));
    let after = fs::read(&p).unwrap();
    reject(&s, &format!("gateway-key oidc remove {}", ids[2]));
    assert_eq!(fs::read(&p).unwrap(), after);
    for remaining in [2, 1] {
        let list = invoke(&s, "gateway-key oidc");
        let handle = list
            .lines()
            .find(|line| line.contains("problem:"))
            .unwrap()
            .split('\t')
            .next()
            .unwrap();
        invoke(&s, &format!("gateway-key oidc remove {handle}"));
        assert_eq!(oidc::read_raw(s.home()).unwrap().entries.len(), remaining);
    }
    let final_rows = oidc::rules(s.home()).unwrap();
    assert_eq!(final_rows.len(), 1);
    assert_eq!(final_rows[0].parent, id);
}
