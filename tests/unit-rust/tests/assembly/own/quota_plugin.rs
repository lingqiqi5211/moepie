use super::*;
use std::path::PathBuf;

const AUTH: &str = "synthetic-secret-only-for-usage-fixture";
const SCRIPT: &str = r#"
export default () => ({
  provider: { id: 'quota-fixture', models: () => ({m: {}}) },
  auth: { provider: 'quota-fixture', methods: [{ type: 'api' }], async usage(get) {
    const { key } = await get();
    if (key !== 'synthetic-secret-only-for-usage-fixture') throw new Error('wrong binding');
    const mode = await Bun.file(new URL('quota-mode', import.meta.url)).text();
    await Bun.write(new URL('quota-called', import.meta.url), mode);
    if (mode === 'fail') return { error: key };
    if (mode.startsWith('credits-')) return { windows: [
      { name: 'Credits', unit: 'credits', limit: 100, amount: Number(mode.slice(8)), used: Number(mode.slice(8)) },
    ] };
    if (mode === 'matched') return { plan: 'custom', windows: [{ name: 'filtered', used: 11, models: ['m'] }] };
    return { plan: 'fixture', privateToken: key,
      resets: { count: 2, byWindow: true, weekly: 2, each: [{ window: 'weekly', privateToken: key }] },
      windows: [
        { name: 'Good', used: 22, span: 3600, internalToken: key },
        { name: 'Normalised', used: 4, span: Infinity, resetSecs: Infinity },
        { name: 'Invalid', used: 5, span: 1e30, resetSecs: 1e30 },
      ] };
  } },
});
"#;

#[tokio::test]
async fn f1a_d2_mounted_bun_usage_projects_the_bound_account_without_credentials() {
    let h = home(GatewaySettings::default());
    let (server, pin) = start(&h).await;
    let mode = h.path("quota-mode");
    let live = || server.request(Method::GET, "/v1/magpie/quotas");
    let good = reply(live(), 200).await;
    let kept = reply(server.request(Method::GET, CARDS), 200).await;
    fs::write(&mode, "matched").unwrap();
    let matched = reply(live(), 200).await;
    fs::write(&mode, "fail").unwrap();
    let failed = reply(live(), 200).await;
    let kept_failed = reply(server.request(Method::GET, CARDS), 200).await;
    server.end().await;

    for reading in [&good, &kept] {
        let q = &reading["data"][0];
        assert_eq!(q["pin"], pin);
        assert_eq!(q["resets"]["count"], 2);
        assert_eq!(q["resets"]["each"][0]["window"], "weekly");
        assert_eq!(q["windows"].as_array().unwrap().len(), 2);
        assert_eq!(q["windows"][0]["used"], 22.0);
        assert!(q["windows"][1].get("resetSecs").is_none());
    }
    assert_eq!(matched["data"][0]["windows"][0]["name"], "filtered");
    assert_eq!(failed["data"][0]["error"], "plugin quota reading failed");
    assert_eq!(failed["data"][0]["windows"], json!([]));
    assert_eq!(kept_failed["data"][0]["pluginError"], true);
    let file = fs::read_to_string(h.path("quotas.json")).unwrap();
    assert!(file.contains("Good"));
    assert!(!file.contains("filtered"));
    assert!(!file.contains("Invalid"));
    assert!(!file.contains(AUTH));
    for reading in [good, kept, matched, failed, kept_failed] {
        assert!(!reading.to_string().contains(AUTH));
    }
    let (restarted, _) = start(&h).await;
    let restored = reply(restarted.request(Method::GET, CARDS), 200).await;
    restarted.end().await;
    let window = &restored["data"][0]["windows"][0];
    assert_eq!(window["name"], "Good");
    assert_eq!(window["used"], 22.0);
    assert!(!restored.to_string().contains("filtered"));
}

#[tokio::test]
async fn f1c_plugin_daily_uses_both_live_and_manual_readings_and_survives_restart() {
    let h = home(GatewaySettings::default());
    let (server, _) = start(&h).await;
    let mode = h.path("quota-mode");
    fs::write(&mode, "credits-7").unwrap();
    let first = reply(server.request(Method::GET, "/v1/magpie/quotas"), 200).await;
    fs::write(&mode, "credits-11").unwrap();
    let refresh = reply(
        server.request(
            Method::POST,
            "/v1/magpie/quotas/refresh?provider=quota-fixture",
        ),
        200,
    )
    .await;
    let cached = reply(server.request(Method::GET, KEPT), 200).await;
    server.end().await;
    let (next, _) = start(&h).await;
    let after = reply(next.request(Method::GET, CARDS), 200).await;
    next.end().await;
    for report in [first, cached] {
        assert!(report["data"][0].get("daily").is_none());
    }
    for cards in [refresh, after] {
        let row = &cards["data"][0];
        assert_eq!(row["windows"][0]["used"], 11.0);
        assert_eq!(row["daily"]["window"], "Credits", "{row}");
        assert_eq!(row["daily"]["days"][0]["used"], 4.0);
    }
    assert!(
        !fs::read_to_string(h.path("credits-daily.json"))
            .unwrap()
            .contains(AUTH)
    );
}

