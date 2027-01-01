//! Publish after pinning the frame and before checking its freshness. Each
//! sandbox has its own host, watch channel, read counter and synthetic seats.
use super::*;
use crate::test_home::TestSandbox;
use moepie_core::{clock::Clock, plugins::environment::Environment};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

const SITE: &str = "minimax-code";
const OWNER: &str = "@magpie-community/opencode-minimax-auth";
const ONCE: &str = "status\nclaim\n";
// No network transport. Count the actual requests made by the built-in action.
const PLUGIN: &str = r#"
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
const {routedFetch, through} = await import(new URL('./route.ts', pathToFileURL(Bun.main)).href);
export default () => ({
  provider: {id:'minimax-code', models:()=>({demo:{}})},
  auth: {provider:'minimax-code', methods:[{type:'api'}], loader: async () => {
    const local = routedFetch(async url => {
      const kind = new URL(url).pathname.split('/').pop();
      appendFileSync('attempts', kind + '\n');
      const data = kind === 'status' ? {days:[{is_today:true,status:2,day_no:4,points:1}]} :
        {claim_result:1,points:7};
      return Response.json({data});
    });
    return {fetch:(url, init) => through('direct', () => local(url, init))};
  }}
});
"#;

struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        "2026-10-22T02:00:00Z".parse().unwrap()
    }
}

fn seats(root: &Path, active: &str, spare: &str) {
    let logins = json!([
        {"agent":"plugin:minimax-code","id":"slot","user":"same","home":active,"on":true},
        {"agent":"plugin:minimax-code","id":"other","user":"other","home":spare,"on":false}
    ]);
    fs::write(root.join("logins.json"), logins.to_string()).unwrap();
}

