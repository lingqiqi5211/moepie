use super::super::collect;
use super::*;
use crate::{
    Services, Sockets,
    own::quotas::{Reader, Reading},
};
use futures_util::future::BoxFuture;
use moepie_core::{
    clock::{SystemClock, Timestamp},
    providers::{GatewayConfig, ProviderSettings},
    quotas::{Card, Failure, Window},
    routes::{Mode, Planning, Scheduler, groups::Policy},
};
use tokio::sync::Notify;

#[derive(Clone, Copy)]
enum Reply {
    Unavailable,
    Missing,
    Kept,
    Dated,
    Wait,
    Fresh,
}

struct Vendor {
    reply: Reply,
    entered: Notify,
}

fn card(used: f64) -> Card {
    Card {
        windows: vec![Window {
            name: "week".into(),
            used,
            ..Default::default()
        }],
        ..Default::default()
    }
}

impl Reader for Vendor {
    fn sample<'a>(
        &'a self,
        _: &'a Frame,
        _: &'a AccountKey,
        _: &'a str,
        mode: Request,
    ) -> BoxFuture<'a, Result<Option<Reading>, Failure>> {
        Box::pin(async move {
            match mode {
                Request::Cached => Ok(Some(Reading::Cached(card(92.)))),
                Request::Refresh => Ok(Some(Reading::Fresh(card(17.)))),
                Request::Live => panic!("automatic reads are disabled"),
                Request::AfterQuota => {
                    self.entered.notify_one();
                    match self.reply {
                        Reply::Unavailable => Err(Failure::Temporary),
                        Reply::Missing => Ok(None),
                        Reply::Kept => Ok(Some(Reading::Cached(card(92.)))),
                        Reply::Dated => Ok(Some(Reading::Fresh(Card {
                            as_of: Some(Timestamp::UNIX_EPOCH),
                            ..card(92.)
                        }))),
                        Reply::Wait => std::future::pending().await,
                        Reply::Fresh => Ok(Some(Reading::Fresh(card(75.)))),
                    }
                }
            }
        })
    }
}

fn seat(id: &str) -> AccountKey {
    AccountKey {
        provider: "pool".into(),
        id: id.into(),
    }
}

fn rig(reply: Reply) -> (Gateway, Arc<Vendor>) {
    let mut config = GatewayConfig::default();
    config
        .providers
        .providers
        .push(ProviderSettings::new("pool"));
    let mut frame = Frame::explicit(config);
    let generation = Arc::get_mut(&mut frame.generation).unwrap();
    Arc::make_mut(&mut generation.settings).quota_reads_asked = true;
    let frame = Arc::new(frame);
    let mut services = Services::memory(Arc::new(SystemClock));
    let vendor = Arc::new(Vendor {
        reply,
        entered: Notify::new(),
    });
    services.quota_reader = Some(vendor.clone());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    (
        Gateway::listen(move || frame.clone(), Sockets::default(), client, services),
        vendor,
    )
}

fn refuse(g: &Gateway) {
    let frame = g.pin();
    let candidate = Candidate {
        row: Scheduler::default().row(
            &Default::default(),
            &Default::default(),
            "",
            &Planning {
                now: Timestamp::UNIX_EPOCH,
                rests: &Default::default(),
                prices: None,
                defaults: &Default::default(),
                mode: Mode::Peek,
            },
        ),
        provider: Arc::new(ProviderSettings::new("pool")),
        credential: Credential::Account {
            agent: "pool".into(),
            id: "a".into(),
            user: "A".into(),
        },
        policy: Policy {
            first_token: 0,
            patience: 0,
            sink: false,
        },
        fallback: false,
        place: 1,
    };
    after_quota(g, &frame, &candidate);
}

async fn collect_one(g: &Gateway, id: &str, mode: Request) -> Vec<Sample> {
    let s = g.services();
    let target = Target {
        seat: seat(id),
        user: id.to_uppercase(),
        key: None,
        allow_legacy: true,
    };
    collect(
        s.quota_reader.as_deref().unwrap(),
        &g.pin(),
        &s.quotas,
        vec![target],
        (mode, s.clock.now()),
    )
    .await
}

