use super::*;
use std::time::Duration;

// A separate process lets the CLI read its actual stdin without changing
// the test runner's own input, working directory or environment.
#[test]
fn read_keys() {
    if moepie_unit_tests::role().as_deref() != Some("management-input") {
        return;
    }
    let root = std::env::current_dir().unwrap();
    assert!(root.join("input").is_file() && root.join("v2").is_dir());
    let add = || run(&root, &["gateway-key", "add", "stdin", "--key", "-"]);
    assert!(add().is_err());
    assert!(add().is_err());
    let inserted = add().unwrap();
    assert_eq!(inserted.trim(), "synthetic-stdin");
    let output = run(&root, &["provider", "key", "relay", "-"]).unwrap();
    assert!(output.contains("••••") && !output.contains("synthetic"));
    assert!(add().is_err());
}

#[tokio::test]
async fn stdin_is_bounded_and_consumes_just_one_line_per_secret() {
    let s = fixture();
    seed(&s);
    let input = s.path("input");
    fs::write(
        &input,
        format!(
            "{}\n\nsynthetic-stdin\r\nsynthetic-provider-stdin\n",
            "a".repeat(65536)
        ),
    )
    .unwrap();
    let out = s
        .command(std::env::current_exe().unwrap())
        .args(["streams::read_keys", "--exact"])
        .env("MOEPIE_TEST_ROLE", "management-input")
        .stdin(fs::File::open(input).unwrap())
        .output(Duration::from_secs(20))
        .await
        .unwrap();
    assert!(out.status.success());
    assert_eq!(keys(&s).list().unwrap().keys.len(), 1);
    assert!(keys(&s).check("synthetic-stdin", now()).is_ok());
    assert_eq!(
        providers(&s).snapshot().get("relay").unwrap().keys[0].secret(),
        "synthetic-provider-stdin"
    );
}
