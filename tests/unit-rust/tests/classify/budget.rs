use super::*;
use futures_util::poll;
use tokio::time::{Instant, advance, sleep};

#[tokio::test(start_paused = true)]
async fn zero_budget_preserves_prior_records_even_on_cache_hits() {
    let (c, time, mut q) = setup();
    let mut budget = Budget::new(Duration::from_secs(4));
    q.previous.intent = "build".into();
    let hit = q.clone();
    let first = c
        .classify(cli("outer", &hit), &mut budget, || async {
            hit.parse("2", "")
        })
        .await;
    assert_eq!(first.verdict.intent, "read");
    q.text = "other".into();
    c.classify(cli("g", &q), &mut fresh_budget(), || async {
        Err(Failure::Transport)
    })
    .await;
    let prior = c.failure(&q.scope, &q.model).unwrap();
    assert_eq!(prior.failure, Failure::Transport);
    let empty = c
        .classify(cli("g", &q), &mut Budget::new(Duration::ZERO), never)
        .await;
    assert_eq!(empty.failure, Some(Failure::Spent));
    assert_eq!(c.group_failure(&q.scope, "g", &q.model), Some(prior));
    advance(Duration::from_secs(4)).await;
    for elapsed in [0, 35] {
        time.advance(SignedDuration::from_secs(elapsed));
        let answer = c.classify(cli("g", &q), &mut budget, never).await;
        assert_eq!(answer.failure, Some(Failure::Spent));
        assert_eq!(answer.verdict.intent, "build");
        let answer = c.classify(cli("g", &hit), &mut budget, never).await;
        assert!(answer.cached);
        assert_eq!(answer.verdict.intent, "read");
        assert_eq!(c.failure(&q.scope, &q.model), Some(prior));
        assert_eq!(c.group_failure(&q.scope, "g", &q.model), Some(prior));
    }
}

#[tokio::test(start_paused = true)]
async fn fresh_waiters_share_one_retry_after_spent_or_cancelled_leader() {
    for cancelled in [false, true] {
        let (c, _, q) = setup();
        let mut short = Budget::new(Duration::from_secs(4));
        short.run(async { q.parse("1", "") }).await.unwrap();
        advance(Duration::from_millis(3900)).await;
        let calls = Cell::new(0);
        let ask = || async {
            calls.set(calls.get() + 1);
            sleep(Duration::from_millis(500)).await;
            q.parse("2", "")
        };
        let mut leader = Box::pin(c.classify(cli("inner", &q), &mut short, ask));
        assert!(poll!(&mut leader).is_pending());
        advance(Duration::from_millis(20)).await;
        let mut one = fresh_budget();
        let mut two = fresh_budget();
        let mut a = Box::pin(c.classify(cli("a", &q), &mut one, ask));
        let mut b = Box::pin(c.classify(cli("b", &q), &mut two, ask));
        assert!(poll!(&mut a).is_pending());
        assert!(poll!(&mut b).is_pending());
        if cancelled {
            drop(leader);
        } else {
            assert_eq!(leader.await.failure, Some(Failure::Spent));
        }
        assert_eq!(c.failure(&q.scope, &q.model), None);
        assert!(poll!(&mut a).is_pending());
        assert!(poll!(&mut b).is_pending());
        assert_eq!(calls.get(), 2);
        for group in ["a", "b"] {
            assert_eq!(c.group_failure(&q.scope, group, &q.model), None);
        }
        let (a, b) = tokio::join!(a, b);
        assert_eq!((a.cached, b.cached), (false, true));
        assert_eq!(a.verdict.intent, "read");
        assert_eq!(a.verdict, b.verdict);
        assert_eq!(calls.get(), 2);
    }
}

#[tokio::test(start_paused = true)]
async fn cancelled_leader_does_not_extend_waiters_deadline() {
    let (c, _, q) = setup();
    let mut long = fresh_budget();
    let mut leader = Box::pin(c.classify(cli("first", &q), &mut long, pending));
    assert!(poll!(&mut leader).is_pending());
    let mut budget = Budget::new(Duration::from_secs(4));
    let start = Instant::now();
    let mut waiter = Box::pin(c.classify(cli("second", &q), &mut budget, pending));
    assert!(poll!(&mut waiter).is_pending());
    advance(Duration::from_secs(3)).await;
    drop(leader);
    let decision = waiter.await;
    assert_eq!(decision.failure, Some(Failure::Spent));
    assert_eq!(start.elapsed(), Duration::from_secs(4));
    assert_eq!(c.failure(&q.scope, &q.model), None);
    assert_ne!(
        c.group_failure(&q.scope, "second", &q.model)
            .map(|p| p.failure),
        Some(Failure::Cancelled)
    );
}

#[tokio::test(start_paused = true)]
async fn waiter_timeout_uses_its_own_timestamp() {
    let (c, time, q) = setup();
    c.classify(cli("g", &q), &mut fresh_budget(), || async {
        Err(Failure::Timeout)
    })
    .await;
    let old = c.failure(&q.scope, &q.model).unwrap();
    time.advance(SignedDuration::from_secs(35));
    let mut long = fresh_budget();
    let mut leader = Box::pin(c.classify(cli("g", &q), &mut long, pending));
    assert!(poll!(&mut leader).is_pending());
    let mut budget = Budget::new(Duration::from_secs(4));
    let mut waiter = Box::pin(c.classify(cli("g2", &q), &mut budget, never));
    assert!(poll!(&mut waiter).is_pending());
    time.advance(SignedDuration::from_secs(4));
    advance(Duration::from_secs(4)).await;
    assert_eq!(waiter.await.failure, Some(Failure::Timeout));
    assert_eq!(c.failure(&q.scope, &q.model), Some(old));
    assert_eq!(
        c.group_failure(&q.scope, "g2", &q.model),
        Some(Problem {
            failure: Failure::Timeout,
            at_ms: old.at_ms + 39_000,
        })
    );
}

