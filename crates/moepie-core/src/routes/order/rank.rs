use super::{Seat, Strategy, Timestamp, USED_SHARE};
use std::{cmp::Ordering, collections::HashMap, ops::Range};

fn tier(s: &Seat) -> u8 {
    if s.used >= USED_SHARE {
        2
    } else if s.used >= 90. {
        1
    } else {
        0
    }
}

// Wallets of different owners or currencies are incomparable. Allocate slots
// in the original (or token) order, then reorder only within each currency.
fn wallets(seats: &[Seat], tokens: bool) -> Vec<usize> {
    let mut told: Vec<_> = seats
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let (currency, amount) = s.wallet.as_ref()?;
            Some((i, currency, *amount))
        })
        .collect();
    if tokens {
        told.sort_by(|a, b| seats[a.0].tokens.total_cmp(&seats[b.0].tokens));
    }
    let mut groups = HashMap::<_, Vec<_>>::new();
    for (pos, (i, currency, amount)) in told.into_iter().enumerate() {
        groups.entry(currency).or_default().push((pos, i, amount));
    }
    let mut places = vec![seats.len(); seats.len()];
    for mut entries in groups.into_values() {
        let slots: Vec<_> = entries.iter().map(|e| e.0).collect();
        entries.sort_by(|a, b| b.2.total_cmp(&a.2));
        for (slot, (_, i, _)) in slots.into_iter().zip(entries) {
            places[i] = slot;
        }
    }
    places
}

fn hour(t: Option<Timestamp>) -> i64 {
    t.map_or(i64::MAX, |t| t.as_second().div_euclid(3600))
}
fn windows(a: &Seat, b: &Seat) -> Ordering {
    let x = a.soon.get(a.unreached..).unwrap_or_default();
    let y = b.soon.get(b.unreached..).unwrap_or_default();
    for k in 0..x.len().max(y.len()) {
        let c = hour(x.get(k).copied().flatten()).cmp(&hour(y.get(k).copied().flatten()));
        if c != Ordering::Equal {
            return c;
        }
    }
    hour(a.lapse).cmp(&hour(b.lapse))
}

fn pace_bands(seats: &[Seat]) -> Vec<usize> {
    let mut eligible: Vec<_> = (0..seats.len())
        .filter(|&i| tier(&seats[i]) == 0 && !seats[i].learns)
        .collect();
    eligible.sort_by(|&i, &j| seats[j].pace.total_cmp(&seats[i].pace));
    let mut band = vec![0; seats.len()];
    let (mut n, mut top) = (0, 0.);
    for (k, i) in eligible.into_iter().enumerate() {
        if k == 0 || seats[i].pace < 0.9 * top {
            top = seats[i].pace;
            n += 1;
        }
        band[i] = n;
    }
    band
}

pub(super) fn allowances(strategy: Strategy, seats: &[Seat], ids: &mut [usize]) {
    let place = wallets(seats, strategy != Strategy::Smart);
    let bands = if strategy == Strategy::Pace {
        pace_bands(seats)
    } else {
        vec![]
    };
    ids.sort_by(|&i, &j| {
        let (a, b) = (&seats[i], &seats[j]);
        let (ta, tb) = (tier(a), tier(b));
        let tokens = || a.tokens.total_cmp(&b.tokens);
        let wallet = || place[i].cmp(&place[j]);
        if ta != tb {
            return ta.cmp(&tb);
        }
        if ta == 2 && a.credits != b.credits {
            return b.credits.cmp(&a.credits);
        }
        let used = a.used.total_cmp(&b.used);
        if strategy == Strategy::LeastUsed {
            return used.then_with(wallet).then_with(tokens);
        }
        if ta > 0 {
            return if strategy == Strategy::Pace {
                used.then_with(tokens)
            } else {
                used
            };
        }
        let learns = b.learns.cmp(&a.learns);
        if strategy == Strategy::Smart {
            learns.then_with(|| windows(a, b)).then_with(wallet)
        } else {
            learns
                .then_with(|| bands[i].cmp(&bands[j]))
                .then_with(wallet)
                .then_with(tokens)
        }
    });
}

fn cost(a: f64, b: f64) -> Ordering {
    let d = (a - b).abs();
    if d <= 1e-6 || d <= 1e-6 * a.max(b) {
        Ordering::Equal
    } else {
        a.total_cmp(&b)
    }
}
pub(super) fn cheapest(seats: &[Seat], ids: &mut [usize]) {
    ids.sort_by(|&i, &j| match (seats[i].price, seats[j].price) {
        (Some(a), Some(b)) => cost(a.input + a.output, b.input + b.output)
            .then_with(|| cost(a.cache_read, b.cache_read)),
        (a, b) => b.is_some().cmp(&a.is_some()),
    });
}

/// Return the positions eligible for the next cold probe.
pub(super) fn fastest(seats: &[Seat], ids: &mut [usize]) -> Range<usize> {
    let kind = |i: usize| {
        let s = &seats[i];
        if s.resting {
            2
        } else if tier(s) == 2 {
            3
        } else if s.speed.ttft_ms > 0. {
            0
        } else {
            1
        }
    };
    ids.sort_by_key(|&i| kind(i));
    let measured = ids.partition_point(|&i| kind(i) == 0);
    let awake = ids.partition_point(|&i| kind(i) < 2);
    let fast = &mut ids[..measured];
    let mut rates: Vec<_> = fast
        .iter()
        .map(|&i| seats[i].speed.tps)
        .filter(|&x| x > 0.)
        .collect();
    rates.sort_by(f64::total_cmp);
    let mid = rates.get(rates.len() / 2).copied().unwrap_or_default();
    let estimate = |i: usize| seats[i].speed.estimate_ms(mid);
    fast.sort_by(|&i, &j| estimate(i).total_cmp(&estimate(j)));
    // Each band is anchored at its fastest time, not the preceding sample.
    let mut start = 0;
    while start < fast.len() {
        let limit = estimate(fast[start]) * 1.1;
        let mut end = start + 1;
        while end < fast.len() && estimate(fast[end]) <= limit {
            end += 1;
        }
        fast[start..end].sort_unstable();
        start = end;
    }
    measured.max(1)..awake
}