fn publish(g: &Gateway, samples: Vec<Sample>) {
    for sample in samples {
        sample.commit(g.services(), &g.pin(), g.services().clock.now());
    }
}

fn used(g: &Gateway, id: &str) -> Option<f64> {
    g.services()
        .quotas
        .located(g.services().clock.now(), None)
        .into_iter()
        .find(|row| row.account_id == id)
        .map(|row| row.card.windows[0].used)
}

#[tokio::test]
async fn rejected_cache_cannot_return_on_failure_or_empty_reply() {
    for reply in [Reply::Unavailable, Reply::Missing] {
        let (g, _) = rig(reply);
        publish(&g, collect_one(&g, "a", Request::Refresh).await);
        refuse(&g);
        g.services().drain_subscription_reads().await;
        let cached = collect_one(&g, "a", Request::Cached).await;
        assert!(
            cached.is_empty(),
            "refused cache should not even be sampled"
        );
        publish(&g, cached);
        publish(&g, collect_one(&g, "b", Request::Cached).await);
        assert_eq!(used(&g, "b"), Some(92.));
        assert_eq!(used(&g, "a"), Some(17.), "retain the last accepted card");
    }
}

#[tokio::test]
async fn rejected_cache_returned_by_the_provider_is_not_a_fresh_sample() {
    for reply in [Reply::Kept, Reply::Dated] {
        let (g, _) = rig(reply);
        refuse(&g);
        g.services().drain_subscription_reads().await;
        assert_eq!(used(&g, "a"), None);
        assert!(collect_one(&g, "a", Request::Cached).await.is_empty());
        assert_eq!(used(&g, "a"), None);
    }
}

#[tokio::test]
async fn rejected_cache_collected_before_refusal_is_rechecked_at_commit() {
    let (g, _) = rig(Reply::Unavailable);
    let delayed = collect_one(&g, "a", Request::Cached).await;
    assert_eq!(delayed.len(), 1);
    refuse(&g);
    g.services().drain_subscription_reads().await;
    publish(&g, delayed);
    assert_eq!(used(&g, "a"), None);
}

#[tokio::test(start_paused = true)]
async fn rejected_cache_stays_blocked_after_timeout_or_cancel_until_a_real_refresh() {
    for cancel in [false, true] {
        let (g, vendor) = rig(Reply::Wait);
        refuse(&g);
        tokio::time::timeout(Duration::from_secs(1), vendor.entered.notified())
            .await
            .unwrap();
        if cancel {
            g.services()
                .subscription_reads
                .0
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .abort_all();
        } else {
            tokio::time::advance(Duration::from_secs(28)).await;
        }
        g.services().drain_subscription_reads().await;
        publish(&g, collect_one(&g, "a", Request::Cached).await);
        assert_eq!(used(&g, "a"), None);
        publish(&g, collect_one(&g, "a", Request::Refresh).await);
        assert_eq!(used(&g, "a"), Some(17.));
        assert_eq!(collect_one(&g, "a", Request::Cached).await.len(), 1);
    }
}

#[tokio::test]
async fn cancelled_waiter_releases_the_slot_without_readmitting_the_displaced_sample() {
    let (g, _) = rig(Reply::Fresh);
    let old = collect_one(&g, "a", Request::Refresh).await;
    assert_eq!(old.len(), 1);
    refuse(&g);
    g.services()
        .subscription_reads
        .0
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .abort_all();
    g.services().drain_subscription_reads().await;
    publish(&g, old);
    assert_eq!(used(&g, "a"), None);
    publish(&g, collect_one(&g, "a", Request::Refresh).await);
    assert_eq!(used(&g, "a"), Some(17.));
}

#[tokio::test]
async fn only_a_fresh_followup_reopens_the_vendor_cache() {
    let (g, _) = rig(Reply::Fresh);
    let old = collect_one(&g, "a", Request::Refresh).await;
    refuse(&g);
    publish(&g, old);
    g.services().drain_subscription_reads().await;
    assert_eq!(used(&g, "a"), Some(75.));
    assert_eq!(collect_one(&g, "a", Request::Cached).await.len(), 1);
}
