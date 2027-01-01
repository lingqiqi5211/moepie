//! Both tools are explicit local stand-ins. They consume bytes, never evaluate code.
use super::*;
use moepie_core::{
    accounts::antigravity::{Entry, Slot},
    logins,
};

const SERVICE: &str = "Codex Auth";
const ACCOUNT: &str = "cli|row";
const PREFIX: &[u8] = b"add-generic-password -U -s Codex\\ Auth -a cli\\|row -w ";
const LONG: &[u8] = &[b't'; 4300];

fn tools(mode: &str) -> (TestSandbox, Security) {
    let h = TestSandbox::new();
    fs::write(h.path("mode"), mode).unwrap();
    for name in ["security", "runner"] {
        fs::write(h.path(name), include_bytes!("tool.py")).unwrap();
        fs::set_permissions(h.path(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let seconds = if mode.contains("timeout") { 6 } else { 10 };
    let wait = Duration::from_secs(seconds);
    let s = Security::fixture(&h.path("security"), wait, wait).unwrap();
    if mode == "unconfigured" {
        return (h, s);
    }
    let runner = if mode == "missing-runner" {
        "missing"
    } else {
        "runner"
    };
    let s = s.with_script(&h.path(runner)).unwrap();
    (h, s)
}

fn events(h: &TestSandbox) -> String {
    fs::read_to_string(h.path("events"))
        .unwrap_or_default()
        .lines()
        .collect::<Vec<_>>()
        .join(" ")
}
async fn put(s: &Security, bytes: &[u8]) -> Result<(), Error> {
    s.put(SERVICE, ACCOUNT, &Secret(bytes.to_vec())).await
}
fn installed(h: &TestSandbox, bytes: &[u8]) {
    assert!(fs::read(h.path("item")).is_ok_and(|data| data == bytes));
    assert!(fs::read(h.path("service")).is_ok_and(|data| data == SERVICE.as_bytes()));
    assert!(fs::read(h.path("account")).is_ok_and(|data| data == ACCOUNT.as_bytes()));
}

#[tokio::test]
async fn short_writes_escape_each_byte_and_ignore_runtime_warnings() {
    let (h, s) = tools("warning");
    let value = "a_./:,@%+=- \"'\\$中".as_bytes();
    assert_eq!(put(&s, value).await, Ok(()));
    assert_eq!(events(&h), "update");
    let mut expected = PREFIX.to_vec();
    expected.extend_from_slice(b"a_./:,@%+=-\\ \\\"\\'\\\\\\$\\\xe4\\\xb8\\\xad\n");
    assert!(fs::read(h.path("line")).unwrap() == expected);
    installed(&h, value);
}

#[tokio::test]
async fn interactive_limit_includes_the_newline() {
    for size in [4095, 4096] {
        let (h, s) = tools("ok");
        fs::write(h.path("item"), b"before").unwrap();
        let value = vec![b'x'; size - PREFIX.len() - 1];
        assert_eq!(put(&s, &value).await, Ok(()), "size={size}");
        assert_eq!(events(&h), if size == 4095 { "update" } else { "script" });
        if size == 4095 {
            assert_eq!(fs::metadata(h.path("line")).unwrap().len(), 4095);
        }
        installed(&h, &value);
    }
}

#[tokio::test]
async fn controls_and_empty_values_do_not_start_an_interactive_line() {
    for value in [&b"\x01A\nB\r\t"[..], b"\x7f", b"", b"\0", b"\x7f\xff"] {
        let (h, s) = tools("ok");
        fs::write(h.path("item"), b"before").unwrap();
        assert_eq!(put(&s, value).await, Ok(()));
        assert_eq!(events(&h), "script");
        installed(&h, value);
    }
}

#[tokio::test]
async fn a_late_interactive_error_is_not_lost_behind_a_warning() {
    let (h, s) = tools("late-error");
    assert_eq!(put(&s, b"test").await, Err(Error::Unavailable));
    assert_eq!(events(&h), "update");
}

#[tokio::test]
async fn diagnostics_never_echo_any_encoding_of_the_input() {
    let (h, s) = tools("echo");
    let error = put(&s, br#"test "k"\z$"#).await.unwrap_err();
    assert_eq!(events(&h), "update");
    let message = format!("{error} {error:?}");
    for form in [
        r#"test "k"\z$"#,
        r#"test\ \"k\"\\z\$"#,
        r#"test \"k\"\\z$"#,
        r#""test \"k\"\\z$""#,
        "7465737420226b225c7a24",
        "7465737420226B225C7A24",
        "dGVzdCAiayJceiQ=",
    ] {
        assert!(!message.contains(form), "diagnostic exposes input");
    }
}

#[tokio::test]
async fn new_long_item_uses_create_only_then_updates_in_place() {
    for mode in ["ok", "concurrent"] {
        let (h, s) = tools(mode);
        let value = "合成值\\\"".repeat(1000);
        assert_eq!(put(&s, value.as_bytes()).await, Ok(()));
        assert_eq!(events(&h), "script create script");
        assert!(fs::read(h.path("line")).unwrap().ends_with(b" -w \\{\\}\n"));
        installed(&h, value.as_bytes());
    }
}

#[tokio::test]
async fn explicit_status_never_uses_arguments_even_when_the_runner_fails() {
    for (mode, expected) in [
        ("denied", Error::Refused),
        ("locked", Error::Locked),
        ("other-status", Error::Unavailable),
        ("nonzero-status", Error::Refused),
    ] {
        let (h, s) = tools(mode);
        fs::write(h.path("item"), b"before").unwrap();
        assert_eq!(put(&s, LONG).await, Err(expected), "{mode}");
        assert_eq!(events(&h), "script");
        assert!(fs::read(h.path("item")).unwrap() == b"before");
    }
}

#[tokio::test]
async fn only_missing_status_uses_the_legacy_argument_path() {
    for (mode, history) in [
        ("nostatus", "script argument"),
        ("missing-runner", "argument"),
        ("create-fallback", "script create script argument"),
    ] {
        let (h, s) = tools(mode);
        assert_eq!(put(&s, LONG).await, Ok(()));
        assert_eq!(events(&h), history);
        assert!(fs::read(h.path("item")).unwrap() == LONG);
    }
}

#[tokio::test]
async fn a_timed_out_runner_is_reaped_without_fallback() {
    let (h, s) = tools("timeout");
    assert_eq!(put(&s, LONG).await, Err(Error::Timeout));
    assert_eq!(events(&h), "script");
    let pid = fs::read_to_string(h.path("pid"))
        .expect("the synthetic runner did not start before its six-second deadline");
    assert!(pid.parse::<u32>().unwrap() > 1);
    let out = h
        .command("/bin/kill")
        .args(["-0", &pid])
        .output(Duration::from_secs(3))
        .await
        .unwrap();
    assert!(!out.status.success());
}

#[tokio::test]
async fn unconfigured_fixture_never_searches_for_an_external_runner() {
    let (h, s) = tools("unconfigured");
    assert_eq!(put(&s, LONG).await, Err(Error::Unavailable));
    assert!(events(&h).is_empty());
}

#[tokio::test]
async fn a_concurrent_empty_item_is_not_ours_to_remove() {
    let (h, s) = tools("concurrent-empty");
    assert_eq!(put(&s, LONG).await, Err(Error::Refused));
    assert_eq!(events(&h), "script create script");
    assert!(fs::read(h.path("item")).unwrap() == b"{}");
}

#[tokio::test]
async fn a_second_write_uses_the_remaining_time_and_cleans_up_after_timeout() {
    let (h, s) = tools("shared-timeout");
    assert_eq!(put(&s, LONG).await, Err(Error::Timeout));
    assert_eq!(events(&h), "script create script find delete");
    assert!(!h.path("item").exists());
}

#[tokio::test]
async fn failed_second_write_removes_only_its_own_unchanged_placeholder() {
    for (mode, left) in [
        ("refuse-second", None),
        ("changed", Some(&b"other"[..])),
        ("similar", Some(b"{} ")),
        ("delete-refused", Some(b"{}")),
    ] {
        let (h, s) = tools(mode);
        assert!(put(&s, LONG).await.is_err());
        let cleanup = matches!(mode, "refuse-second" | "delete-refused");
        assert_eq!(
            events(&h),
            if cleanup {
                "script create script find delete"
            } else {
                "script create script find"
            }
        );
        assert!(fs::read(h.path("item")).ok().as_deref() == left);
    }
}

#[tokio::test]
async fn absent_antigravity_entry_never_overwrites_a_concurrent_create() {
    for value in [LONG, b"small"] {
        let (h, s) = tools("concurrent");
        assert_eq!(
            s.change(Slot::Legacy, None, Some(value)).await,
            Err(logins::Error::Conflict)
        );
        assert_eq!(events(&h), "find create");
        assert!(fs::read(h.path("item")).unwrap() == b"other");
    }
}

#[tokio::test]
async fn antigravity_compares_before_creating_and_replacing_long_values() {
    let (h, s) = tools("ok");
    let slot = Slot::Unified;
    assert_eq!(s.check_write(slot, LONG, false), Ok(()));
    s.change(slot, None, Some(LONG)).await.unwrap();
    assert_eq!(
        s.change(slot, Some(b"stale"), Some(LONG)).await,
        Err(logins::Error::Conflict)
    );
    let changed = "长值".repeat(1000);
    s.change(slot, Some(LONG), Some(changed.as_bytes()))
        .await
        .unwrap();
    assert_eq!(events(&h), "find create script find find script");
    assert!(fs::read(h.path("item")).unwrap() == changed.as_bytes());
}

#[tokio::test]
async fn upsert_rechecks_the_item_without_parsing_a_localized_create_error() {
    let (h, s) = tools("localized");
    assert_eq!(put(&s, LONG).await, Ok(()));
    assert_eq!(events(&h), "script create script");
    installed(&h, LONG);

    let (h, s) = tools("refuse-create");
    assert_eq!(put(&s, LONG).await, Err(Error::Refused));
    assert_eq!(events(&h), "script create script");
    assert!(!h.path("item").exists());
}