fn setup(h: &TestSandbox) -> Arc<Runtime> {
    let runtime = Runtime::create(h.home(), Default::default(), Arc::new(Fixed)).unwrap();
    let dir = h.path(&format!("plugins/node_modules/{OWNER}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("index.ts"), PLUGIN).unwrap();
    fs::write(
        dir.join("package.json"),
        json!({"name":OWNER,"version":"1.0.0"}).to_string(),
    )
    .unwrap();
    fs::write(h.path("attempts"), "").unwrap();
    fs::write(
        h.path("plugins.json"),
        json!({"plugins":[{"spec":OWNER}]}).to_string(),
    )
    .unwrap();
    let auth = json!({
        (SITE):{"type":"api","key":"fixture-private-first","uid":"first","__moepiePackage":OWNER},
        "minimax-code#other":{"type":"api","key":"fixture-private-second","uid":"second","__moepiePackage":OWNER}
    });
    fs::write(h.path("plugin-auth.json"), auth.to_string()).unwrap();
    fs::write(h.path("settings.json"), r#"{"minimaxCheckin":true}"#).unwrap();
    seats(h.home(), SITE, "minimax-code#other");
    Arc::new(runtime)
}

fn environment(h: &TestSandbox, cache: &str) -> Environment {
    let mut vars = h.environment();
    let bun = std::env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into());
    vars.push(("MAGPIE_BUN".into(), bun));
    Environment {
        root: h.home().into(),
        cache: h.path(cache),
        vars,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Once,
    Twice,
    Account,
    SwitchOff,
    Host,
    Stop,
}

#[derive(Clone, Copy, PartialEq)]
enum Call {
    Beat,
    Automatic,
    Manual,
    Status,
}

async fn run<P>(runner: &Runner<P>, call: Call, stop: Signal) -> Result<()>
where
    P: Fn(&Runtime) -> Arc<Frame> + Clone + Send + Sync + 'static,
{
    let key = AccountKey {
        provider: SITE.into(),
        id: "slot".into(),
    };
    let job = Job {
        mode: if call == Call::Manual {
            Mode::Manual
        } else {
            Mode::Automatic
        },
        end: Instant::now() + MANUAL_BUDGET,
        stop,
    };
    match call {
        Call::Beat => {
            runner.beat(job).await;
            Ok(())
        }
        Call::Automatic | Call::Manual => match runner.attempt(key, job).await? {
            ResultRow::Asked(done) => done.saved.map_err(Error::State),
            ResultRow::Cached(_) => panic!("unexpected cached reward"),
        },
        Call::Status => {
            let local = Local {
                runtime: Arc::downgrade(&runner.runtime),
                stop: job.stop,
                requests: mpsc::channel(1).0,
            };
            let status = local.status_with(key, runner.pin.clone()).await?;
            assert!(status.supported && status.automatic && status.shown.reading.is_none());
            Ok(())
        }
    }
}

struct Observed {
    result: Result<()>,
    reads: usize,
    calls: String,
    saved: bool,
}

impl Observed {
    fn check(&self, reads: usize, calls: &str, saved: bool) {
        assert_eq!(
            (self.reads, self.calls.as_str(), self.saved),
            (reads, calls, saved),
            "{:?}",
            self.result
        );
    }
}

async fn observe(call: Call, at: usize, change: Change) -> Observed {
    let h = TestSandbox::create();
    let runtime = setup(&h);
    let (host, publish) = runtime.checkin_listing(environment(&h, "cache")).await;
    publish();
    let replacement = if change == Change::Host {
        Some(runtime.checkin_listing(environment(&h, "next")).await)
    } else {
        None
    };
    let (next_host, replace) = replacement.unzip();
    let (stop, signal) = watch::channel(false);
    let pins = Arc::new(AtomicUsize::new(0));
    let count = pins.clone();
    let root = h.home().to_owned();
    let interrupt = Arc::new(move || {
        let read = count.fetch_add(1, Ordering::SeqCst) + 1;
        if read != at && !(change == Change::Twice && read == at + 1) {
            return;
        }
        match change {
            Change::Host => return replace.as_ref().unwrap()(),
            Change::Account => seats(&root, "minimax-code#other", SITE),
            Change::SwitchOff => fs::write(root.join("settings.json"), "{}").unwrap(),
            Change::Stop => {
                stop.send_replace(true);
            }
            Change::Once | Change::Twice => (),
        }
        publish();
    });
    let pin = move |runtime: &Runtime| {
        let frame = runtime.pin();
        interrupt();
        frame
    };
    let runner = Runner { runtime, pin };
    let result = run(&runner, call, signal).await;
    host.shutdown().await.unwrap();
    if let Some(next) = next_host {
        next.shutdown().await.unwrap();
    }
    let journal = h.path("v2/checkins.json");
    let saved = journal.try_exists().unwrap();
    if saved {
        let records: Value = serde_json::from_slice(&fs::read(journal).unwrap()).unwrap();
        let rows = records["rows"].as_object().unwrap();
        assert_eq!(rows.len(), 1);
        let answer = &rows.values().next().unwrap()["answer"];
        assert_eq!(answer["outcome"], "claimed");
        assert_eq!(answer["credit"], 7.0);
    }
    Observed {
        result,
        reads: pins.load(Ordering::SeqCst),
        calls: fs::read_to_string(h.path("attempts")).unwrap(),
        saved,
    }
}

// A beat selects accounts, reserves one, checks its binding, then records the
// receipt. A direct attempt starts at the reservation. Status only reads once.
#[tokio::test]
async fn first_selection_survives_a_publication() {
    observe(Call::Beat, 1, Change::Once)
        .await
        .check(5, ONCE, true);
}

#[tokio::test]
async fn before_dispatch_survives_a_publication() {
    observe(Call::Beat, 3, Change::Once)
        .await
        .check(5, ONCE, true);
}

#[tokio::test]
async fn manual_reservation_survives_a_publication() {
    let seen = observe(Call::Manual, 1, Change::Once).await;
    seen.check(4, ONCE, true);
    seen.result.unwrap();
}

#[tokio::test]
async fn status_survives_a_publication_without_sending() {
    let seen = observe(Call::Status, 1, Change::Once).await;
    seen.check(2, "", false);
    seen.result.unwrap();
}

#[tokio::test]
async fn receipt_survives_one_publication_without_resending() {
    let seen = observe(Call::Manual, 3, Change::Once).await;
    seen.check(4, ONCE, true);
    seen.result.unwrap();
}

#[tokio::test]
async fn two_publications_end_selection_until_the_next_beat() {
    observe(Call::Beat, 1, Change::Twice)
        .await
        .check(2, "", false);
}

#[tokio::test]
async fn two_publications_before_dispatch_do_not_send() {
    observe(Call::Beat, 3, Change::Twice)
        .await
        .check(4, "", false);
}

#[tokio::test]
async fn two_publications_after_dispatch_leave_the_receipt_unconfirmed() {
    let seen = observe(Call::Manual, 3, Change::Twice).await;
    seen.check(4, ONCE, false);
    assert!(matches!(seen.result, Err(Error::Unconfirmed)));
}

#[tokio::test]
async fn changed_account_in_the_same_slot_does_not_send() {
    let seen = observe(Call::Automatic, 2, Change::Account).await;
    seen.check(3, "", false);
    assert!(matches!(seen.result, Err(Error::Changed)));
}

#[tokio::test]
async fn switch_turned_off_before_dispatch_does_not_send() {
    let seen = observe(Call::Automatic, 2, Change::SwitchOff).await;
    seen.check(3, "", false);
    assert!(matches!(seen.result, Err(Error::Disabled)));
}

#[tokio::test]
async fn replacement_host_before_dispatch_does_not_send() {
    let seen = observe(Call::Automatic, 2, Change::Host).await;
    seen.check(3, "", false);
    assert!(matches!(seen.result, Err(Error::Changed)));
}

#[tokio::test]
async fn stop_after_pin_prevents_a_second_refresh() {
    let seen = observe(Call::Manual, 1, Change::Stop).await;
    seen.check(1, "", false);
    assert!(matches!(seen.result, Err(Error::Stopped)));
}

#[tokio::test]
async fn unavailable_inventory_is_not_retried() {
    let h = TestSandbox::create();
    let runtime = Runtime::create(h.home(), Default::default(), Arc::new(Fixed)).unwrap();
    let pins = AtomicUsize::new(0);
    let pin = |runtime: &Runtime| {
        let frame = runtime.pin();
        pins.fetch_add(1, Ordering::SeqCst);
        frame
    };
    let (_stop, stop) = watch::channel(false);
    let mut job = Job {
        mode: Mode::Manual,
        end: Instant::now() + MANUAL_BUDGET,
        stop,
    };
    assert!(matches!(
        Inventory::read(&runtime, &job, &pin),
        Err(Error::Unavailable)
    ));
    assert_eq!(pins.load(Ordering::SeqCst), 1);
    job.end = Instant::now();
    assert!(matches!(
        Inventory::read(&runtime, &job, &pin),
        Err(Error::Deadline)
    ));
    assert_eq!(pins.load(Ordering::SeqCst), 1);
}
