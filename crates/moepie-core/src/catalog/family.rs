use std::{borrow::Cow, collections::HashMap, sync::LazyLock};

use regex_lite::Regex;
use serde::Serialize;

use super::Model;

/// The equivalence key differs from a family. A pinned OpenAI date, a size
/// and a `:variant` are significant. An Ark or Anthropic date is not.
pub fn same_model(id: &str) -> Cow<'_, str> {
    let id = id
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_matches('-');
    let gap = |c: char| {
        matches!(
            c,
            '-' | '_' | '\t' | '\n' | '\r' | '\x0c' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
    };
    let mut key = if id.contains("--") || id.chars().any(|c| c != '-' && gap(c)) {
        Cow::Owned(
            id.split(gap)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-")
                .to_lowercase(),
        )
    } else if id.chars().any(char::is_uppercase) {
        Cow::Owned(id.to_lowercase())
    } else {
        Cow::Borrowed(id)
    };
    let mut start = 0;
    while let Some(i) = key.as_bytes()[start..]
        .windows(3)
        .position(|w| matches!(w[1], b'.' | b'p') && w[0].is_ascii_digit() && w[2].is_ascii_digit())
    {
        let pos = start + i + 1;
        key.to_mut().replace_range(pos..=pos, "-");
        start = pos + 1;
    }
    if let Some((prefix, date)) = key.rsplit_once(['-', '@'])
        && !prefix.is_empty()
        && snapshot_date(date)
    {
        let len = prefix.len();
        match &mut key {
            Cow::Borrowed(s) => *s = &s[..len],
            Cow::Owned(s) => s.truncate(len),
        }
    }
    key
}

fn snapshot_date(s: &str) -> bool {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match s.len() {
        8 => s.starts_with("20"),
        6 => {
            ("23"..="39").contains(&&s[..2])
                && ("01"..="12").contains(&&s[2..4])
                && ("01"..="31").contains(&&s[4..])
        }
        _ => false,
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Family {
    pub name: String,
    pub version: Vec<i64>,
    pub snapshot: String,
    pub preview: bool,
}

static SEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-_/:@\[\]\s]+").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(?:\.\d+)*$").unwrap());
static SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-z](?:[a-z.]*[a-z])?)(\d+(?:\.\d+)*)$").unwrap());
static PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+(?:\.\d+)*)([a-z]+)$").unwrap());
static SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[a-z]?\d+(?:\.\d+)?|\d+x\d+(?:\.\d+)?)[bmkte]$").unwrap());

/// Preserve separators between retained words, including the provider prefix.
pub fn family_of(id: &str) -> Family {
    let id = id.trim().to_lowercase();
    let mut words = Vec::new();
    let (mut start, mut sep) = (0, "");
    for m in SEP.find_iter(&id) {
        words.push((sep, &id[start..m.start()]));
        start = m.end();
        sep = m.as_str();
    }
    words.push((sep, &id[start..]));
    let mut f = Family::default();
    let mut after_date = false;
    for (i, &(sep, w)) in words.iter().enumerate() {
        let before_year = || {
            words.get(i + 1).is_some_and(|&(_, s)| {
                s.len() == 4
                    && (s.starts_with("19") || s.starts_with("20"))
                    && s.bytes().all(|b| b.is_ascii_digit())
            })
        };
        after_date = w.bytes().all(|b| b.is_ascii_digit())
            && (w.len() >= 4
                || w.len() >= 2 && w.starts_with('0')
                || w.len() == 2 && (after_date || before_year()));
        if after_date {
            if !f.snapshot.is_empty() {
                f.snapshot.push('-');
            }
            f.snapshot.push_str(w);
            continue;
        }
        let mut version = |n: &str| {
            f.version
                .extend(n.split('.').map(|s| s.parse::<i64>().unwrap_or_default()))
        };
        let kept = match w {
            "" | "latest" => continue,
            "preview" | "exp" | "experimental" | "beta" | "alpha" => {
                f.preview = true;
                continue;
            }
            _ if NUMBER.is_match(w) => {
                version(w);
                continue;
            }
            _ if SIZE.is_match(w) => w,
            _ => {
                if let Some((_, [word, n])) = SUFFIX.captures(w).map(|c| c.extract()) {
                    version(n);
                    if word == "v" {
                        continue;
                    }
                    word
                } else if let Some((_, [n, word])) = PREFIX.captures(w).map(|c| c.extract()) {
                    version(n);
                    word
                } else {
                    w
                }
            }
        };
        if !f.name.is_empty() {
            f.name.push_str(sep);
        }
        f.name.push_str(kept);
    }
    if f.name.is_empty() {
        f.name = id;
    }
    f
}

/// Select in vendor order, retaining the first listing on an exact tie.
pub fn best_in_family(models: &[Model]) -> Vec<&Model> {
    let families: Vec<_> = models.iter().map(|m| family_of(&m.id)).collect();
    let rank = |i: usize| {
        let f = &families[i];
        (
            &f.version,
            !f.preview,
            f.snapshot.is_empty(),
            &models[i].released,
            &f.snapshot,
        )
    };
    let mut winners = HashMap::new();
    for (i, f) in families.iter().enumerate() {
        let j = winners.entry(&f.name).or_insert(i);
        if rank(i) > rank(*j) {
            *j = i;
        }
    }
    models
        .iter()
        .enumerate()
        .filter_map(|(i, m)| (winners[&families[i].name] == i).then_some(m))
        .collect()
}
