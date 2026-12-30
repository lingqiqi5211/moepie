use super::*;
use moepie_core::{
    catalog::{Live, LiveCache, Model},
    fs_store::{Access, write_atomic},
    providers::ProviderSettings,
    routes::groups::{Group, GroupFile},
};
use tokio::{
    sync::Notify,
    task::yield_now,
    time::{Instant, advance},
};

const FIRST_RELIST: u64 = 120;
const RELIST_EVERY: u64 = 3600;
const FLASH_BEFORE: &str = "gemini-3.5-flash";
const FLASH_AFTER: &str = "gemini-3.8-flash";
const PROJECT: &str = "fixture-upgraded-project";

struct Time(Instant);
impl Clock for Time {
    fn now(&self) -> Timestamp {
        Fixed.now() + self.0.elapsed()
    }
}

#[derive(Default)]
struct Replies {
    agy_models: BTreeMap<&'static str, &'static str>,
    agy_calls: Vec<String>,
    gemini_calls: Vec<(Instant, String)>,
}

#[derive(Clone, Default)]
struct Upstream {
    replies: Arc<Mutex<Replies>>,
    finish_gemini_retry: Arc<Notify>,
    hold_first_gemini: bool,
}

async fn catalog_upstream(State(upstream): State<Upstream>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    if parts.uri.path() == "/v1alpha:fetchConfig" {
        let bearer = parts.headers["authorization"].to_str().unwrap();
        let seat = bearer.strip_prefix("Bearer ").unwrap();
        let mut replies = upstream.replies.lock().unwrap();
        replies.agy_calls.push(seat.into());
        return match replies.agy_models.get(seat) {
            Some(model) => Json(json!({"availableExperiences":[
                {"name":model,"model":{"modelId":model,"displayName":model}}
            ]}))
            .into_response(),
            None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    match parts.uri.path() {
        "/metadata" => {
            Json(json!({"fixture":{"models":{"known":{"limit":{"context":1024}}}}})).into_response()
        }
        "/v1internal:loadCodeAssist" => {
            let body: Value = serde_json::from_slice(&to_bytes(body, 8192).await.unwrap()).unwrap();
            Json(json!({"currentTier":{"id":"standard-tier"},
                "cloudaicompanionProject":{"id":body["cloudaicompanionProject"]}}))
            .into_response()
        }
        "/v1internal:listExperiments" => {
            let body: Value = serde_json::from_slice(&to_bytes(body, 8192).await.unwrap()).unwrap();
            Json(json!({"flags":[{"flagId":45842815,"boolValue":body["project"] == PROJECT}]}))
                .into_response()
        }
        "/v1internal:retrieveUserQuota" => {
            let body: Value = serde_json::from_slice(&to_bytes(body, 8192).await.unwrap()).unwrap();
            let project = body["project"].as_str().unwrap().to_owned();
            let attempt = {
                let mut replies = upstream.replies.lock().unwrap();
                replies.gemini_calls.push((Instant::now(), project));
                replies.gemini_calls.len()
            };
            if attempt == 1 && !upstream.hold_first_gemini {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            upstream.finish_gemini_retry.notified().await;
            Json(json!({"buckets":[]})).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Fixture {
    home: TestSandbox,
    runtime: Arc<Runtime>,
    workers: Workers,
    server: JoinHandle<()>,
    upstream: Upstream,
    began: Instant,
    providers_before: Vec<u8>,
    groups_before: Vec<u8>,
}

impl Fixture {
    async fn start(
        providers: impl IntoIterator<Item = (ProviderSettings, Option<Live>)>,
        rows: Value,
        models: &[&str],
        upstream: Upstream,
    ) -> Self {
        let home = TestSandbox::new();
        Inputs::initialize(home.home(), Default::default()).unwrap();
        let (address, server) = listen(
            Router::new()
                .fallback(catalog_upstream)
                .with_state(upstream.clone()),
        )
        .await;
        let store = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
        for (mut provider, old) in providers {
            if let Some(old) = old {
                LiveCache::new(&home.path("v2"), &provider.id)
                    .store(old)
                    .unwrap();
            }
            provider.name = format!("{} fixture account", provider.id);
            store.insert(provider).unwrap();
        }
        let mut relay = ProviderSettings::new("relay");
        relay.endpoints.chat = Some(format!("http://{address}/v1"));
        relay.models = models.iter().map(|id| (*id).into()).collect();
        relay.models.push("manual-model".into());
        store.insert(relay).unwrap();
        let file = GroupFile::open(&home.path("v2/groups.json")).unwrap();
        let mut groups = (*file.snapshot()).clone();
        let revision = groups.revision();
        groups.groups.push(Group {
            id: "manual-fixture".into(),
            name: "Manual fixture".into(),
            members: vec!["relay/manual-model".into()],
            ..Default::default()
        });
        file.replace(&revision, groups).unwrap();
        let providers_before = fs::read(home.path("v2/providers.json")).unwrap();
        let groups_before = fs::read(home.path("v2/groups.json")).unwrap();
        write_logins(&home, &rows);
        let began = Instant::now();
        let runtime = Arc::new(
            Runtime::open(home.home(), Arc::new(Time(began)))
                .unwrap()
                .with_google_fixture(Loopback::new(address).unwrap()),
        );
        let workers = Workers::with_metadata(runtime.clone(), format!("http://{address}/metadata"));
        yield_now().await;
        Self {
            home,
            runtime,
            workers,
            server,
            upstream,
            began,
            providers_before,
            groups_before,
        }
    }

    async fn at(&self, seconds: u64) {
        let target = self.began + Duration::from_secs(seconds);
        assert!(
            target >= Instant::now(),
            "missed test clock target {seconds}s"
        );
        advance(target - Instant::now()).await;
        yield_now().await;
    }

    fn visible_and_grouped(&self, provider: &str, model: &str) -> (bool, bool) {
        let frame = self.runtime.current();
        let id = format!("{provider}/{model}");
        let visible = frame
            .groups
            .listed("fixture-client")
            .iter()
            .any(|e| e.id == id);
        let grouped = frame
            .groups
            .groups()
            .iter()
            .any(|g| g.auto && g.members.contains(&id));
        (visible, grouped)
    }

    fn saved(&self, provider: &str) -> Vec<u8> {
        fs::read(LiveCache::new(&self.home.path("v2"), provider).path()).unwrap()
    }

    fn assert_cached_models(&self, provider: &str, expected: &[&str]) {
        let cache = LiveCache::new(&self.home.path("v2"), provider);
        let live = cache.load().unwrap().unwrap();
        let mut ids: Vec<_> = live.value.models.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, expected);
    }

    fn assert_custom_config(&self) {
        assert_eq!(
            fs::read(self.home.path("v2/providers.json")).unwrap(),
            self.providers_before
        );
        assert_eq!(
            fs::read(self.home.path("v2/groups.json")).unwrap(),
            self.groups_before
        );
        let frame = self.runtime.current();
        let (manual, _) = frame.groups.find("group/manual-fixture").unwrap();
        assert_eq!(manual.members, ["relay/manual-model"]);
    }

    async fn stop(self) {
        self.workers.shutdown().await.unwrap();
        self.server.abort();
        assert!(self.server.await.unwrap_err().is_cancelled());
    }
}

fn write_logins(home: &TestSandbox, rows: &Value) {
    write_atomic(
        &home.path("logins.json"),
        &serde_json::to_vec(rows).unwrap(),
        Access::Private,
    )
    .unwrap();
}

// Match the paused Workers fixtures in live_refresh.rs. Yield to loopback and
// the disk workers while advancing the clock only far enough to reach a beat.
pub(super) async fn drive_until(label: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..30 {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            if ready() {
                return;
            }
            yield_now().await;
        }
        advance(Duration::from_secs(1)).await;
        yield_now().await;
    }
    assert!(ready(), "worker did not reach {label}");
}

fn agy_seat(id: &str, enabled: bool) -> Value {
    let user = format!("{id}@example.invalid");
    json!({"id":id,"user":user,"agent":"antigravity","on":enabled,"agyUnified":json!({
        "token":{"access_token":id,"refresh_token":format!("refresh-{id}"),"expiry":"2030-01-01T00:00:00Z"},
        "unified":true,"id_token_email":user,"tier_display_name":"Fixture tier",
    }).to_string()})
}

#[tokio::test(start_paused = true)]
async fn antigravity_relist_updates_visible_models_and_auto_groups_as_seats_change() {
    const OLD: &str = "fixture-model-amber";
    const RETIRED: &str = "fixture-model-silver";
    const ADDED: &str = "fixture-model-violet";
    const REPLACEMENT: &str = "fixture-model-copper";
    let upstream = Upstream::default();
    upstream.replies.lock().unwrap().agy_models =
        BTreeMap::from([("first-seat", OLD), ("retired-seat", RETIRED)]);
    let f = Fixture::start(
        [(antigravity::provider(), None)],
        json!([agy_seat("first-seat", true), agy_seat("retired-seat", true)]),
        &[OLD, RETIRED, ADDED, REPLACEMENT],
        upstream,
    )
    .await;
    let status = |model| f.visible_and_grouped("antigravity", model);
    f.at(15).await;
    drive_until("first Antigravity listing and automatic group", || {
        status(OLD) == (true, true) && status(RETIRED) == (true, true)
    })
    .await;
    let before = f.saved("antigravity");
    f.at(FIRST_RELIST).await;
    {
        let mut replies = f.upstream.replies.lock().unwrap();
        // The first seat's temporary 503 must keep its own last good models.
        replies.agy_models = BTreeMap::from([("new-seat", ADDED)]);
        replies.agy_calls.clear();
    }
    write_logins(
        &f.home,
        &json!([
            agy_seat("first-seat", true),
            agy_seat("retired-seat", false),
            agy_seat("new-seat", true)
        ]),
    );
    f.runtime.reload().unwrap();
    assert_eq!(f.saved("antigravity"), before);
    assert_eq!(status(ADDED), (false, false));
    f.at(FIRST_RELIST + RELIST_EVERY).await;
    drive_until(
        "updated nonempty Antigravity listing and automatic group",
        || status(ADDED) == (true, true),
    )
    .await;
    assert_eq!(status(OLD), (true, true));
    assert_eq!(status(RETIRED), (false, false));
    f.assert_cached_models("antigravity", &[OLD, ADDED]);
    {
        let mut replies = f.upstream.replies.lock().unwrap();
        assert!(replies.agy_calls.iter().any(|seat| seat == "first-seat"));
        assert!(replies.agy_calls.iter().any(|seat| seat == "new-seat"));
        assert!(!replies.agy_calls.iter().any(|seat| seat == "retired-seat"));
        replies.agy_models = BTreeMap::from([("new-seat", REPLACEMENT)]);
        replies.agy_calls.clear();
    }
    write_logins(&f.home, &json!([agy_seat("new-seat", true)]));
    f.runtime.reload().unwrap();
    f.at(FIRST_RELIST + 2 * RELIST_EVERY).await;
    drive_until(
        "replacement Antigravity listing and automatic group",
        || status(REPLACEMENT) == (true, true),
    )
    .await;
    assert_eq!(status(ADDED), (false, false));
    assert_eq!(status(OLD), (false, false));
    f.assert_cached_models("antigravity", &[REPLACEMENT]);
    assert_eq!(f.upstream.replies.lock().unwrap().agy_calls, ["new-seat"]);
    f.assert_custom_config();
    f.stop().await;
}

fn stale_listing(model: &str) -> Live {
    Live {
        fetched_at: Some((Fixed.now() - Duration::from_secs(45 * 60)).to_string()),
        models: vec![Model {
            id: model.into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn initial_listing_does_not_refresh_nonempty_google_catalogs_early() {
    let mut row = gemini_row();
    row["auth"]["expiry_date"] = json!(Fixed.now().as_millisecond() + 86_400_000);
    row["project"] = json!(PROJECT);
    let upstream = Upstream::default();
    upstream.replies.lock().unwrap().agy_models =
        BTreeMap::from([("witness-seat", "fixture-model-startup")]);
    let f = Fixture::start(
        [
            (gemini::provider(), Some(stale_listing(FLASH_BEFORE))),
            (antigravity::provider(), None),
        ],
        json!([row, agy_seat("witness-seat", true)]),
        &[FLASH_BEFORE],
        upstream,
    )
    .await;
    // The serial worker must have passed Gemini when it publishes the next
    // provider's first list. Merely advancing to 119s can skip this beat.
    f.at(15).await;
    drive_until("startup account list", || {
        f.visible_and_grouped("antigravity", "fixture-model-startup")
            .0
    })
    .await;
    assert!(f.began.elapsed() < Duration::from_secs(FIRST_RELIST));
    let early = f.upstream.replies.lock().unwrap().gemini_calls.clone();
    f.stop().await;
    assert!(early.is_empty(), "premature Gemini relist: {early:?}");
}

#[tokio::test(start_paused = true)]
async fn gemini_relist_keeps_last_good_catalog_on_quota_failure_and_uses_new_project() {
    let mut row = gemini_row();
    row["auth"]["expiry_date"] = json!(Fixed.now().as_millisecond() + 86_400_000);
    row["project"] = json!("fixture-original-project");
    let upstream = Upstream::default();
    upstream.replies.lock().unwrap().agy_models =
        BTreeMap::from([("witness-seat", "fixture-model-next")]);
    let f = Fixture::start(
        [
            (gemini::provider(), Some(stale_listing(FLASH_BEFORE))),
            (
                antigravity::provider(),
                Some(stale_listing("fixture-model-previous")),
            ),
        ],
        json!([row, agy_seat("witness-seat", true)]),
        &[FLASH_BEFORE, FLASH_AFTER],
        upstream,
    )
    .await;
    let status = |model| f.visible_and_grouped("gemini", model);
    assert_eq!(status(FLASH_BEFORE), (true, true));
    let before = f.saved("gemini");
    google_project::Edit::open(f.home.home(), Arc::new(Time(f.began)), "gemini", USER)
        .unwrap()
        .set(PROJECT)
        .unwrap();
    f.runtime.reload().unwrap();
    f.at(FIRST_RELIST - 1).await;
    assert!(f.upstream.replies.lock().unwrap().gemini_calls.is_empty());
    f.at(FIRST_RELIST).await;
    drive_until(
        "first attempt to refresh the nonempty Gemini catalog",
        || f.upstream.replies.lock().unwrap().gemini_calls.len() == 1,
    )
    .await;
    // The worker processes accounts serially. The next provider's published
    // listing confirms that the failed HTTP response has been processed
    // before advancing the clock past Gemini's request deadline.
    drive_until("first account relist beat completed", || {
        f.visible_and_grouped("antigravity", "fixture-model-next").0
    })
    .await;
    f.at(FIRST_RELIST + RELIST_EVERY).await;
    drive_until("Gemini retry on the following hourly check", || {
        f.upstream.replies.lock().unwrap().gemini_calls.len() == 2
    })
    .await;
    {
        let replies = f.upstream.replies.lock().unwrap();
        assert!(replies.gemini_calls[0].0 >= f.began + Duration::from_secs(FIRST_RELIST));
        assert!(
            replies.gemini_calls[1].0 >= f.began + Duration::from_secs(FIRST_RELIST + RELIST_EVERY)
        );
        assert!(
            replies
                .gemini_calls
                .iter()
                .all(|(_, project)| project == PROJECT)
        );
    }
    // The retry has reached the upstream but is still waiting for a reply.
    // The failed pass has already completed, so both published and saved
    // catalogs must still be the ones from before the project edit.
    assert_eq!(f.saved("gemini"), before);
    assert_eq!(status(FLASH_BEFORE), (true, true));
    assert_eq!(status(FLASH_AFTER), (false, false));
    f.upstream.finish_gemini_retry.notify_one();
    drive_until(
        "Gemini catalog and automatic group for the new project",
        || status(FLASH_AFTER) == (true, true),
    )
    .await;
    assert_eq!(status(FLASH_BEFORE), (false, false));
    assert_ne!(f.saved("gemini"), before);
    f.assert_custom_config();
    f.stop().await;
}

#[tokio::test(start_paused = true)]
async fn gemini_relist_drops_in_flight_catalog_on_project_edit_and_shutdown() {
    let mut row = gemini_row();
    row["auth"]["expiry_date"] = json!(Fixed.now().as_millisecond() + 86_400_000);
    row["project"] = json!(PROJECT);
    let upstream = Upstream {
        hold_first_gemini: true,
        ..Default::default()
    };
    upstream.replies.lock().unwrap().agy_models =
        BTreeMap::from([("witness-seat", "fixture-model-next")]);
    let f = Fixture::start(
        [
            (gemini::provider(), Some(stale_listing(FLASH_BEFORE))),
            (
                antigravity::provider(),
                Some(stale_listing("fixture-model-previous")),
            ),
        ],
        json!([row, agy_seat("witness-seat", true)]),
        &[FLASH_BEFORE, FLASH_AFTER],
        upstream,
    )
    .await;
    let before = f.saved("gemini");
    f.at(FIRST_RELIST).await;
    drive_until("initial project request in flight", || {
        f.upstream.replies.lock().unwrap().gemini_calls.len() == 1
    })
    .await;
    assert_eq!(
        f.upstream.replies.lock().unwrap().gemini_calls[0].1,
        PROJECT
    );
    const NEXT_PROJECT: &str = "fixture-next-project";
    google_project::Edit::open(f.home.home(), Arc::new(Time(f.began)), "gemini", USER)
        .unwrap()
        .set(NEXT_PROJECT)
        .unwrap();
    f.runtime.reload().unwrap();
    f.upstream.finish_gemini_retry.notify_one();
    drive_until("relist beat after discarding the old project", || {
        f.visible_and_grouped("antigravity", "fixture-model-next").0
    })
    .await;
    assert_eq!(f.saved("gemini"), before);
    assert_eq!(f.visible_and_grouped("gemini", FLASH_AFTER), (false, false));

    f.at(FIRST_RELIST + RELIST_EVERY).await;
    drive_until("edited project request in flight", || {
        f.upstream.replies.lock().unwrap().gemini_calls.len() == 2
    })
    .await;
    assert_eq!(
        f.upstream.replies.lock().unwrap().gemini_calls[1].1,
        NEXT_PROJECT
    );
    f.assert_custom_config();
    let cache = LiveCache::new(&f.home.path("v2"), "gemini");
    // Shutdown must join the worker while the loopback response remains gated.
    f.workers.shutdown().await.unwrap();
    assert_eq!(fs::read(cache.path()).unwrap(), before);
    f.server.abort();
    assert!(f.server.await.unwrap_err().is_cancelled());
}
