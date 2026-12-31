mod path;

use super::{Failure, money, number};
use crate::quotas::BalancePart;
use crate::quotas::key::valid_amount;
use serde_json::Value;

pub(super) fn parts(field: &str, body: &Value) -> Result<Vec<BalancePart>, Failure> {
    if field.len() > 4096 {
        return Err(Failure::Unavailable);
    }
    let mut known = false;
    let result = field
        .split(';')
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let (label, expr) = part.split_once(':').unwrap_or(("", part));
            let label = label.trim().to_owned();
            if let Some((text, percent)) = read(expr.trim(), body) {
                known = true;
                BalancePart {
                    label,
                    text,
                    percent,
                    ..Default::default()
                }
            } else {
                BalancePart {
                    label,
                    text: "—".into(),
                    error: "balance field unavailable".into(),
                    ..Default::default()
                }
            }
        })
        .collect();
    known.then_some(result).ok_or(Failure::Unavailable)
}

fn read(expr: &str, body: &Value) -> Option<(String, Option<f64>)> {
    let (sign, expr) = ["$", "¥", "€", "£"]
        .into_iter()
        .find_map(|sign| Some((sign, expr.strip_prefix(sign)?.trim())))
        .unwrap_or(("", expr));
    let percent = expr.ends_with('%');
    let expr = expr.trim_end_matches('%').trim();
    if expr.is_empty() {
        return None;
    }
    if !percent
        && let Some((values, false)) = path::read(expr, body)
        && let Some(raw) = values
            .first()
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && s.len() <= 256)
        && values.first().is_some_and(|v| number(v).is_none())
    {
        return Some((format!("{sign}{raw}"), None));
    }
    let mut p = Parser { text: expr, body };
    let result = p.expr(0, 0)?;
    let n = result.single()?;
    if !p.text.trim().is_empty() || !valid_amount(n) {
        return None;
    }
    if percent {
        let n = n * 100.;
        if !valid_amount(n) {
            return None;
        }
        let out = format!("{n:.1}");
        Some((
            format!("{sign}{}%", out.strip_suffix(".0").unwrap_or(&out)),
            Some(n),
        ))
    } else {
        Some((money(sign, n), None))
    }
}

enum Values<'a> {
    One(f64),
    Many {
        nums: Vec<f64>,
        fields: Option<Vec<&'a Value>>,
    },
}

impl Values<'_> {
    fn single(&self) -> Option<f64> {
        match self {
            Self::One(n) => Some(*n),
            Self::Many { .. } => None,
        }
    }
    fn operate(self, other: Self, op: u8) -> Option<Self> {
        let apply = |a, b| match op {
            b'+' => a + b,
            b'-' => a - b,
            b'*' => a * b,
            _ => a / b,
        };
        let nums = match (self, other) {
            (Self::One(a), Self::One(b)) => return Some(Self::One(apply(a, b))),
            (Self::One(a), Self::Many { nums, .. }) => {
                nums.into_iter().map(|b| apply(a, b)).collect()
            }
            (Self::Many { nums, .. }, Self::One(b)) => {
                nums.into_iter().map(|a| apply(a, b)).collect()
            }
            (Self::Many { nums: a, .. }, Self::Many { nums: b, .. }) => {
                if a.len() != b.len() {
                    return None;
                }
                a.into_iter().zip(b).map(|(a, b)| apply(a, b)).collect()
            }
        };
        Some(Self::Many { nums, fields: None })
    }
    fn aggregate(self, name: &str) -> Option<Self> {
        let nums = match self {
            Self::One(n) => vec![n],
            Self::Many {
                fields: Some(fields),
                ..
            } if name == "count" => {
                return Some(Self::One(
                    fields.iter().filter(|v| !v.is_null()).count() as f64
                ));
            }
            Self::Many { nums, .. } => nums,
        };
        let ns = nums.into_iter().filter(|v| v.is_finite());
        Some(Self::One(match name {
            "sum" => ns.sum(),
            "count" => ns.count() as f64,
            "min" => ns.reduce(f64::min)?,
            "max" => ns.reduce(f64::max)?,
            _ => return None,
        }))
    }
}

struct Parser<'a> {
    text: &'a str,
    body: &'a Value,
}

impl<'a> Parser<'a> {
    fn expr(&mut self, rank: u8, depth: u8) -> Option<Values<'a>> {
        if depth >= 32 {
            return None;
        }
        let mut left = self.atom(depth + 1)?;
        loop {
            self.text = self.text.trim_start();
            let Some(&op) = self.text.as_bytes().first() else {
                break;
            };
            let precedence = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                _ => 0,
            };
            if precedence <= rank {
                break;
            }
            self.text = &self.text[1..];
            left = left.operate(self.expr(precedence, depth + 1)?, op)?;
        }
        Some(left)
    }

    fn atom(&mut self, depth: u8) -> Option<Values<'a>> {
        self.text = self.text.trim_start();
        if let Some(rest) = self.text.strip_prefix('-') {
            if depth >= 32 {
                return None;
            }
            self.text = rest;
            return Values::One(0.).operate(self.atom(depth + 1)?, b'-');
        }
        if let Some(rest) = self.text.strip_prefix('(') {
            self.text = rest;
            return self.bracket(depth);
        }
        let token = path::token(self.text)?;
        self.text = &self.text[token.len()..];
        if matches!(token, "sum" | "count" | "min" | "max")
            && let Some(rest) = self.text.strip_prefix('(')
        {
            self.text = rest;
            return self.bracket(depth)?.aggregate(token);
        }
        if let Ok(n) = token.parse() {
            return valid_amount(n).then_some(Values::One(n));
        }
        let (fields, many) = path::read(token, self.body)?;
        if !many {
            return Some(Values::One(number(fields.first()?)?));
        }
        let nums = fields
            .iter()
            .map(|v| number(v).unwrap_or(f64::NAN))
            .collect();
        Some(Values::Many {
            nums,
            fields: Some(fields),
        })
    }

    fn bracket(&mut self, depth: u8) -> Option<Values<'a>> {
        let out = self.expr(0, depth)?;
        self.text = self.text.trim_start().strip_prefix(')')?;
        Some(out)
    }
}
