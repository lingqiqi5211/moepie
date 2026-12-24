//! Facts that can be borrowed across hosts. A price never participates in a vote.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use super::{Metadata, Model, metadata::Record, same_model};

pub(super) fn bare(id: &str) -> String {
    id.rsplit('/').next().unwrap_or_default().to_lowercase()
}

#[derive(Default)]
struct Votes<'a> {
    count: usize,
    name: HashMap<&'a str, usize>,
    date: HashMap<&'a str, usize>,
    context: HashMap<u32, usize>,
    output: HashMap<u32, usize>,
    efforts: HashMap<&'a [String], HashSet<&'a str>>,
    images: i32,
    thinks: i32,
}

fn winner<K: Hash + Eq + Ord>(by: HashMap<K, usize>, tie: impl Fn(&K) -> usize) -> Option<K> {
    by.into_iter()
        .min_by(|(a, n), (b, m)| m.cmp(n).then_with(|| tie(a).cmp(&tie(b))).then(a.cmp(b)))
        .map(|(k, _)| k)
}

#[derive(Default)]
pub(super) struct Facts {
    name: String,
    date: String,
    context: u32,
    output: u32,
    efforts: Vec<String>,
    images: bool,
    thinks: bool,
}
impl<'a> Votes<'a> {
    fn add(&mut self, who: &str, own: &str, by: &'a str, x: &'a Record) {
        self.count += 1;
        if !x.name.is_empty() && x.name != own && x.name != who {
            *self.name.entry(&x.name).or_default() += 1;
        }
        if !x.release_date.is_empty() {
            *self.date.entry(&x.release_date).or_default() += 1;
        }
        if x.context() > 0 {
            *self.context.entry(x.context()).or_default() += 1;
        }
        if x.output() > 0 {
            *self.output.entry(x.output()).or_default() += 1;
        }
        if !x.efforts().is_empty() {
            self.efforts.entry(x.efforts()).or_default().insert(by);
        }
        self.images += if x.images() { 1 } else { -1 };
        self.thinks += if x.reasoning || !x.efforts().is_empty() {
            1
        } else {
            -1
        };
    }
    fn finish(self) -> Facts {
        let efforts = self
            .efforts
            .into_iter()
            .map(|(levels, providers)| (levels, providers.len()))
            .collect();
        Facts {
            name: winner(self.name, |s| s.len()).unwrap_or_default().into(),
            date: winner(self.date, |_| 0).unwrap_or_default().into(),
            context: winner(self.context, |_| 0).unwrap_or_default(),
            output: winner(self.output, |_| 0).unwrap_or_default(),
            efforts: winner(efforts, |e| e.len()).unwrap_or_default().to_vec(),
            images: self.images > 0,
            thinks: self.thinks > 0,
        }
    }
}

