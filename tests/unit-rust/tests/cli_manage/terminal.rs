use super::*;
use moepie_cli::{failure, finish, output};
use std::{process::ExitCode, time::Duration};

const NAME: &str = "Lab\u{7f}\u{9b}中文\x1b\t  next\nrow";
const LIMIT: usize = 256 * 1024;

// Capture the same stdout and stderr writers used by the executable, in an
// isolated process. The test harness writes its own banners to stdout.
#[test]
fn writer_process() {
    let Some(role) = moepie_unit_tests::role() else {
        return;
    };
    let message = match role.as_str() {
        "display" => {
            let text = "begin:中\x1b[31m色\x1b[0m\r\n\tA\x00\x07\x7f\u{80}\u{9f}B é:end\n";
            output(format_args!("{text}")).unwrap();
            return;
        }
        "errors" => "first\r\n\tsecond\u{9b}\x7f\x1b\x07".to_owned(),
        "plain-error" => format!(
            "Basic authentication missing\nBearer synthetic-label ?key=synthetic\n{}",
            "a".repeat(LIMIT + 1)
        ),
        "preview" => {
            let root = std::env::current_dir().unwrap();
            let link = "moepie://import?name=Lab%1b%7f%c2%9bOne%0a%09Site&chat=https://relay.invalid/v1&key=synthetic-private";
            let Command::Management(cmd) = parse(vec![link.into()]).unwrap().command else {
                panic!("expected import");
            };
            let result = cmd.execute_with_prompt(&root, now(), || Ok("n".into()));
            assert!(result.is_err());
            return;
        }
        _ => return,
    };
    assert_eq!(finish(Err(failure(19, message))), ExitCode::from(19));
}

async fn captured(home: &TestSandbox, role: &str) -> (String, String) {
    let child = home
        .command(std::env::current_exe().unwrap())
        .args(["terminal::writer_process", "--exact", "--nocapture"])
        .env("MOEPIE_TEST_ROLE", role)
        .output(Duration::from_secs(20))
        .await
        .unwrap();
    assert!(child.status.success());
    let stdout = String::from_utf8(child.stdout).unwrap();
    assert!(stdout.contains("1 passed"));
    (stdout, String::from_utf8(child.stderr).unwrap())
}

#[tokio::test]
async fn output_keeps_line_breaks_tabs_and_plain_unicode() {
    let (text, _) = captured(&TestSandbox::new(), "display").await;
    assert!(text.contains("begin:中[31m色[0m\n\tAB é:end\n"));
}

#[tokio::test]
async fn failure_keeps_the_exit_code_and_only_printable_diagnostics() {
    let (_, text) = captured(&TestSandbox::new(), "errors").await;
    assert_eq!(text, "first\n\tsecond\n");
}

#[tokio::test]
async fn ordinary_errors_are_not_redacted_or_clipped_like_service_logs() {
    let (_, text) = captured(&TestSandbox::new(), "plain-error").await;
    let prefix = "Basic authentication missing\nBearer synthetic-label ?key=synthetic\n";
    assert!(text.starts_with(prefix));
    let body = &text[prefix.len()..];
    assert_eq!(body.len(), LIMIT + 2);
    assert!(body.ends_with('\n') && body[..LIMIT + 1].bytes().all(|b| b == b'a'));
}

#[tokio::test]
async fn declining_import_shows_the_real_address_without_changing_any_provider() {
    let s = fixture();
    let before = fs::read(s.path("v2/providers.json")).unwrap();
    let (text, _) = captured(&s, "preview").await;
    assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), before);
    assert!(text.contains("LabOne Site ("));
    assert!(text.contains("Chat\thttps://relay.invalid\n"));
    assert!(!text.contains("/v1"));
    assert!(!text.contains("synthetic-private"));
    assert!(!text.contains(['\x1b', '\x7f', '\u{9b}']));
}

#[test]
fn json_escapes_controls_without_changing_the_issued_name() {
    let s = fixture();
    let json = run(
        s.home(),
        &[
            "gateway-key",
            "issue",
            "--ttl",
            "1h",
            "--name",
            NAME,
            "--json",
        ],
    )
    .unwrap();
    let decoded: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded["name"], NAME);
    assert!(!json.chars().any(|c| c.is_control() && c != '\n'));
}

#[test]
fn group_list_and_details_render_the_name_in_a_single_cell() {
    let s = fixture();
    seed(&s);
    invoke(&s, "group add Team models=relay/a");
    run(s.home(), &["group", "set", "team", &format!("name={NAME}")]).unwrap();
    for cmd in ["groups", "group show team"] {
        let text = invoke(&s, cmd);
        assert!(text.contains("group/team\tLab中文 next row\t"));
    }
}

#[test]
fn key_names_keep_one_table_cell_and_the_original_stored_value() {
    let s = fixture();
    run(s.home(), &["gateway-key", "add", NAME]).unwrap();
    let text = invoke(&s, "gateway-key list");
    assert_eq!(keys(&s).list().unwrap().keys[0].name, NAME);
    assert!(text.contains("\tLab中文 next row\t"));
    assert_eq!(text.lines().count(), 2);
}
