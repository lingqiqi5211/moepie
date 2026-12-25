use super::*;
use catalog::same_model;

pub(super) fn slug(name: &str, dots: bool) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c)
        } else if dots && c == '.' {
            if !s.ends_with('.') {
                s.push(c)
            }
        } else if !s.ends_with('-') {
            s.push('-')
        }
    }
    s.trim_matches(['.', '-']).into()
}
pub(super) fn auto_id(model: &str) -> String {
    format!("auto-{}", slug(&same_model(model), false))
}
impl Snapshot {
    pub(super) fn merge<'a>(&'a self, pid: &str, model: &'a str) -> &'a str {
        self.inputs
            .preferences
            .model_same_as
            .get(&format!("{pid}/{model}"))
            .filter(|s| !s.is_empty())
            .map_or(model, String::as_str)
    }
    pub(super) fn spelling(&self, g: &Group) -> String {
        if !g.id.starts_with("auto-") {
            return String::new();
        }
        let mut own = vec![];
        let mut alike = vec![];
        let mut spaced = false;
        for id in &g.members {
            if id.starts_with("group/") || pattern::pattern(id) {
                continue;
            }
            let Some((pid, m)) = self.member_effort(id).0.split_once('/') else {
                continue;
            };
            let v = self.merge(pid, m);
            if m.is_empty() || auto_id(v) != g.id {
                continue;
            }
            let leaf = v.trim().rsplit('/').next().unwrap_or_default();
            if self
                .inputs
                .preferences
                .model_same_as
                .get(&format!("{pid}/{m}"))
                .is_some_and(|s| !s.is_empty())
            {
                alike.push(leaf)
            } else {
                own.push(leaf)
            }
        }
        let db = &self.inputs.metadata;
        for leaf in own.iter().chain(&alike) {
            if let Some(s) = db.spelling(leaf)
                && !s.is_empty()
                && !s.contains(char::is_whitespace)
                && auto_id(s) == g.id
            {
                return s.into();
            }
        }
        let mut filter = |s: &&str| {
            if s.contains(char::is_whitespace) {
                spaced = true;
                false
            } else {
                true
            }
        };
        own.retain(&mut filter);
        alike.retain(&mut filter);
        own.iter()
            .find(|s| db.lists(s))
            .or_else(|| own.first())
            .or_else(|| alike.first())
            .map_or_else(
                || {
                    if spaced {
                        g.id[5..].into()
                    } else {
                        String::new()
                    }
                },
                |s| s.to_string(),
            )
    }
    pub fn canonical_ref(&self, id: &str) -> String {
        if self.providers.contains_key("auto") {
            return id.into();
        }
        let s = id.trim();
        let raw = s.strip_suffix("[1m]").unwrap_or(s);
        let Some(m) = raw.strip_prefix("auto/") else {
            return id.into();
        };
        let (m, level) = m
            .rsplit_once(':')
            .filter(|(base, l)| {
                !base.is_empty() && member::LEVELS.contains(&l.to_ascii_lowercase().as_str())
            })
            .map_or((m, String::new()), |(base, l)| {
                (base, format!(":{}", l.to_ascii_lowercase()))
            });
        let gid = auto_id(m);
        if gid == "auto-" {
            return id.into();
        }
        format!("group/{gid}{level}{}", &s[raw.len()..])
    }
    pub(super) fn group_id(&self, id: &str) -> Option<String> {
        let id = id.trim();
        self.canonical_ref(id.strip_suffix("[1m]").unwrap_or(id))
            .strip_prefix("group/")
            .map(str::to_owned)
    }
    pub fn public_ref(&self, id: &str) -> String {
        let canonical = self.canonical_ref(id);
        let s = canonical.trim();
        let raw = s.strip_suffix("[1m]").unwrap_or(s);
        let Some(gid) = raw.strip_prefix("group/") else {
            return id.into();
        };
        let base = gid.rsplit_once(':').map_or(gid, |(base, _)| base);
        if !self.providers.contains_key("auto")
            && let Some(g) = self.group(base)
            && !g.spelled.is_empty()
        {
            return format!(
                "auto/{}{}{}",
                g.spelled,
                &gid[base.len()..],
                &s[raw.len()..]
            );
        }
        id.into()
    }
    pub fn group_for(&self, id: &str) -> Option<String> {
        let s = id.trim();
        let s = s.strip_suffix("[1m]").unwrap_or(s);
        if s.is_empty() || s.contains('/') {
            return None;
        }
        let key = slug(&same_model(s), false);
        for gid in [s.to_lowercase(), key.clone(), format!("auto-{key}")] {
            if let Some(g) = self.group(&gid) {
                return Some(format!("group/{}", g.id));
            }
        }
        if key.is_empty() || self.inputs.catalog.resolve(s).is_some() {
            return None;
        }
        let mut hits = self.groups.iter().filter(|g| {
            !g.hidden
                && !g.name.trim().is_empty()
                && (g.name.trim().eq_ignore_ascii_case(s)
                    || slug(&same_model(&g.name), false) == key)
        });
        let g = hits.next()?;
        hits.next().is_none().then(|| format!("group/{}", g.id))
    }
    pub fn stand_in(&self, id: &str) -> Option<&str> {
        let gid = self.group_id(id)?;
        if !gid.starts_with("auto-") || self.group(&gid).is_some() {
            return None;
        }
        if !self.config.no_auto_groups
            && (self.config.auto_group_skip.is_empty()
                || self.config.groups.iter().any(|g| g.id == gid)
                || !self.all_auto.contains(&gid))
        {
            return None;
        }
        self.stand_ins.get(&gid).map(String::as_str)
    }
}