impl Metadata {
    pub(super) fn index(&mut self, mut labs: BTreeMap<String, Record>) {
        let mut all = HashMap::<String, Votes>::new();
        for (pid, p) in &self.vendors {
            for (key, m) in &p.models {
                let b = bare(key);
                self.listed.insert(b.clone());
                if m.canonical.contains('/') {
                    self.canonical.insert(bare(&m.canonical));
                }
                if !matches!(b.as_str(), "auto" | "default" | "free") {
                    all.entry(b.clone()).or_default().add(&b, key, pid, m);
                }
            }
        }
        for (pid, p) in &self.vendors {
            for (key, m) in &p.models {
                if !m.canonical.contains('/') {
                    continue;
                }
                let b = bare(&m.canonical);
                if !self.listed.contains(&b) && !matches!(b.as_str(), "auto" | "default" | "free") {
                    all.entry(b.clone()).or_default().add(&b, key, pid, m);
                }
            }
        }
        labs.retain(|id, m| {
            let b = bare(id);
            if m.id.is_empty() {
                m.id.clone_from(id);
            }
            !self.listed.contains(&b) && !self.canonical.contains(&b)
        });
        for (id, m) in &labs {
            let b = bare(id);
            if !matches!(b.as_str(), "auto" | "default" | "free") {
                all.entry(b.clone()).or_default().add(&b, &b, id, m);
            }
        }
        for (b, v) in &all {
            let name = self
                .spelling
                .entry(same_model(b).into_owned())
                .or_insert_with(|| b.clone());
            let count = all[name].count;
            if v.count > count || v.count == count && b < name {
                name.clone_from(b);
            }
        }
        self.facts = all.into_iter().map(|(id, v)| (id, v.finish())).collect();
        for (id, m) in labs {
            let b = bare(&id);
            self.listed.insert(b.clone());
            self.labs.entry(b).or_insert(m);
        }
        self.lab_efforts();
    }
    fn lab_efforts(&mut self) {
        if self.labs.is_empty() {
            return;
        }
        let mut by_family: HashMap<&str, Vec<(&str, String)>> = HashMap::new();
        for v in self.vendors.values() {
            for (id, m) in &v.models {
                if !m.family.is_empty() {
                    by_family
                        .entry(&m.family)
                        .or_default()
                        .push((&m.release_date, bare(id)));
                }
            }
        }
        for (id, m) in &self.labs {
            if !self
                .facts
                .get(id)
                .is_some_and(|f| f.thinks && f.efforts.is_empty())
            {
                continue;
            }
            let best = by_family
                .get(m.family.as_str())
                .into_iter()
                .flatten()
                .filter(|(date, key)| {
                    (m.release_date.is_empty() || *date <= m.release_date.as_str())
                        && self
                            .facts
                            .get(key)
                            .is_some_and(|f| f.thinks && !f.efforts.is_empty())
                })
                .max();
            if let Some((_, key)) = best {
                let levels = self.facts[key].efforts.clone();
                if let Some(f) = self.facts.get_mut(id) {
                    f.efforts = levels;
                }
            }
        }
    }
    pub fn spelling(&self, id: &str) -> Option<&str> {
        self.spelling
            .get(same_model(id).as_ref())
            .map(String::as_str)
    }
    pub fn name(&self, id: &str) -> String {
        let b = bare(id);
        let name = |s: &str| self.facts.get(s).map(|f| &f.name).filter(|n| !n.is_empty());
        if let Some(n) = found(&b, name) {
            return n.clone();
        }
        if let Some((r, w)) = self.renamed(&b, false)
            && let Some(n) = found(r, name)
        {
            if w > 0
                && let Some(i) = id.rfind('[')
            {
                return format!("{n} {}", &id[i..]);
            }
            return n.clone();
        }
        String::new()
    }
    pub fn context(&self, id: &str) -> u32 {
        self.lookup(id, |f| (f.context > 0).then_some(f.context), Some(|n| n))
            .unwrap_or_default()
    }
    pub fn output(&self, id: &str) -> u32 {
        self.lookup(id, |f| (f.output > 0).then_some(f.output), None)
            .unwrap_or_default()
    }
    pub fn sees_images(&self, id: &str) -> bool {
        self.lookup(id, |f| f.images.then_some(()), None).is_some()
    }
    pub fn thinks(&self, id: &str) -> bool {
        self.lookup(id, |f| f.thinks.then_some(()), None).is_some()
    }
    pub fn efforts(&self, id: &str) -> &[String] {
        self.lookup(
            id,
            |f| (!f.efforts.is_empty()).then_some(f.efforts.as_slice()),
            None,
        )
        .unwrap_or_default()
    }
    pub fn released(&self, id: &str) -> &str {
        self.lookup(
            id,
            |f| (!f.date.is_empty()).then_some(f.date.as_str()),
            None,
        )
        .unwrap_or_default()
    }
    pub fn describe(&self, id: &str, name: &str) -> Model {
        let mut m = Model {
            id: id.into(),
            name: name.trim().into(),
            context: self.context(id),
            output: self.output(id),
            efforts: self.efforts(id).to_vec(),
            images: self.sees_images(id),
            ..Model::default()
        };
        if m.name.is_empty() || m.name == id {
            m.name = self.name(id);
            if m.name.is_empty() {
                m.name = id.into();
            }
        }
        m.reasoning = self.thinks(id) || !m.efforts.is_empty();
        if let Some(x) = self.search(id, |s| self.labs.get(s), None) {
            (m.inputs, m.outputs) = x.modalities();
            m.image_input = m.inputs.as_ref().map(|v| v.iter().any(|k| k == "image"));
            m.released = x.release_date.clone();
            m.temperature = x.temperature;
        }
        m
    }
    fn lookup<'a, T>(
        &'a self,
        id: &str,
        field: impl Fn(&'a Facts) -> Option<T>,
        mark: Option<fn(u32) -> T>,
    ) -> Option<T> {
        self.search(id, |s| self.facts.get(s).and_then(&field), mark)
    }
    fn search<T>(
        &self,
        id: &str,
        get: impl Fn(&str) -> Option<T>,
        mark: Option<fn(u32) -> T>,
    ) -> Option<T> {
        let key = bare(id);
        self.search_key(&key, &get, mark, true)
    }
    fn search_key<T>(
        &self,
        mut b: &str,
        get: &impl Fn(&str) -> Option<T>,
        mark: Option<fn(u32) -> T>,
        user: bool,
    ) -> Option<T> {
        for _ in 0..32 {
            if let Some(v) = found(b, get) {
                return Some(v);
            }
            if user
                && let Some(s) = self.equivalents.get(b)
                && s != b
                && let Some(v) = self.search_key(s, get, mark, false)
            {
                return Some(v);
            }
            if let Some((r, w)) = self.renamed(b, true) {
                if let Some(mark) = mark
                    && w > 0
                {
                    return Some(mark(w));
                }
                if let Some(v) = found(r, get) {
                    return Some(v);
                }
            }
            if let Some(n) = self.spelling(b).filter(|n| *n != b) {
                return found(n, get);
            }
            b = untagged(b)?;
        }
        None
    }
    pub(super) fn known(&self, b: &str) -> bool {
        self.canonical.contains(b) || found(b, |s| self.listed.get(s)).is_some()
    }
    pub(super) fn renamed<'a>(&self, b: &'a str, channels: bool) -> Option<(&'a str, u32)> {
        if self.known(b) {
            return None;
        }
        let (r, w) = unmarked(b);
        if r != b && self.known(r) {
            return Some((r, w));
        }
        let (pre, rest) = r.split_once('-')?;
        if (pre == "claude"
            || channels
                && (2..=24).contains(&pre.len())
                && pre.bytes().all(|b| b.is_ascii_lowercase()))
            && rest.bytes().any(|c| c.is_ascii_digit())
            && self.known(rest)
        {
            return Some((rest, w));
        }
        None
    }
}

