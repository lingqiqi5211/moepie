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
    if (mode === 'fail') return { error: key };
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
}
