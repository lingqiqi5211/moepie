use moepie_core::routes::admission::{
    Admission, Alternative, Concurrency, Lane, Limits, Refusal, SearchScope,
};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::time::{Instant, advance};

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}
fn limits(concurrency: usize, rpm: usize) -> Limits {
    Limits {
        concurrency,
        rpm,
        ..Default::default()
    }
}
fn lane(c: usize, r: usize) -> Admission {
    let a = Admission::new(Instant::now);
    a.configure("id", limits(c, r));
    a
}
fn poll<F: Future>(future: &mut Pin<Box<F>>) -> Poll<F::Output> {
    future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
}

#[test]
fn limit_settings() {
    let concurrency = |provider, plugin, account| Concurrency {
        provider,
        plugin,
        account,
    };
    let checked = Limits::checked;
    assert_eq!(
        checked(concurrency(None, 6, None), 0, 0, 0),
        Ok(limits(6, 0))
    );
    assert_eq!(
        checked(concurrency(Some(0), 6, None), 0, 0, 0),
        Ok(limits(0, 0))
    );
    assert_eq!(
        checked(concurrency(Some(5), 6, Some(0)), 0, 0, 0),
        Ok(limits(0, 0))
    );
    assert_eq!(
        checked(concurrency(Some(5), 6, Some(1000)), 10000, 3600, 10000),
        Ok(Limits {
            concurrency: 1000,
            queue: 10000,
            wait: secs(3600),
            rpm: 10000
        })
    );
    for n in [-1, 1001] {
        assert_eq!(
            checked(concurrency(Some(n), 0, None), 0, 0, 0),
            Err(Refusal::Invalid)
        );
        assert_eq!(
            checked(concurrency(None, 0, Some(n)), 0, 0, 0),
            Err(Refusal::Invalid)
        );
    }
    for (q, w, r) in [
        (-1, 0, 0),
        (0, -1, 0),
        (0, 0, -1),
        (10001, 0, 0),
        (0, 3601, 0),
        (0, 0, 10001),
    ] {
        assert_eq!(
            checked(concurrency(None, 0, None), q, w, r),
            Err(Refusal::Invalid)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn fifo_and_cancel() {
    let a = lane(1, 0);
    let first = a.acquire("p", "id").await.unwrap();
    assert_eq!(first.queued, secs(0));
    let mut pending: Vec<_> = (0..4096)
        .map(|_| {
            let mut f = Box::pin(a.acquire("other group", "id"));
            assert!(poll(&mut f).is_pending());
            f
        })
        .collect();
    assert_eq!(
        a.lanes()["id"],
        Lane {
            busy: 1,
            waiting: 4096,
            limit: 1
        }
    );
    drop(pending.remove(2));
    advance(secs(7)).await;
    drop(first);
    drop(pending.remove(0));
    assert!(poll(pending.last_mut().unwrap()).is_pending());
    for f in pending {
        let permit = f.await.unwrap();
        assert_eq!(permit.queued, secs(7));
        assert!(!a.ready("id"));
    }
    assert!(a.lanes().is_empty());
    let owner = a.clone();
    let panic = tokio::spawn(async move {
        let _hold = owner.acquire("p", "id").await.unwrap();
        panic!("lost response");
    });
    assert!(panic.await.unwrap_err().is_panic());
    assert!(a.lanes().is_empty());
    let owner = a.clone();
    let disconnected = tokio::spawn(async move {
        let _hold = owner.acquire("p", "id").await.unwrap();
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    assert_eq!(a.lanes()["id"].busy, 1);
    disconnected.abort();
    assert!(disconnected.await.unwrap_err().is_cancelled());
    assert!(a.lanes().is_empty());
}

#[tokio::test(start_paused = true)]
async fn live_limits() {
    let a = lane(0, 0);
    let x = a.acquire("p", "id").await.unwrap();
    let y = a.acquire("p", "id").await.unwrap();
    assert_eq!(a.lanes()["id"].busy, 2);
    a.configure("id", limits(1, 0));
    let mut f = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut f).is_pending());
    drop(x);
    assert!(poll(&mut f).is_pending());
    a.configure("id", limits(2, 0));
    let z = f.await.unwrap();
    let other = a.clone();
    let job = tokio::spawn(async move { other.acquire("p", "id").await.unwrap() });
    tokio::task::yield_now().await;
    assert_eq!(a.lanes()["id"].waiting, 1);
    a.configure("id", limits(0, 0));
    assert_eq!(a.lanes()["id"].waiting, 0);
    let w = job.await.unwrap();
    assert_eq!(
        a.lanes()["id"],
        Lane {
            busy: 3,
            waiting: 0,
            limit: 0
        }
    );
    drop((w, z, y));
    assert!(a.lanes().is_empty());

    // Returning a slot also makes room in a bounded queue, even before
    // the executor polls the waiter which just received that slot.
    a.configure(
        "id",
        Limits {
            queue: 1,
            ..limits(1, 0)
        },
    );
    let hold = a.acquire("p", "id").await.unwrap();
    let mut next = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut next).is_pending());
    drop(hold);
    let mut last = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut last).is_pending());
    drop(next);
    assert_eq!(a.lanes()["id"].waiting, 0);
    drop(last.await.unwrap());
    assert!(a.lanes().is_empty());
}

