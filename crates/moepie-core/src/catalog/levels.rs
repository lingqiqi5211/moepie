//! Provider-local reasoning levels take precedence even when the provider
//! explicitly offers no levels. Budget-only records may borrow from a maker.
use super::{
    Metadata,
    facts::{bare, unprofiled},
    metadata::Vendor,
    same_model,
};
use crate::providers::{PresetKind, presets};
use std::{collections::HashMap, sync::LazyLock};

pub(super) fn catalogs(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for s in raw.split([',', ' ']).map(|s| s.trim().to_lowercase()) {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}
pub(super) static MAKERS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut out = Vec::new();
    for p in &presets().presets {
        if p.kind != PresetKind::Vendor || p.hosts {
            continue;
        }
        for id in catalogs(p.catalog.as_deref().unwrap_or_default()) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
});

fn shape(id: &str) -> Option<String> {
    let mut named = false;
    let mut version = false;
    let parts: Vec<_> = id
        .split('-')
        .map(|s| {
            let v = s.strip_prefix('v').unwrap_or(s);
            if !v.is_empty()
                && !v.starts_with('.')
                && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            {
                version = true;
                "#"
            } else {
                named = true;
                s
            }
        })
        .collect();
    (named && version).then(|| parts.join("-"))
}

#[derive(Default)]
pub(super) struct Levels {
    bare: HashMap<String, Vec<String>>,
    same: HashMap<String, Vec<String>>,
    kin: HashMap<String, Vec<String>>,
}
impl Vendor {
    fn level_index(&self) -> &Levels {
        self.levels.get_or_init(|| {
            let mut ix = Levels::default();
            for (key, m) in &self.models {
                let b = bare(key);
                ix.same
                    .entry(same_model(&b).into_owned())
                    .or_default()
                    .push(key.clone());
                if (m.reasoning || !m.efforts().is_empty())
                    && !m.budgeted()
                    && let Some(k) = shape(&b)
                {
                    ix.kin.entry(k).or_default().push(key.clone());
                }
                ix.bare.entry(b).or_default().push(key.clone());
            }
            ix
        })
    }
}
impl Metadata {
    pub fn listed_levels(
        &self,
        providers: &[String],
        id: &str,
        borrowed: bool,
    ) -> Option<Vec<String>> {
        let b = bare(id);
        let id = unprofiled(self.renamed(&b, true).map_or(b.as_str(), |x| x.0));
        let same = same_model(id);
        for (i, want) in [
            id,
            id.split('(').next().unwrap_or(id),
            id.split(':').next().unwrap_or(id),
            &same,
        ]
        .into_iter()
        .enumerate()
        {
            if i == 3 && !self.spelling.contains_key(want) {
                break;
            }
            if (i == 1 || i == 2) && want == id {
                continue;
            }
            for pid in providers {
                let Some(p) = self.vendors.get(pid) else {
                    continue;
                };
                let index = p.level_index();
                let list = if i == 3 { &index.same } else { &index.bare };
                for key in list.get(want).into_iter().flatten() {
                    let m = &p.models[key];
                    let levels = p.levels(m, if borrowed { "" } else { pid });
                    if !levels.is_empty() || !m.budgeted() {
                        return Some(levels);
                    }
                }
            }
        }
        None
    }
    fn kin(&self, id: &str) -> Option<Vec<String>> {
        let shape = shape(&bare(id))?;
        let mut best = None;
        for pid in MAKERS.iter() {
            let Some(p) = self.vendors.get(pid) else {
                continue;
            };
            for key in p.level_index().kin.get(&shape).into_iter().flatten() {
                let m = &p.models[key];
                if best.as_ref().is_none_or(|(day, from, _)| {
                    &m.release_date > *day || &m.release_date == *day && *from == pid
                }) {
                    best = Some((&m.release_date, pid, p.levels(m, "")));
                }
            }
        }
        best.map(|(_, _, v)| v)
    }
    pub fn borrowed_levels(&self, mut id: &str) -> Vec<String> {
        for _ in 0..32 {
            if let Some(e) = self.listed_levels(&MAKERS, id, true) {
                return e;
            }
            let e = self.efforts(id);
            if !e.is_empty() {
                return e.to_vec();
            }
            if let Some(e) = self.kin(id) {
                return e;
            }
            let Some((base, suffix)) = id.rsplit_once('-') else {
                break;
            };
            if base.is_empty()
                || !matches!(
                    suffix.to_ascii_lowercase().as_str(),
                    "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "thinking" | "fast"
                )
            {
                break;
            }
            id = base;
        }
        Vec::new()
    }
}

pub(super) const LEVELS: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
fn rank(s: &str) -> Option<usize> {
    let name = match s.to_ascii_lowercase().as_str() {
        "light" => "low",
        "extra_high" => "xhigh",
        _ => s,
    };
    LEVELS.iter().position(|&v| v == name)
}
pub fn nearest_effort<'a>(want: &'a str, levels: &'a [String]) -> &'a str {
    let Some(at) = rank(want) else { return want };
    if levels.iter().any(|s| s == want) {
        return want;
    }
    levels
        .iter()
        .filter(|s| s.as_str() != "none")
        .filter_map(|v| Some((rank(v)?, v)))
        .min_by_key(|(n, _)| (n.abs_diff(at), *n < at))
        .map_or(want, |(_, s)| s)
}
