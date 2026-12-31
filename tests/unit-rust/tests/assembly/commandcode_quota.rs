use super::*;
use crate::live::Runtime;
use axum::{Json, Router, http::StatusCode, routing::get};
use moepie_core::{
    clock::{Clock, Timestamp},
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderStore},
};
use moepie_gateway::live::{Network, NetworkError};
use serde_json::json;
use std::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst},
};

struct Time(AtomicI64);
impl Clock for Time {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(SeqCst)).unwrap()
    }
}

struct Local {
    base: reqwest::Url,
    client: reqwest::Client,
}

type Reply<'a> = Pin<Box<dyn Future<Output = Result<reqwest::Response, NetworkError>> + Send + 'a>>;
impl Network for Local {
    fn send_until<'a>(&'a self, _: reqwest::Request, _: Option<&'a str>, _: Instant) -> Reply<'a> {
        panic!("billing must not follow redirects")
    }
    fn send_fixed<'a>(
        &'a self,
        mut req: reqwest::Request,
        proxy: Option<&'a str>,
        _: Instant,
    ) -> Reply<'a> {
        assert_eq!(req.method(), reqwest::Method::GET);
        assert_eq!(
            req.url().origin().ascii_serialization(),
            "https://api.commandcode.ai"
        );
        assert!(matches!(
            req.url().path(),
            "/alpha/billing/credits" | "/alpha/billing/subscriptions"
        ));
        assert_eq!(proxy, Some("http://127.0.0.1:3849"));
        assert!(req.headers()["authorization"].is_sensitive());
        *req.url_mut() = self.base.join(req.url().path()).unwrap();
        Box::pin(async move {
            self.client
                .execute(req)
                .await
                .map_err(|_| NetworkError::Connect)
        })
    }
    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
}

const START: i64 = 1_900_000_000;

fn billing(calls: Arc<AtomicUsize>) -> Router {
    let asks = calls;
    Router::new()
        .route(
            "/alpha/billing/credits",
            get(|h: reqwest::header::HeaderMap| async move {
                let mut reply = json!({"credits":{"monthlyCredits":5.22},"windowLimits":{
                "fiveHour":{"used":1,"cap":14},"weekly":{"used":2,"cap":35}}});
                match h["authorization"].to_str().unwrap() {
                    "Bearer fixture-direct" => reply["credits"]["planId"] = "individual-pro".into(),
                    "Bearer fixture-wallet" => reply["windowLimits"] = Value::Null,
                    "Bearer fixture-one" | "Bearer fixture-other" => (),
                    _ => return (StatusCode::UNAUTHORIZED, Json(Value::Null)),
                }
                (StatusCode::OK, Json(reply))
            }),
        )
        .route(
            "/alpha/billing/subscriptions",
            get(move |h: reqwest::header::HeaderMap| {
                let n = asks.fetch_add(1, SeqCst);
                async move {
                    if h["authorization"] != "Bearer fixture-one" || n == 1 {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
                    }
                    if n == 2 {
                        return (StatusCode::OK, Json(json!({"success":false})));
                    }
                    let status = if n == 0 { "active" } else { "canceled" };
                    (
                        StatusCode::OK,
                        Json(json!({"success":true,"data":{"status":status,
                    "planId":"individual-go-monthly","currentPeriodEnd": (START + 700) * 1000}})),
                    )
                }
            }),
        )
}

#[tokio::test]
async fn f1b_command_code_fills_the_plan_per_key_and_keeps_credits_on_outage() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let app = billing(calls.clone());
    let tmp = tempfile::tempdir().unwrap();
    Inputs::initialize(tmp.path(), Default::default()).unwrap();
    let mut p = ProviderSettings::new("billing");
    p.endpoints.chat = Some("https://api.commandcode.ai/provider/v1".into());
    p.models.push("m".into());
    p.proxy = Some("http://127.0.0.1:3849".into());
    p.add_keys(
        &[
            "fixture-one",
            "fixture-other",
            "fixture-direct",
            "fixture-wallet",
        ],
        None,
    )
    .unwrap();
    let seats: Vec<_> = p
        .keys
        .iter()
        .map(|k| AccountKey {
            provider: p.id.clone(),
            id: k.id.clone(),
        })
        .collect();
    ProviderFile::open(&tmp.path().join("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let clock = Arc::new(Time(AtomicI64::new(START)));
    let runtime = Arc::new(Runtime::open(tmp.path(), clock.clone()).unwrap());
    let frame = Frame::new(
        runtime.pin().generation.clone(),
        Some(Arc::new(Local {
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base: format!("http://{addr}/").parse().unwrap(),
        })),
    );
    let host = Host {
        runtime,
        codex: None,
        stepfun: Default::default(),
        command_plans: Default::default(),
    };
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let get = |i: usize| read(&host, &frame, &seats[i], Kind::Plan, false);
    let first = get(0).await.unwrap().unwrap();
    clock.0.store(START + 599, SeqCst);
    let warm = get(0).await.unwrap().unwrap();
    let balance = read(&host, &frame, &seats[0], Kind::Balance, false)
        .await
        .unwrap()
        .unwrap();
    let direct = get(2).await.unwrap().unwrap();
    let none = get(3).await.unwrap();
    let before = calls.load(SeqCst);
    clock.0.store(START + 600, SeqCst);
    let unavailable = get(0).await.unwrap().unwrap();
    clock.0.store(START + 701, SeqCst);
    let kept = get(0).await.unwrap().unwrap();
    let other = get(1).await.unwrap().unwrap();
    let canceled = get(0).await.unwrap().unwrap();
    let again = get(0).await.unwrap().unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(before, 1);
    assert_eq!(calls.load(SeqCst), 5);
    for card in [first, warm, unavailable] {
        assert_eq!(card.plan, "Go");
        assert_eq!(card.windows.len(), 3);
        let pool = &card.windows[2];
        assert_eq!(pool.name, "Credits");
        assert_eq!(pool.display, "$4.78 / $10.00");
        assert_eq!(pool.resets_at.unwrap().as_second(), START + 700);
    }
    assert_eq!(balance.balance, "$5.22");
    assert_eq!(direct.plan, "Pro");
    assert!(none.is_none());
    assert_eq!(kept.plan, "Go");
    assert!(kept.windows[2].resets_at.is_none());
    for card in [other, canceled, again] {
        assert!(card.plan.is_empty());
        assert_eq!(card.windows.len(), 2);
    }
}

#[tokio::test]
async fn f1b_command_code_rotation_never_uses_the_old_plan_for_the_same_seat() {
    let mut p = ProviderSettings::new("billing");
    p.add_keys(&["fixture-original", "fixture-replaced"], None)
        .unwrap();
    let seat = AccountKey {
        provider: p.id.clone(),
        id: p.keys[0].id.clone(),
    };
    let cache = CommandPlans::default();
    let clock = Time(AtomicI64::new(START));
    let saved = cache
        .get(&seat, &p.keys[0], &clock, async {
            CommandPlan::read(&json!({"data":{"planId":"individual-pro"}}))
        })
        .await;
    let mut replacement = p.keys[1].clone();
    replacement.id.clone_from(&seat.id);
    let missing = cache.get(&seat, &replacement, &clock, async { None }).await;
    let mut first = Card::default();
    saved.supplement(&mut first, &Value::Null, clock.now());
    assert_eq!(first.plan, "Pro");
    let mut second = Card::default();
    missing.supplement(&mut second, &Value::Null, clock.now());
    assert!(second.plan.is_empty());
}