#[tokio::test]
async fn f1c_asked_plugin_hook_runs_only_for_explicit_refresh() {
    let h = home(GatewaySettings::default());
    fs::write(h.path("settings.json"), r#"{"quotaReads":"asked"}"#).unwrap();
    let (server, pin) = start(&h).await;
    let called = h.path("quota-called");
    let live = || server.request(Method::GET, "/v1/magpie/quotas");
    for path in [CARDS, "/v1/magpie/quotas?kept=1", "/v1/magpie/quotas"] {
        reply(server.request(Method::GET, path), 200).await;
    }
    let cold = called.exists();
    fs::write(h.path("quota-mode"), "matched").unwrap();
    let refreshed = reply(
        server.request(
            Method::POST,
            "/v1/magpie/quotas/refresh?provider=quota-fixture",
        ),
        200,
    )
    .await;
    let after_refresh = fs::read_to_string(&called).unwrap();
    fs::write(h.path("quota-mode"), "fail").unwrap();
    let kept = reply(live(), 200).await;
    let latest_call = fs::read_to_string(called).unwrap();
    server.end().await;
    assert!(!cold, "a GET quota request invoked the usage hook");
    assert_eq!(after_refresh, "matched");
    assert_eq!(latest_call, "matched");
    for reading in [refreshed, kept] {
        assert_eq!(reading["data"][0]["pin"], pin);
        assert_eq!(reading["data"][0]["windows"][0]["used"], 11.0);
    }
}

#[tokio::test]
async fn f1c_alerts_wake_on_opt_in_and_rearm_only_after_the_reading_recovers() {
    let h = home(GatewaySettings::default());
    let (s, _) = start(&h).await;
    let settings = h.path("settings.json");
    let called = h.path("quota-called");
    let poll = || s.control.poll_quota_alerts();
    assert!(poll().await.unwrap().is_empty());
    assert!(!called.exists());
    fs::write(&settings, r#"{"usageAlert":90}"#).unwrap();
    fs::write(h.path("quota-mode"), "credits-90").unwrap();
    let (wake, signal) = tokio::sync::watch::channel(());
    let (out, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let host = s.control.clone();
    let task = tokio::spawn(async move {
        host.watch_quota_alerts(signal, |alert| out.send(alert).unwrap())
            .await;
    });
    wake.send(()).unwrap();
    let message = timeout(Duration::from_secs(10), inbox.recv()).await;
    drop(wake);
    task.await.unwrap();
    let repeat = poll().await.unwrap();
    s.end().await;
    let (next, _) = start(&h).await;
    let poll = || next.control.poll_quota_alerts();
    fs::write(h.path("quota-mode"), "credits-91").unwrap();
    let after_restart = poll().await.unwrap();
    fs::write(h.path("quota-mode"), "credits-20").unwrap();
    let recovered = poll().await.unwrap();
    fs::write(h.path("quota-mode"), "credits-92").unwrap();
    let again = poll().await.unwrap();
    next.end().await;
    let alert = message.unwrap().unwrap();
    assert_eq!((alert.window.as_str(), alert.used), ("Credits", 90.0));
    assert!(repeat.is_empty() && after_restart.is_empty() && recovered.is_empty());
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].used, 92.0);
    let disk = fs::read_to_string(h.path("usage-alerts.json")).unwrap();
    assert!(!disk.contains(AUTH));
    assert!(disk.contains("|w|Credits|"));
}

#[tokio::test]
async fn f1c_asked_monitor_is_not_an_explicit_refresh() {
    let h = home(GatewaySettings::default());
    fs::write(
        h.path("settings.json"),
        r#"{"usageAlert":5,"quotaReads":"asked"}"#,
    )
    .unwrap();
    let (s, _) = start(&h).await;
    let events = s.control.poll_quota_alerts().await.unwrap();
    s.end().await;
    assert!(events.is_empty());
    assert!(!h.path("quota-called").exists());
    assert!(!h.path("usage-alerts.json").exists());
}

async fn start(h: &TestSandbox) -> (TestServer, String) {
    let source = h.path("quota-fixture.ts");
    let mode = h.path("quota-mode");
    fs::write(&source, SCRIPT).unwrap();
    fs::write(&mode, "initial").unwrap();
    fs::write(
        h.path("plugins.json"),
        json!({"plugins":[{"spec":source}]}).to_string(),
    )
    .unwrap();
    fs::write(
        h.path("plugin-auth.json"),
        json!({"quota-fixture":{"type":"api","key":AUTH}}).to_string(),
    )
    .unwrap();
    let runtime = Arc::new(Runtime::open(h.home(), Arc::new(SystemClock)).unwrap());
    let bun: PathBuf = std::env::var_os("MOEPIE_TEST_BUN")
        .unwrap_or_else(|| "bun".into())
        .into();
    let mut vars = h.environment();
    vars.push(("MAGPIE_BUN".into(), bun.into_os_string()));
    runtime.configure_plugins(h.path("cache"), vars).unwrap();
    let server = TestServer::start_runtime(runtime, environment()).await;
    let mut retry = tokio::time::interval(Duration::from_millis(30));
    let pin = timeout(Duration::from_secs(15), async {
        loop {
            retry.tick().await;
            let accounts = reply(
                server.request(Method::GET, "/v1/magpie/accounts?provider=quota-fixture"),
                200,
            )
            .await;
            if let Some(pin) = accounts["data"][0]["pin"].as_str() {
                break pin.to_owned();
            }
        }
    })
    .await
    .unwrap();
    (server, pin)
}