pub(super) fn unprofiled(b: &str) -> &str {
    if let Some((geo, id)) = b.split_once('.')
        && matches!(
            geo,
            "global" | "us" | "us-gov" | "eu" | "apac" | "jp" | "au" | "ca" | "in"
        )
        && id.contains('.')
    {
        return id;
    }
    b
}
fn found<T>(mut id: &str, get: impl Fn(&str) -> Option<T>) -> Option<T> {
    loop {
        if let Some(v) = get(id) {
            return Some(v);
        }
        let rest = unprofiled(id);
        if rest == id {
            break;
        }
        id = rest;
    }
    if id.ends_with(')')
        && let Some((base, _)) = id.split_once('(')
        && !base.is_empty()
    {
        if let Some(v) = get(base) {
            return Some(v);
        }
        id = base;
    }
    id.split_once(':')
        .filter(|(base, _)| !base.is_empty())
        .and_then(|(base, _)| get(base))
}
pub(super) fn unmarked(b: &str) -> (&str, u32) {
    if let Some((r, mark)) = b.strip_suffix(']').and_then(|s| s.rsplit_once('['))
        && !r.is_empty()
        && let Some((num, unit)) = mark
            .strip_suffix('k')
            .map(|n| (n, 1000.0))
            .or_else(|| mark.strip_suffix('m').map(|n| (n, 1e6)))
        && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && let Ok(x) = num.parse::<f64>()
        && x > 0.0
    {
        return (r, (x * unit) as u32);
    }
    (b, 0)
}
pub(super) fn untagged(b: &str) -> Option<&str> {
    let mut t = b.trim();
    if unmarked(t).0 != t {
        return None;
    }
    for (open, close) in [
        ('(', ')'),
        ('[', ']'),
        ('（', '）'),
        ('【', '】'),
        ('「', '」'),
    ] {
        if t.ends_with(close)
            && let Some((base, _)) = t.rsplit_once(open)
            && !base.is_empty()
            && (open != '[' || base.ends_with(' '))
        {
            t = base.trim();
            break;
        }
        if t.starts_with(open)
            && let Some((_, rest)) = t.split_once(close)
            && !rest.is_empty()
        {
            t = rest.trim();
            break;
        }
    }
    t = t.trim_matches([' ', '-', '_', '·', '.']);
    (b != t && t.chars().any(char::is_alphabetic)).then_some(t)
}