#[tokio::test(start_paused = true)]
async fn wait_bounds() {
    let a = lane(1, 0);
    let hold = a.acquire("p", "id").await.unwrap();
    a.configure(
        "id",
        Limits {
            queue: 1,
            wait: secs(8),
            ..limits(1, 0)
        },
    );
    let mut f = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut f).is_pending());
    assert!(matches!(a.acquire("p", "id").await, Err(Refusal::Full)));
    advance(secs(3)).await;
    assert!(poll(&mut f).is_pending());
    a.configure(
        "id",
        Limits {
            wait: secs(4),
            ..limits(1, 0)
        },
    );
    assert!(matches!(f.await,Err(Refusal::Timeout{waited}) if waited==secs(4)));
    assert_eq!(a.lanes()["id"].waiting, 0);
    drop(hold);
    assert!(a.lanes().is_empty());
}

#[tokio::test(start_paused = true)]
async fn ready_alternative() {
    let a = lane(1, 1);
    let alt = |provider, who, reserve| Alternative {
        provider,
        who,
        reserve,
    };
    let xs = [
        alt("p", "id", false),
        alt("p", "id", false),
        alt("p", "r", true),
        alt("q", "q", false),
        alt("p", "other", false),
    ];
    assert_eq!(a.alternative(&xs, 0, SearchScope::Group, false), None);
    let hold = a.acquire("p", "id").await.unwrap();
    assert_eq!(a.alternative(&xs, 0, SearchScope::Group, true), None);
    assert_eq!(a.alternative(&xs, 0, SearchScope::Group, false), Some(3));
    assert_eq!(a.alternative(&xs, 0, SearchScope::Provider, false), Some(4));
    drop(hold);
    assert_eq!(a.alternative(&xs, 0, SearchScope::Provider, false), Some(4));
    assert_eq!(
        a.alternative(&xs[..4], 0, SearchScope::Provider, false),
        None
    );
    advance(secs(61)).await;
    assert_eq!(a.alternative(&xs, 0, SearchScope::Provider, false), None);
}

