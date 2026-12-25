use super::*;
use crate::providers::ProviderSettings;
use url::Url;

pub(super) const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub(super) fn levels(values: &[String]) -> Vec<String> {
    LEVELS
        .iter()
        .filter(|s| values.iter().any(|v| v == **s))
        .map(|s| s.to_string())
        .collect()
}
pub(super) fn suffix(id: &str, s: &str) -> String {
    if s.is_empty() {
        id.into()
    } else {
        format!("{id}:{s}")
    }
}
pub(super) fn openai(model: &str) -> bool {
    model.starts_with("gpt-")
        || model
            .strip_prefix('o')
            .is_some_and(|v| v.as_bytes().first().is_some_and(u8::is_ascii_digit))
}
pub(super) fn host(endpoint: &Option<String>) -> String {
    endpoint
        .as_ref()
        .and_then(|s| Url::parse(s).ok())
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}
pub(super) fn bedrock(p: &ProviderSettings) -> bool {
    let ep = &p.endpoints;
    let first = [&ep.chat, &ep.responses, &ep.anthropic, &ep.gemini]
        .into_iter()
        .find(|v| v.is_some())
        .map(host)
        .unwrap_or_default();
    matches!(p.preset.as_deref(), Some("bedrock" | "bedrock-mantle"))
        || first.starts_with("bedrock-runtime.") && first.ends_with(".amazonaws.com")
        || first.starts_with("bedrock-mantle.") && first.ends_with(".api.aws")
}
fn fast_api(p: &ProviderSettings, model: &str) -> bool {
    let ep = &p.endpoints;
    if bedrock(p) {
        return false;
    }
    let official = host(&ep.responses) == "api.openai.com";
    if official && openai(model) {
        return true;
    }
    if host(&ep.anthropic) == "api.anthropic.com" {
        let m = model.to_ascii_lowercase();
        let slug = m
            .rsplit_once('-')
            .filter(|(_, d)| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
            .map_or(m.as_str(), |(s, _)| s);
        if matches!(
            slug,
            "claude-opus-4-8" | "claude-opus-5" | "claude-opus-5-5"
        ) {
            return true;
        }
    }
    !official
        && p.preset.as_deref().unwrap_or_default().is_empty()
        && (ep.responses.is_some() || ep.chat.is_some())
        && openai(
            &model
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase(),
        )
}
impl Snapshot {
    fn literal(&self, id: &str) -> bool {
        if id.starts_with("group/") {
            return false;
        }
        if self.inputs.catalog.resolve(id).is_some() {
            return true;
        }
        let (pid, m) = id.split_once('/').map_or((None, id), |(p, m)| (Some(p), m));
        self.inputs
            .providers
            .providers
            .iter()
            .filter(|p| pid.is_none_or(|x| p.id == x))
            .any(|p| {
                p.models.iter().any(|v| v == m)
                    || self
                        .inputs
                        .catalog
                        .listing(&p.id)
                        .is_some_and(|l| l.available.iter().any(|x| x.model.id == m))
            })
    }
    pub fn member_effort<'a>(&self, id: &'a str) -> (&'a str, String) {
        if let Some((model, tail)) = id.rsplit_once(':')
            && !model.is_empty()
        {
            let parts: Vec<_> = tail
                .to_ascii_lowercase()
                .split('+')
                .map(str::to_string)
                .collect();
            if parts.iter().all(|v| LEVELS.contains(&v.as_str())) && !self.literal(id) {
                return (model, levels(&parts).join("+"));
            }
        }
        (id, String::new())
    }
    pub(super) fn fast_suffix<'a>(&self, id: &'a str) -> (&'a str, bool) {
        if let Some((model, t)) = id.rsplit_once(':')
            && !model.is_empty()
            && t.eq_ignore_ascii_case("fast")
            && !self.literal(id)
        {
            (model, true)
        } else {
            (id, false)
        }
    }
    pub fn can_fast(&self, provider: &str, model: &str) -> bool {
        let Some(p) = self.inputs.providers.get(provider) else {
            return false;
        };
        if p.account_only {
            return p.id == "codex" && model.starts_with("gpt-");
        }
        if p.is_remote()
            || p.endpoints
                .chat
                .as_deref()
                .is_some_and(|s| s.starts_with("plugin://"))
        {
            return self.inputs.catalog.listing(provider).is_some_and(|l| {
                l.available
                    .iter()
                    .any(|e| e.model.id == model && e.model.tiers.iter().any(|t| t == "priority"))
            });
        }
        fast_api(p, model)
    }
}
impl Defaults {
    pub fn validate(&self) -> Result<(), Error> {
        if !(-1..=600).contains(&self.first_token) || !(-1..=240).contains(&self.patience) {
            return Err(Error::Invalid("routing defaults"));
        }
        Ok(())
    }
}
impl Group {
    pub fn policy(&self, defaults: &Defaults) -> Policy {
        let patience = if self.patience == 0 {
            defaults.patience
        } else {
            self.patience
        };
        Policy {
            patience: if patience == 0 {
                60
            } else {
                patience.clamp(0, 240) as u32
            },
            first_token: if self.first_token == 0 {
                defaults.first_token
            } else {
                self.first_token
            },
            sink: self.sink || !self.no_sink && defaults.sink,
        }
    }
    pub fn picked(&self) -> &str {
        if self.members.contains(&self.pick) {
            &self.pick
        } else {
            self.members.first().map_or("", String::as_str)
        }
    }
    pub fn weight(&self, id: &str) -> i32 {
        self.weights.get(id).copied().unwrap_or(1).max(1)
    }
    pub fn set_weight(&mut self, id: &str, weight: i32) {
        self.weights.remove(id);
        if weight > 1 {
            self.weights.insert(id.into(), weight);
        }
    }
    pub fn set_fast(&mut self, id: &str, fast: bool) {
        self.fast.retain(|s| s != id);
        if fast && self.members.iter().any(|s| s == id) {
            self.fast.push(id.into())
        }
    }
    pub fn rename_member(&mut self, from: &str, to: &str) {
        for m in self
            .members
            .iter_mut()
            .chain(&mut self.fast)
            .chain(&mut self.placed)
            .chain(&mut self.off)
            .chain(std::iter::once(&mut self.pick))
        {
            if m == from {
                *m = to.into();
            }
        }
        for r in &mut self.rules {
            r.map_targets(|m| if m == from { to.into() } else { m.into() })
        }
        if let Some(w) = self.weights.remove(from) {
            self.set_weight(to, w.max(self.weight(to)));
        }
    }
}
impl Member {
    pub fn spelled(&self) -> String {
        let s = if self.levels.is_empty() {
            self.effort.clone()
        } else {
            self.levels.join("+")
        };
        suffix(&format!("{}/{}", self.provider, self.model), &s)
    }
    pub fn homed(&self, path: &[String]) -> Option<Self> {
        let under = |v: &Member| v.path.len() > path.len() && v.path.starts_with(path);
        if under(self) {
            return Some(self.clone());
        }
        let index = self.also.iter().position(under)?;
        let mut first = self.clone();
        let mut others = std::mem::take(&mut first.also);
        let mut picked = others.remove(index);
        others.insert(0, first);
        picked.also = others;
        Some(picked)
    }
    pub fn below(&self, depth: usize) -> Option<Self> {
        let id = self.path.get(depth)?.clone();
        let mut m = self.clone();
        m.path.drain(..depth);
        m.via = m.via.get(depth..)?.to_vec();
        m.id = id;
        m.also = self
            .also
            .iter()
            .filter(|x| x.path.starts_with(&self.path[..depth]))
            .filter_map(|x| x.below(depth))
            .collect();
        Some(m)
    }
    pub fn member_in(&self, id: &str) -> Option<&Self> {
        if self.id == id {
            return Some(self);
        }
        self.also.iter().find(|m| m.id == id).or_else(|| {
            (!id.starts_with("group/")
                && self.path.len() > 1
                && self.path.last().is_some_and(|x| x == id))
            .then_some(self)
        })
    }
}
