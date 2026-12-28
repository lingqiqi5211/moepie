use super::*;
use moepie_core::proc::Command;

const TEST: &str = "serving::pi::serving_reports_verified_pi_incompatibility_without_plugin_text";
const CHILD: &str = "MOEPIE_E2_PI_DIAGNOSTIC_CHILD";
const ZCODE: &str = "gateway: pi-zcode@0.1.4 requires a shared Pi auth.json. This host cannot isolate its accounts. Saved sign-ins were kept.";
const CURSOR: &str = "gateway: @rahularya01/pi-cursor@1.4.39 uses shared Pi auth.json and system credentials. This host cannot isolate its accounts. Saved sign-ins were kept.";
const PRIVATE: &str = "fixture-private-forged-diagnostic";

#[tokio::test]
async fn serving_reports_verified_pi_incompatibility_without_plugin_text() {
    let s = TestSandbox::new();
    if std::env::var_os(CHILD).is_some() {
        run_service(&s).await;
        return;
    }
    let mut cmd = Command::new(&std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture"])
        .current_dir(s.home())
        .env_clear()
        .env(CHILD, "1");
    for (key, value) in s.environment() {
        cmd = cmd.env(key, value);
    }
    if let Some(path) = std::env::var_os("MOEPIE_TEST_BUN") {
        cmd = cmd.env("MOEPIE_TEST_BUN", path);
    }
    let output = cmd.output(Duration::from_secs(45)).await.unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"));
    for line in [ZCODE, CURSOR] {
        assert_eq!(
            stderr.lines().filter(|text| *text == line).count(),
            1,
            "{stderr}"
        );
    }
    for marker in [
        PRIVATE,
        "\x1b",
        "blocked-zcode",
        "blocked-cursor",
        "untrusted.ts",
    ] {
        assert!(!stderr.contains(marker), "unexpected text in diagnostics");
    }
}

async fn run_service(s: &TestSandbox) {
    let blocked = |dir: &str, name: &str, version: &str, main: &str| {
        let dir = s.path(dir);
        let entry = dir.join(main);
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(
            dir.join("package.json"),
            json!({
                "name":name, "version":version, "main":main, "pi":{"extensions":[main]}
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            &entry,
            "await Bun.write('blocked-import', 'ran'); export default () => ({});",
        )
        .unwrap();
        (dir, entry)
    };
    let (zcode, zcode_entry) = blocked("blocked-zcode", "pi-zcode", "0.1.4", "src/index.ts");
    let (_, cursor) = blocked(
        "blocked-cursor",
        "@rahularya01/pi-cursor",
        "1.4.39",
        "dist/index.js",
    );
    fs::write(s.path("untrusted.ts"), format!(
        "console.warn({ZCODE:?}); console.warn({PRIVATE:?}); throw Object.assign(new Error({PRIVATE:?} + String.fromCharCode(27) + {CURSOR:?}), {{piIncompatibility:'@rahularya01/pi-cursor@1.4.39'}});"
    )).unwrap();
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    fs::write(
        s.path("plugins.json"),
        json!({"plugins":[
            {"spec":zcode}, {"spec":zcode_entry}, {"spec":cursor}, {"spec":s.path("untrusted.ts")},
            {"spec":s.path("fixture.ts"),"options":{"version":1}}
        ]})
        .to_string(),
    )
    .unwrap();
    let auth = json!({
        "zcode":{"type":"api","key":"synthetic-zcode"},
        "cursor":{"type":"api","key":"synthetic-cursor"},
        "example-local":{"type":"api","accountId":"person","key":"synthetic-saved"}
    })
    .to_string();
    fs::write(s.path("plugin-auth.json"), &auth).unwrap();
    let service = Service::start(s).await;
    service.wait_for("pi-diagnostic", Some("saved-1")).await;
    assert!(service.ask("saved-1").await.status().is_success());
    write_atomic(
        &s.path("settings.json"),
        br#"{"pluginOptions":{"example-local":{"switch":true}}}"#,
        Access::Private,
    )
    .unwrap();
    sleep(Duration::from_secs(2)).await;
    service
        .wait_for("pi-diagnostic-relist", Some("saved-1"))
        .await;
    assert!(service.ask("saved-1").await.status().is_success());
    assert_eq!(
        fs::read_to_string(s.path("plugin-auth.json")).unwrap(),
        auth
    );
    assert!(!s.path("blocked-import").exists());
    service.close().await;
}
