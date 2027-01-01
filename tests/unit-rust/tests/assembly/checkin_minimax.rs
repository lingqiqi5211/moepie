//! Real server, RPC, embedded Bun host and a local synthetic package. The
//! transport below routedFetch only constructs replies, never opens a socket.
use super::*;
use moepie_core::quotas::checkins::FailureReason;

const CN: &str = "minimax-code";
const GLOBAL: &str = "minimax-code-global";
const OWNER: &str = "@magpie-community/opencode-minimax-auth";
const OLD: &str = "minimax-checkin.json";
const RECORDS: &str = "v2/checkins.json";
const FIXTURE: &str = r#"
import {appendFileSync, readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const {routedFetch, through} = await import(new URL('./route.ts', pathToFileURL(Bun.main)).href);
function plugin(id, opts) {
  opts ??= {};
  const auth = {provider:id, methods:[{type:'api'}]};
  function note(value) { appendFileSync('attempts', id + ' ' + value + '\n'); }
  if (opts.hook === true || opts.hook === id) auth.checkin = async get => {
    note('hook');
    return {outcome:'claimed', credit:9, raw:(await get()).key};
  };
  if (!opts.passive) auth.loader = async get => {
    const saved = await get();
    if (saved.key !== 'fixture-private-' + id) throw new Error('wrong account');
    const local = routedFetch(async (url, init) => {
      const kind = new URL(url).pathname.split('/').pop();
      note(kind);
      const mode = readFileSync('scenario', 'utf8');
      if (id === 'minimax-code') {
        if (mode === 'expired') return new Response(null, {headers:{'X-Magpie-Sign-In':'EXPIRED'}});
        if (mode === 'closed') throw new Error('ECONNRESET fixture-private-network');
        if (mode === 'denied') return Response.json({base_resp:{status_code:17,status_msg:'Bearer fixture-private-token'}});
        if (mode === 'invalid') return new Response('fixture-private-bad');
        if (mode === 'large') return new Response(' '.repeat(1048577));
      }
      const data = kind === 'status' ? {days:[{is_today:true,status:2,day_no:4,points:1}]} :
        {claim_result:1,points:id === 'minimax-code' ? 5 : 7};
      return Response.json({data,private:'fixture-private-response',echo:init.headers.get('x-signature')});
    });
    return {fetch:(url, init) => through('direct', () => local(url, init))};
  };
  return {provider:{id,models:()=>({demo:{}})}, auth};
}
export const cn = (_, opts) => plugin('minimax-code', opts);
export const globalSite = (_, opts) => plugin('minimax-code-global', opts);
"#;

fn account(site: &str) -> AccountKey {
    AccountKey {
        provider: site.into(),
        id: "slot".into(),
    }
}

fn fixture(h: &TestSandbox, clock: Arc<ManualClock>, opts: Value) -> Arc<Runtime> {
    let dir = h.path(&format!("plugins/node_modules/{OWNER}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("index.ts"), FIXTURE).unwrap();
    fs::write(
        dir.join("package.json"),
        json!({"name":OWNER,"version":"1.0.0"}).to_string(),
    )
    .unwrap();
    fs::write(h.path("attempts"), "").unwrap();
    fs::write(h.path("scenario"), "ok").unwrap();
    write_json(
        h,
        "plugins.json",
        json!({"plugins":[{"spec":OWNER,"options":opts}]}),
    );
    write_json(
        h,
        "plugin-auth.json",
        json!({
            (CN):{"type":"api","key":"fixture-private-minimax-code","uid":"other-id",
                "realUserID":"same-id","__moepiePackage":OWNER},
            (GLOBAL):{"type":"api","key":"fixture-private-minimax-code-global","uid":"same-id",
                "__moepiePackage":OWNER},
            "minimax-code#empty":{"type":"api","key":"fixture-private-empty","uid":"","__moepiePackage":OWNER}
        }),
    );
    write_json(
        h,
        "logins.json",
        json!([
            {"agent":"plugin:minimax-code","id":"slot","home":CN,"user":"north","on":true},
            {"agent":"plugin:minimax-code-global","id":"slot","home":GLOBAL,"user":"south","on":true},
            {"agent":"plugin:minimax-code","id":"empty","home":"minimax-code#empty","user":"empty","on":true}
        ]),
    );
    let runtime = Arc::new(Runtime::open(h.home(), clock).unwrap());
    let mut vars = h.environment();
    let bun = std::env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into());
    vars.push(("MAGPIE_BUN".into(), bun));
    runtime.configure_plugins(h.path("cache"), vars).unwrap();
    runtime
}

async fn start(h: &TestSandbox, clock: Arc<ManualClock>, opts: Value) -> TestServer {
    let server = wall(TestServer::start_runtime(
        fixture(h, clock, opts),
        environment(),
    ))
    .await;
    wall(async {
        for site in [CN, GLOBAL] {
            loop {
                let reply: Value = server
                    .request(Method::GET, &format!("/v1/magpie/accounts?provider={site}"))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if reply["data"].as_array().is_some_and(|rows| {
                    rows.iter().any(|row| row["id"] == "slot")
                        && (site != CN || rows.iter().any(|row| row["id"] == "empty"))
                }) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
    })
    .await;
    server
}

fn calls(h: &TestSandbox) -> String {
    fs::read_to_string(h.path("attempts")).unwrap()
}

fn records(h: &TestSandbox) -> Value {
    let raw = fs::read_to_string(h.path(RECORDS)).unwrap();
    for private in [
        "fixture-private",
        "same-id",
        "other-id",
        "signature",
        "echo",
    ] {
        assert!(!raw.contains(private));
    }
    serde_json::from_str(&raw).unwrap()
}

fn seed(h: &TestSandbox) -> Vec<u8> {
    write_json(
        h,
        OLD,
        json!({
            "minimax-code|same-id":{"day":"2026-10-21","at":"2026-10-21T10:00:00Z","outcome":"claimed","credit":11},
            "minimax-code-global|same-id":{"day":"2026-10-21","at":"2026-10-21T10:00:00Z","outcome":"claimed","credit":13}
        }),
    );
    fs::read(h.path(OLD)).unwrap()
}

async fn asked(control: &Control, site: &str) -> moepie_core::quotas::checkins::Reading {
    let CheckinResult::Asked(row) = wall(control.local_checkin(account(site))).await.unwrap()
    else {
        panic!("expected a fresh result for {site}");
    };
    row.saved.unwrap();
    assert!(row.reading.asked);
    row.reading
}

#[tokio::test(start_paused = true)]
async fn minimax_same_uid_is_separate_and_claimed_once_per_beijing_day() {
    let h = home(GatewaySettings::default());
    let old = seed(&h);
    let clock = Arc::new(ManualClock::at("2026-10-21T15:59:59Z"));
    write_json(&h, "settings.json", json!({}));
    let server = start(&h, clock.clone(), json!({})).await;
    let control = &server.control;
    let checked = AssertUnwindSafe(async {
        for (site, credit) in [(CN, 11.0), (GLOBAL, 13.0)] {
            let status = wall(control.local_checkin_status(account(site))).await.unwrap();
            assert!(status.supported, "bound loader should enable {site}");
            assert!(!status.automatic);
            let CheckinResult::Cached(row) = wall(control.local_checkin(account(site))).await.unwrap() else {
                panic!("expected the old reward");
            };
            assert_eq!(row.record.answer.credit, credit);
        }
        let mut empty = account(CN);
        empty.id = "empty".into();
        assert!(matches!(wall(control.local_checkin(empty)).await, Err(CheckinError::Unsupported)));
        assert_eq!(calls(&h), "");
        assert!(!h.path(RECORDS).exists());
        clock.advance(Duration::from_secs(1).try_into().unwrap());
        for (site, credit) in [(CN, 5.0), (GLOBAL, 7.0)] {
            let row = asked(control, site).await;
            assert_eq!(row.by, "minimax");
            assert_eq!(row.record.day, "2026-10-22");
            assert_eq!((row.record.answer.credit, row.record.answer.streak), (credit, 4));
            assert!(matches!(wall(control.local_checkin(account(site))).await, Ok(CheckinResult::Cached(_))));
        }
        assert_eq!(calls(&h), "minimax-code status\nminimax-code claim\nminimax-code-global status\nminimax-code-global claim\n");
        assert_eq!(records(&h)["rows"].as_object().unwrap().len(), 2);
        assert_eq!(fs::read(h.path(OLD)).unwrap(), old);
        write_json(&h, "settings.json", json!({"minimaxCheckin":true,"checkinOff":["minimax-code|same-id"]}));
        for (site, on) in [(CN, false), (GLOBAL, true)] {
            let status = wall(control.local_checkin_status(account(site))).await.unwrap();
            assert_eq!(status.automatic, on);
            assert_eq!(status.off, !on);
        }
    }).catch_unwind().await;
    resume();
    wall(server.end()).await;
    checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
}

#[tokio::test(start_paused = true)]
async fn minimax_automatic_beat_honors_the_exact_site_switch() {
    let h = home(GatewaySettings::default());
    let clock = Arc::new(ManualClock::at("2026-10-22T02:00:00Z"));
    write_json(
        &h,
        "settings.json",
        json!({"minimaxCheckin":true,"checkinOff":["minimax-code|same-id"]}),
    );
    let server = start(&h, clock, json!({})).await;
    let checked = AssertUnwindSafe(async {
        advance(Duration::from_secs(119)).await;
        let status = wall(server.control.local_checkin_status(account(GLOBAL)))
            .await
            .unwrap();
        assert!(status.automatic && status.shown.reading.is_none());
        assert_eq!(calls(&h), "");
        advance(Duration::from_secs(1)).await;
        journal(&h).await;
        let status = wall(server.control.local_checkin_status(account(GLOBAL)))
            .await
            .unwrap();
        let row = status.shown.reading.unwrap();
        assert_eq!(row.record.answer.credit, 7.0);
        assert_eq!(row.record.day, "2026-10-22");
        assert_eq!(records(&h)["rows"].as_object().unwrap().len(), 1);
        assert_eq!(
            calls(&h),
            "minimax-code-global status\nminimax-code-global claim\n"
        );
    })
    .catch_unwind()
    .await;
    resume();
    wall(server.end()).await;
    checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
}

#[tokio::test]
async fn minimax_missing_loader_keeps_old_rewards_read_only() {
    let h = home(GatewaySettings::default());
    let old = seed(&h);
    let clock = Arc::new(ManualClock::at("2026-10-21T15:59:59Z"));
    write_json(&h, "settings.json", json!({"minimaxCheckin":true}));
    let server = start(&h, clock, json!({"passive":true})).await;
    let checked = AssertUnwindSafe(async {
        for (site, credit) in [(CN, 11.0), (GLOBAL, 13.0)] {
            let status = wall(server.control.local_checkin_status(account(site)))
                .await
                .unwrap();
            assert!(!status.supported && !status.automatic);
            assert_eq!(status.shown.reading.unwrap().record.answer.credit, credit);
            assert!(matches!(
                wall(server.control.local_checkin(account(site))).await,
                Err(CheckinError::Unsupported)
            ));
        }
        assert_eq!(calls(&h), "");
        assert!(!h.path(RECORDS).exists());
        assert_eq!(fs::read(h.path(OLD)).unwrap(), old);
    })
    .catch_unwind()
    .await;
    wall(server.end()).await;
    checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
}

#[tokio::test]
async fn minimax_existing_hook_is_the_only_action_for_each_account() {
    let h = home(GatewaySettings::default());
    let clock = Arc::new(ManualClock::at("2026-10-21T15:59:59Z"));
    let server = start(&h, clock, json!({"hook":true})).await;
    let checked = AssertUnwindSafe(async {
        for site in [CN, GLOBAL] {
            let row = asked(&server.control, site).await;
            assert_eq!(row.by, format!("plugin:{site}"));
            assert_eq!(row.record.answer.credit, 9.0);
            assert!(matches!(
                wall(server.control.local_checkin(account(site))).await,
                Ok(CheckinResult::Cached(_))
            ));
        }
        assert_eq!(calls(&h), "minimax-code hook\nminimax-code-global hook\n");
        assert_eq!(records(&h)["rows"].as_object().unwrap().len(), 2);
    })
    .catch_unwind()
    .await;
    wall(server.end()).await;
    checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
}

#[tokio::test]
async fn minimax_hook_on_one_site_keeps_the_other_sites_builtin_action() {
    let h = home(GatewaySettings::default());
    let clock = Arc::new(ManualClock::at("2026-10-21T15:59:59Z"));
    let server = start(&h, clock, json!({"hook":CN})).await;
    let checked = AssertUnwindSafe(async {
        let cn = asked(&server.control, CN).await;
        let global = asked(&server.control, GLOBAL).await;
        assert_eq!(cn.by, "plugin:minimax-code");
        assert_eq!(cn.record.answer.credit, 9.0);
        assert_eq!(global.by, "minimax");
        assert_eq!(global.record.answer.credit, 7.0);
        assert_eq!(
            calls(&h),
            "minimax-code hook\nminimax-code-global status\nminimax-code-global claim\n"
        );
        assert_eq!(records(&h)["rows"].as_object().unwrap().len(), 2);
    })
    .catch_unwind()
    .await;
    wall(server.end()).await;
    checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
}

#[tokio::test]
async fn minimax_failed_reads_never_settle_the_day_or_block_the_other_site() {
    let h = home(GatewaySettings::default());
    let old = seed(&h);
    let clock = Arc::new(ManualClock::at("2026-10-22T02:00:00Z"));
    let server = start(&h, clock, json!({})).await;
    let checked = AssertUnwindSafe(async {
        for (mode, failure) in [
            ("denied", None),
            ("expired", Some(FailureReason::SignInRequired)),
            ("closed", Some(FailureReason::Unanswered)),
            ("invalid", None),
            ("large", None),
        ] {
            fs::write(h.path("scenario"), mode).unwrap();
            let row = asked(&server.control, CN).await;
            assert_eq!(json!(row.record.answer.outcome), "failed");
            assert_eq!(row.record.answer.failure, failure);
            assert!(row.record.claimed.is_none());
            assert_eq!(fs::read(h.path(OLD)).unwrap(), old);
            assert_eq!(records(&h)["rows"].as_object().unwrap().len(), 1);
        }
        let row = asked(&server.control, GLOBAL).await;
        assert_eq!(json!(row.record.answer.outcome), "claimed");
        assert_eq!(
            calls(&h),
            format!(
                "{}minimax-code-global status\nminimax-code-global claim\n",
                "minimax-code status\n".repeat(5)
            )
        );
        assert_eq!(records(&h)["rows"].as_object().unwrap().len(), 2);
    })
    .catch_unwind()
    .await;
    wall(server.end()).await;
    checked.unwrap_or_else(|err| std::panic::resume_unwind(err));
}