#[tokio::test]
async fn cancelled_transport_does_not_mark_the_model() {
    let (c, _, q) = setup();
    let answer = c
        .classify(cli("a", &q), &mut fresh_budget(), || async {
            Err(Failure::Cancelled)
        })
        .await;
    assert_eq!(answer.failure, Some(Failure::Cancelled));
    assert_eq!(c.failure(&q.scope, &q.model), None);
}

#[tokio::test]
async fn overlapping_bad_answer_keeps_the_transport_cooldown() {
    let (c, time, q) = setup();
    let mut other = q.clone();
    other.text = "another question".into();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut budget = fresh_budget();
    let mut late = Box::pin(c.classify(cli("bad", &other), &mut budget, || async {
        rx.await.unwrap();
        Err(Failure::InvalidAnswer)
    }));
    assert!(poll!(&mut late).is_pending());
    c.classify(cli("a", &q), &mut fresh_budget(), || async {
        Err(Failure::Transport)
    })
    .await;
    let cause = c.failure(&q.scope, &q.model).unwrap();
    time.advance(SignedDuration::from_secs(1));
    tx.send(()).unwrap();
    assert_eq!(late.await.failure, Some(Failure::InvalidAnswer));
    assert_eq!(
        c.failure(&q.scope, &q.model).unwrap().failure,
        Failure::InvalidAnswer
    );
    let stopped = c.classify(cli("b", &q), &mut fresh_budget(), never).await;
    assert_eq!(stopped.failure, Some(Failure::Resting));
    assert_eq!(c.group_failure(&q.scope, "b", &q.model), Some(cause));
}

#[tokio::test]
async fn invalid_answers_cannot_displace_a_cooling_models_cause() {
    let (c, time, mut q) = setup();
    q.scope = "0".into();
    c.classify(cli("g", &q), &mut fresh_budget(), || async {
        Err(Failure::Transport)
    })
    .await;
    let cause = c.failure("0", &q.model).unwrap();
    for i in 1..=4096 {
        q.scope = i.to_string();
        time.advance(SignedDuration::from_millis(1));
        let answer = c
            .classify(cli("g", &q), &mut fresh_budget(), || async {
                Err(Failure::InvalidAnswer)
            })
            .await;
        assert_eq!(answer.failure, Some(Failure::InvalidAnswer));
    }
    q.scope = "0".into();
    time.advance(SignedDuration::from_millis(904));
    let answer = c.classify(cli("g2", &q), &mut fresh_budget(), never).await;
    assert_eq!(answer.failure, Some(Failure::Resting));
    assert_eq!(c.failure("0", &q.model), Some(cause));
    assert_eq!(c.group_failure("0", "g2", &q.model), Some(cause));
    assert_eq!(c.failure("1", &q.model), None);
    q.scope = "next".into();
    time.advance(SignedDuration::from_millis(1));
    c.classify(cli("g", &q), &mut fresh_budget(), || async {
        Err(Failure::Transport)
    })
    .await;
    assert_eq!(c.failure("0", &q.model), Some(cause));
    assert_eq!(c.failure("2", &q.model), None);
    assert_eq!(
        c.failure("4096", &q.model).unwrap().failure,
        Failure::InvalidAnswer
    );
}

#[tokio::test(start_paused = true)]
async fn a_table_full_of_cooldowns_gives_up_the_one_ending_first() {
    let (c, time, mut q) = setup();
    q.scope = "0".into();
    let mut late = q.clone();
    late.text = "asked before the cooldown".into();
    let (reply, answer) = tokio::sync::oneshot::channel();
    let mut late_budget = fresh_budget();
    let mut late = Box::pin(c.classify(cli("g", &late), &mut late_budget, || async {
        answer.await.unwrap()
    }));
    assert!(poll!(&mut late).is_pending());
    for i in 0..4096 {
        q.scope = i.to_string();
        c.classify(cli("g", &q), &mut fresh_budget(), || async {
            Err(Failure::Transport)
        })
        .await;
        time.advance(SignedDuration::from_millis(1));
    }
    // A later bad answer renews the cause, not the cooldown.
    reply.send(Err(Failure::InvalidAnswer)).unwrap();
    assert_eq!(late.await.failure, Some(Failure::InvalidAnswer));
    let last = |scope: &str| c.failure(scope, &q.model).map(|p| p.failure);
    assert_eq!(last("0"), Some(Failure::InvalidAnswer));

    let mut next = q.clone();
    next.scope = "bad".into();
    c.classify(cli("g", &next), &mut fresh_budget(), || async {
        Err(Failure::InvalidAnswer)
    })
    .await;
    assert_eq!(last("bad"), None);
    assert_eq!(last("0"), Some(Failure::InvalidAnswer));

    next.scope = "next".into();
    c.classify(cli("g", &next), &mut fresh_budget(), || async {
        Err(Failure::Transport)
    })
    .await;
    assert_eq!(last("next"), Some(Failure::Transport));
    assert_eq!(last("0"), None);
    next.scope = "1".into();
    let kept = c
        .classify(cli("g", &next), &mut fresh_budget(), never)
        .await;
    assert_eq!(kept.failure, Some(Failure::Resting));
}
