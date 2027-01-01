//! Exercise the real service logger. The advertised path is only printed, never fetched.
use super::*;
use moepie_core::clock::SystemClock;
use moepie_server::{assembly::Environment, live::Runtime};
use std::{sync::Arc, time::Duration};

const LIMIT: usize = 256 * 1024;
const PREFIX: &str = "public gateway: ";
const BASE: &str = "http://127.0.0.1:1/";
const WAIT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn service_process() {
    let Some(role) = moepie_unit_tests::role() else {
        return;
    };
    let room = LIMIT - PREFIX.len() - BASE.len() - 1;
    let path = match role.as_str() {
        "exact" => "a".repeat(room),
        "unicode" => format!("a{}end", "界".repeat(LIMIT / 2)),
        "growing" => "&key=a".repeat(36_000),
        "cut" => format!(
            "{}/sk-\x1bant-synthetic00000000000000",
            "a".repeat(room - "/sk-ant-…".len())
        ),
        "closed" => "closed".into(),
        _ => return,
    };
    let env = Environment {
        addr: "127.0.0.1:0".into(),
        public_url: format!("{BASE}{path}"),
        metadata: Some("http://127.0.0.1:0/disabled".into()),
        wsl: Some(Arc::new(|| Ok(Default::default()))),
        ..Default::default()
    };
    let root = std::env::current_dir().unwrap();
    let runtime = Runtime::open(&root, Arc::new(SystemClock)).unwrap();
    let (stop, rx) = tokio::sync::oneshot::channel();
    stop.send(()).unwrap();
    moepie_cli::serve::listen(Arc::new(runtime), env, rx)
        .await
        .unwrap();
    if role == "closed" {
        fs::write(root.join("listener-finished"), b"ok").unwrap();
    }
}

fn service(home: &TestSandbox, role: &str) -> moepie_core::proc::Command {
    home.command(std::env::current_exe().unwrap())
        .args(["diagnostics::service_process", "--exact", "--nocapture"])
        .env("MOEPIE_TEST_ROLE", role)
}

async fn entry(role: &str) -> String {
    let home = fixture();
    let result = service(&home, role).output(WAIT).await.unwrap();
    assert!(result.status.success(), "{:?}", result.status);
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("gateway listening on http://127.0.0.1:"));
    let mut lines = text.split_inclusive('\n').filter(|s| s.starts_with(PREFIX));
    let line = lines.next().unwrap();
    assert!(lines.next().is_none());
    assert!(line.strip_prefix(PREFIX).unwrap().starts_with(BASE));
    line.to_owned()
}

#[tokio::test]
async fn service_limit_counts_the_marker_and_keeps_complete_utf8() {
    let exact = entry("exact").await;
    assert_eq!(exact.len(), LIMIT);
    assert!(exact.ends_with("aa\n"));
    let long = entry("unicode").await;
    assert!((LIMIT - 99..=LIMIT).contains(&long.len()));
    let (prefix, tail) = long.split_once("… (").unwrap();
    assert!(prefix.ends_with('界'));
    let bytes = tail
        .strip_suffix(" more bytes)\n")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert_eq!(
        prefix.len() + bytes,
        PREFIX.len() + BASE.len() + 1 + 3 * (LIMIT / 2) + 4
    );
}

#[tokio::test]
async fn service_measures_after_redaction_even_when_values_grow() {
    let text = entry("growing").await;
    assert!((LIMIT - 99..=LIMIT).contains(&text.len()));
    assert!(text.contains("&key=…&key=…"));
    assert!(!text.contains("&key=a"));
    assert!(text.ends_with(" more bytes)\n"));
}

#[tokio::test]
async fn service_redacts_a_secret_straddling_the_cut_before_clipping() {
    let text = entry("cut").await;
    assert!(text.ends_with("/sk-ant-…\n"));
    assert!(!text.contains("synthetic") && !text.contains('\x1b'));
    assert_eq!(text.len(), LIMIT);
}

#[tokio::test]
async fn raw_diagnostics_clean_before_masking_and_mask_before_clipping() {
    use moepie_core::termsafe::diagnostic;

    // The CLI already cleans its single-line fields. Pass unprocessed lines
    // directly to the service writer to exercise its own ordering.
    let padding = "a".repeat(LIMIT - 36);
    if moepie_unit_tests::role().as_deref() == Some("raw-diagnostic") {
        diagnostic(format_args!(
            "Be\x1barer syntheticBearer ?k\x07ey=syntheticQuery&x=1\n\t\
             s\x1bk-ant-syntheticVendor AIz\u{85}asyntheticGoogle00000000 \
             gh\x7fo_syntheticGithub00000000 ey\rJsynthetic.synthetic.synthetic"
        ));
        diagnostic(format_args!(
            "{padding}/sk-syntheticCut012345678901234567890123456789"
        ));
        return;
    }
    let home = TestSandbox::new();
    let result = home
        .command(std::env::current_exe().unwrap())
        .args([
            "diagnostics::raw_diagnostics_clean_before_masking_and_mask_before_clipping",
            "--exact",
            "--nocapture",
        ])
        .env("MOEPIE_TEST_ROLE", "raw-diagnostic")
        .output(WAIT)
        .await
        .unwrap();
    assert!(result.status.success());
    let text = String::from_utf8(result.stderr).unwrap();
    let (lines, end) = text.split_once(&padding).expect("second entry");
    assert_eq!(lines, "Bearer … ?key=…&x=1\n\tsk-ant-… AIza… gho_… eyJ…\n");
    assert_eq!(end, "/sk-…\n");
}

#[tokio::test]
async fn service_survives_a_closed_stderr_reader() {
    let home = fixture();
    let (read, write) = io::pipe().unwrap();
    drop(read);
    let mut child = service(&home, "closed").stderr(write).spawn().unwrap();
    let status = tokio::time::timeout(WAIT, child.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(0), "{status}");
    assert_eq!(fs::read(home.path("listener-finished")).unwrap(), b"ok");
}
