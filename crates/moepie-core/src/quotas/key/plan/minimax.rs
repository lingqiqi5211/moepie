use super::{Card, Failure, Window, number, percent, rows, span_name, text, time};
use serde_json::Value;
use std::time::Duration;

const INTERVAL: Period = Period {
    start: "start_time",
    end: "end_time",
    left: "current_interval_remaining_percent",
    status: "current_interval_status",
    count: "current_interval_usage_count",
    total: "current_interval_total_count",
    weekly: false,
};
const WEEKLY: Period = Period {
    start: "weekly_start_time",
    end: "weekly_end_time",
    left: "current_weekly_remaining_percent",
    status: "current_weekly_status",
    count: "current_weekly_usage_count",
    total: "current_weekly_total_count",
    weekly: true,
};
struct Period {
    start: &'static str,
    end: &'static str,
    left: &'static str,
    status: &'static str,
    count: &'static str,
    total: &'static str,
    weekly: bool,
}

impl Period {
    fn window(&self, v: &Value, model: &str) -> Option<Window> {
        let status = v[self.status].as_u64().unwrap_or(0);
        let left = number(&v[self.left]);
        if status == 3 || left.is_none() && status != 2 {
            return None;
        }
        let used = if status == 2 { 100. } else { 100. - left? };
        let end = time(&v[self.end]);
        let span = time(&v[self.start])
            .zip(end)
            .filter(|(a, b)| b > a)
            .map(|(a, b)| Duration::from_secs((b.as_second() - a.as_second()) as u64))
            .unwrap_or_else(|| Duration::from_secs(if self.weekly { 604800 } else { 0 }));
        let mut w = Window {
            span,
            ..percent(
                if self.weekly { "7 days" } else { "Allowance" },
                used,
                0,
                end,
            )
        };
        if !self.weekly {
            w.name = span_name(span);
        }
        if let Some(((n, total), left)) =
            number(&v[self.count]).zip(number(&v[self.total])).zip(left)
            && total > 0.
            && n >= 0.
            && n <= total
        {
            let as_used = ((total - n) / total * 100. - left).abs();
            let as_left = (n / total * 100. - left).abs();
            if as_used.min(as_left) <= 1. {
                w.amount = if status == 2 {
                    total
                } else if as_used < as_left {
                    n
                } else {
                    total - n
                };
                w.limit = total;
                if model.eq_ignore_ascii_case("video") {
                    w.unit = "videos".into();
                }
            }
        }
        if !model.eq_ignore_ascii_case("general") {
            let mut chars = model.chars();
            w.name = format!(
                "{}{} · {}",
                chars.next()?.to_uppercase(),
                chars.as_str(),
                w.name
            );
            w.aside = true;
        }
        Some(w)
    }
}

pub(super) fn read(v: &Value) -> Result<Card, Failure> {
    if v["base_resp"]["status_code"].as_i64() != Some(0) {
        return Err(Failure::Unavailable);
    }
    let windows = rows(&v["model_remains"])
        .flat_map(|model| {
            let name = text(&model["model_name"]);
            [INTERVAL, WEEKLY]
                .map(|period| period.window(model, name))
                .into_iter()
                .flatten()
        })
        .collect();
    Ok(Card {
        windows,
        ..Card::default()
    })
}