#[tokio::test(start_paused = true)]
async fn rpm_window() {
    let a = lane(0, 2);
    assert_eq!(a.meter("id").await, Ok(secs(0)));
    advance(secs(2)).await;
    assert_eq!(a.meter("id").await, Ok(secs(0)));
    let mut f = Box::pin(a.meter("id"));
    assert!(poll(&mut f).is_pending());
    let mut g = Box::pin(a.meter("id"));
    assert!(poll(&mut g).is_pending());
    assert_eq!(a.rpm_used("id"), 4);
    advance(secs(58)).await;
    assert!(poll(&mut f).is_pending());
    assert_eq!(f.await, Ok(secs(59)));
    assert_eq!(g.await, Ok(secs(61)));
    assert_eq!(a.rpm_used("id"), 2);
    a.configure(
        "id",
        Limits {
            wait: secs(1),
            ..limits(1, 2)
        },
    );
    advance(Duration::from_millis(450)).await;
    let e = a.acquire("p", "id").await.err().unwrap();
    assert_eq!(
        e,
        Refusal::Rpm {
            limit: 2,
            after: Duration::from_millis(58550),
            wait: secs(1)
        }
    );
    assert_eq!(e.retry_after(), 59);
    assert!(!e.to_string().contains("id"));
    assert!(a.lanes().is_empty());
    advance(secs(61)).await;
    assert_eq!(a.rpm_used("id"), 0);
    a.configure("id", limits(1, 1));
    a.meter("id").await.unwrap();
    let mut f = Box::pin(a.meter("id"));
    assert!(poll(&mut f).is_pending());
    assert_eq!(
        a.meter("id").await,
        Err(Refusal::Rpm {
            limit: 1,
            after: secs(122),
            wait: secs(120)
        })
    );
}

#[tokio::test(start_paused = true)]
async fn rpm_cancel() {
    let a = lane(2, 2);
    a.meter("id").await.unwrap();
    a.meter("id").await.unwrap();
    let mut f = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut f).is_pending());
    let mut g = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut g).is_pending());
    let mut h = Box::pin(a.acquire("p", "id"));
    assert!(poll(&mut h).is_pending());
    assert_eq!(a.lanes()["id"].waiting, 1);
    assert_eq!(a.rpm_used("id"), 4);
    drop(f);
    assert_eq!(a.rpm_used("id"), 3);
    assert!(poll(&mut h).is_pending());
    assert_eq!(a.rpm_used("id"), 4);
    advance(secs(5)).await;
    a.configure("id", limits(2, 3));
    let p = g.await.unwrap();
    assert_eq!(p.rpm_wait, secs(5));
    a.configure("id", limits(2, 1));
    assert!(poll(&mut h).is_pending());
    advance(secs(60)).await;
    assert!(poll(&mut h).is_pending());
    assert_eq!(h.await.unwrap().rpm_wait, secs(66));
    drop(p);
    assert!(a.lanes().is_empty());
    advance(secs(61)).await;
    assert_eq!(a.rpm_used("id"), 0);
    a.meter("id").await.unwrap();
    let mut j = Box::pin(a.meter("id"));
    assert!(poll(&mut j).is_pending());
    a.configure("id", limits(0, 0));
    assert_eq!(j.await, Ok(secs(0)));
}

#[tokio::test(start_paused = true)]
async fn attempt_ticket() {
    let a = lane(1, 2);
    a.configure("q", limits(0, 1));
    let p = a.acquire("p", "id").await.unwrap();
    assert_eq!(p.charge("q", "q").await, Ok(secs(0)));
    assert_eq!(a.rpm_used("q"), 1);
    assert_eq!(p.charge("p", "other").await, Ok(secs(0)));
    assert_eq!(a.rpm_used("id"), 1);
    assert_eq!(p.charge("p", "other").await, Ok(secs(0)));
    assert_eq!(a.rpm_used("id"), 2);
    assert_eq!(a.rpm_used("other"), 0);
    a.configure(
        "id",
        Limits {
            wait: secs(1),
            ..limits(1, 2)
        },
    );
    assert_eq!(p.charge("p", "id").await, Ok(secs(61)));
}

#[tokio::test(start_paused = true)]
async fn rpm_reverse_poll_at_deadline() {
    let a = lane(0, 2);
    a.configure(
        "id",
        Limits {
            wait: secs(61),
            ..limits(0, 2)
        },
    );
    for _ in 0..2 {
        a.meter("id").await.unwrap();
    }
    let mut head = Box::pin(a.meter("id"));
    let mut next = Box::pin(a.meter("id"));
    assert!(poll(&mut head).is_pending());
    assert!(poll(&mut next).is_pending());
    advance(secs(61)).await;
    assert_eq!(poll(&mut next), Poll::Ready(Ok(secs(61))));
    assert_eq!(head.await, Ok(secs(61)));
    assert_eq!(a.rpm_used("id"), 2);
    assert!(!a.ready("id"));
}

