use std::{collections::BTreeMap, time::Duration};

use super::{
    Call,
    spend::{HOLDS_FLOOR, Stretch, price, stretches},
};
use crate::{clock::Timestamp, quotas::Point};

const LAG: Duration = Duration::from_secs(10 * 60);
const CALL_GAP: Duration = Duration::from_secs(2 * 60);
const ROLL_TOLERANCE: Duration = Duration::from_secs(5 * 60);
const ALONE_SPELL: Duration = Duration::from_secs(30 * 60);
const MIN_AWAY: f64 = 3.0;
const MIN_AWAY_SHARE: f64 = 0.05;
const BLOCK_FALL: f64 = 4.0;
const ALONE_FALL: f64 = 5.0;
const CLEAN_BLOCKS: usize = 3;
const CLEAN_FALL: f64 = 12.0;
const CLEAN_BAND: f64 = 0.7;
const MODEL_SHARE: f64 = 0.8;
const SHARED_WITH_AWAY: f64 = 0.85;
const SHARED_WITHOUT_AWAY: f64 = 0.6;
const MINOR_SHARE: f64 = 0.2;

#[derive(Clone, Copy, Default)]
struct Usage {
    fell: f64,
    weight: f64,
    spell: Duration,
}

impl Usage {
    fn add(&mut self, other: Self) {
        self.fell += other.fell;
        self.weight += other.weight;
        self.spell += other.spell;
    }

    fn ratio(self) -> f64 {
        self.weight / self.fell
    }
}

fn sum_usage(items: impl IntoIterator<Item = Usage>) -> Usage {
    items.into_iter().fold(Usage::default(), |mut sum, item| {
        sum.add(item);
        sum
    })
}

#[derive(Default)]
struct Block<'a> {
    usage: Usage,
    models: BTreeMap<&'a str, f64>,
}

impl<'a> Block<'a> {
    fn add(&mut self, other: Self) {
        self.usage.add(other.usage);
        for (model, weight) in other.models {
            *self.models.entry(model).or_default() += weight;
        }
    }

    fn model(&self) -> &'a str {
        self.models
            .iter()
            .find_map(|(&model, &weight)| {
                (weight >= MODEL_SHARE * self.usage.weight).then_some(model)
            })
            .unwrap_or_default()
    }
}

// Full-window samples use the caller's normalized readings and start point.
// Delta samples use the kept readings of the measured interval.
pub(super) fn deduction(points: &[Point], calls: &[Call], used: f64) -> Option<(f64, bool)> {
    if points.len() < 2 || rolls(points) {
        return Some((0.0, false));
    }

    let priced = calls.iter().all(|call| price(call).is_some());
    let weigh: fn(&Call) -> f64 = if priced {
        |call| call.cost.unwrap_or_default()
    } else {
        |call| call.tokens as f64
    };

    let (blocks, away) = use_blocks(stretches(points, calls), weigh, BLOCK_FALL, Duration::ZERO);
    let mine = sum_usage(blocks.iter().map(|block| block.usage));
    let total = mine.fell + away.fell;
    if away.fell < MIN_AWAY.max(MIN_AWAY_SHARE * total) {
        if !priced {
            return Some((0.0, false));
        }
        let (long, _) = use_blocks(stretches(points, calls), weigh, ALONE_FALL, ALONE_SPELL);
        let own = own_part(&long, false);
        if own > 0.0 && own < SHARED_WITHOUT_AWAY {
            return finish(used, mine.fell * own, mine.fell * (1.0 - own), true);
        }
        return Some((0.0, false));
    }

    let beside = away.fell * mine.spell.as_nanos() as f64
        / away.spell.max(Duration::from_secs(60)).as_nanos() as f64;
    let minor = away.fell + beside <= MINOR_SHARE * total;
    let own = own_part(&blocks, true);
    if own == 0.0 && !minor {
        return None;
    }
    let shared = own > 0.0 && own < SHARED_WITH_AWAY;
    let left = if shared { mine.fell * own } else { mine.fell };
    finish(used, left, total - left, shared || !minor)
}

fn finish(used: f64, left: f64, outside: f64, low: bool) -> Option<(f64, bool)> {
    let rounded = (outside * 10.0).round() / 10.0;
    if left < HOLDS_FLOOR || outside > 0.0 && used - rounded < HOLDS_FLOOR {
        return None;
    }
    Some((rounded, low))
}