#[tokio::test(start_paused = true)]
async fn rpm_lift_with_shorter_wait() {
    for rpm in [0, 3] {
        let a = lane(0, 1);
        a.meter("id").await.unwrap();
        let mut head = Box::pin(a.meter("id"));
        assert!(poll(&mut head).is_pending());
        advance(secs(2)).await;
        let mut next = Box::pin(a.meter("id"));
        assert!(poll(&mut next).is_pending());
        advance(secs(8)).await;
        a.configure(
            "id",
            Limits {
                wait: secs(5),
                ..limits(0, rpm)
            },
        );
        assert_eq!(poll(&mut next), Poll::Ready(Ok(secs(8))));
        assert_eq!(head.await, Ok(secs(10)));
    }
}

#[tokio::test(start_paused = true)]
async fn rpm_late_wake() {
    for lift in [false, true] {
        let a = lane(0, 1);
        a.meter("id").await.unwrap();
        let mut head = Box::pin(a.meter("id"));
        assert!(poll(&mut head).is_pending());
        advance(secs(2)).await;
        let mut next = Box::pin(a.meter("id"));
        assert!(poll(&mut next).is_pending());
        let late = Duration::from_millis(5);
        advance(secs(59) + late).await;
        assert_eq!(head.await, Ok(secs(61) + late));
        assert!(poll(&mut next).is_pending());
        advance(secs(60) - late).await;
        assert!(poll(&mut next).is_pending());
        if lift {
            a.configure("id", limits(0, 2));
            assert_eq!(next.await, Ok(secs(119)));
        } else {
            advance(secs(1)).await;
            assert_eq!(
                poll(&mut next),
                Poll::Ready(Err(Refusal::Rpm {
                    limit: 1,
                    after: late,
                    wait: secs(120)
                }))
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn interleavings() {
    let seed = std::env::var("MOEPIE_RPM_SEED").map_or(53919u64, |v| v.parse().unwrap());
    for mut seed in seed..seed.saturating_add(32) {
        let a = lane(3, 5);
        let mut pending = Vec::new();
        let mut held = Vec::new();
        let mut limit = 3;
        let mut rpm = 5;
        let mut sent = Vec::<Instant>::new();
        for _ in 0..512 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let n = (seed >> 32) as usize;
            match n % 8 {
                0 => {
                    limit = n % 5;
                    rpm = n % 13;
                    a.configure(
                        "id",
                        Limits {
                            wait: secs(90),
                            ..limits(limit, rpm)
                        },
                    );
                }
                1 => advance(secs((n % 65) as u64)).await,
                2 if !pending.is_empty() => {
                    let i = n % pending.len();
                    drop(pending.swap_remove(i));
                }
                3 if !held.is_empty() => {
                    let i = n % held.len();
                    drop(held.swap_remove(i));
                }
                _ => pending.push(Box::pin(a.acquire("p", "id"))),
            }
            let before = a.lanes().get("id").copied().unwrap_or_default().busy;
            if n & 8 != 0 {
                pending.reverse();
            }
            let now = Instant::now();
            sent.retain(|&t| now.duration_since(t) < secs(61));
            pending.retain_mut(|f| match poll(f) {
                Poll::Pending => true,
                Poll::Ready(result) => {
                    if let Ok(p) = result {
                        if rpm > 0 {
                            assert!(sent.len() < rpm, "seed {seed}, sent {sent:?}, rpm {rpm}");
                            sent.push(now);
                        }
                        held.push(p);
                    }
                    false
                }
            });
            let state = a.lanes().get("id").copied().unwrap_or_default();
            assert!(limit == 0 || state.busy <= before.max(limit));
            assert_eq!(state.busy + state.waiting, held.len() + pending.len());
        }
        drop(pending);
        drop(held);
        advance(secs(61)).await;
        assert!(a.lanes().is_empty());
        assert_eq!(a.rpm_used("id"), 0);
    }
}