fn rolls(points: &[Point]) -> bool {
    points
        .first()
        .and_then(|point| point.resets_at)
        .zip(points.last().and_then(|point| point.resets_at))
        .is_some_and(|(first, last)| last.duration_since(first).unsigned_abs() > ROLL_TOLERANCE)
}

fn use_blocks<'a>(
    spans: impl Iterator<Item = Stretch<'a>>,
    weigh: fn(&Call) -> f64,
    least: f64,
    long: Duration,
) -> (Vec<Block<'a>>, Usage) {
    let mut blocks = Vec::new();
    let mut away = Usage::default();
    let mut busy: Option<Timestamp> = None;
    let mut open = None;
    for stretch in spans {
        let duration = stretch.duration();
        if stretch.calls.is_empty()
            && busy.is_none_or(|end| end.checked_add(LAG).is_ok_and(|until| stretch.from > until))
        {
            away.fell += stretch.fell;
            away.spell += duration;
            continue;
        }

        let block = stretch_block(&stretch, &mut busy, weigh);
        let rest = duration.saturating_sub(block.usage.spell);
        if rest > LAG {
            away.spell += rest;
        }
        let current = open.get_or_insert_with(Block::default);
        current.add(block);
        if current.usage.fell >= least && current.usage.spell >= long {
            blocks.extend(open.take());
        }
    }

    if let Some(tail) = open {
        if tail.usage.fell < least
            && let Some(last) = blocks.last_mut()
        {
            last.add(tail);
        } else {
            blocks.push(tail);
        }
    }
    (blocks, away)
}

fn stretch_block<'a>(
    stretch: &Stretch<'a>,
    busy: &mut Option<Timestamp>,
    weigh: fn(&Call) -> f64,
) -> Block<'a> {
    let mut block = Block::default();
    block.usage.fell = stretch.fell;
    let mut cursor = stretch.from;
    for call in stretch.calls {
        let weight = weigh(call);
        block.usage.weight += weight;
        *block.models.entry(call.model.as_str()).or_default() += weight;

        let end = call.at.checked_add(call.elapsed).unwrap_or(Timestamp::MAX);
        *busy = Some(busy.map_or(end, |previous| previous.max(end)));
        cursor = cursor.max(call.at);
        let until = end
            .checked_add(CALL_GAP)
            .unwrap_or(Timestamp::MAX)
            .min(stretch.to);
        if until > cursor {
            block.usage.spell += until.duration_since(cursor).unsigned_abs();
            cursor = until;
        }
    }
    if stretch.fell != 0.0 {
        block.usage.spell = stretch.duration();
    }
    block
}

fn own_part(blocks: &[Block<'_>], mixed: bool) -> f64 {
    let mut groups: BTreeMap<&str, Vec<Usage>> = BTreeMap::new();
    let mut total_weight = 0.0;
    for block in blocks {
        groups.entry(block.model()).or_default().push(block.usage);
        total_weight += block.usage.weight;
    }

    let mut own = 0.0;
    let mut covered = Usage::default();
    for (model, group) in groups {
        if model.is_empty() && !mixed {
            continue;
        }
        let edge = upper_edge(&group);
        if edge == 0.0 {
            continue;
        }
        let sum = sum_usage(group);
        own += sum.weight / edge;
        covered.add(sum);
    }
    if covered.fell <= 0.0 || covered.weight < total_weight / 2.0 {
        return 0.0;
    }
    own / covered.fell
}

fn upper_edge(group: &[Usage]) -> f64 {
    let mut eligible: Vec<_> = group
        .iter()
        .copied()
        .filter(|usage| usage.fell > 0.0 && usage.weight > 0.0)
        .collect();
    if eligible.len() < CLEAN_BLOCKS {
        return 0.0;
    }
    eligible.sort_by(|a, b| b.ratio().total_cmp(&a.ratio()));

    let top = sum_usage(eligible[..CLEAN_BLOCKS].iter().copied()).ratio();
    let count = eligible.partition_point(|usage| usage.ratio() >= CLEAN_BAND * top);
    let edge = sum_usage(eligible[..count].iter().copied());
    if count < CLEAN_BLOCKS || edge.fell < CLEAN_FALL {
        return 0.0;
    }
    edge.ratio()
}
