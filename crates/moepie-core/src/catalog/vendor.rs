//! Provider facts for a model. Selecting a route is left to the caller.
use super::{Entry, Metadata, Model};
use crate::providers::{Protocol, ProviderSettings};
use moepie_protocol::vendor::Vendor as HostVendor;
use url::Url;

fn bases(p: &ProviderSettings) -> impl Iterator<Item = &str> {
    let e = &p.endpoints;
    [&e.chat, &e.responses, &e.anthropic, &e.gemini]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
}

pub(super) fn opencode(p: &ProviderSettings) -> Option<&'static str> {
    if p.account_only {
        return None;
    }
    for base in bases(p) {
        let Ok(u) = Url::parse(base) else { continue };
        let h = u.host_str()?.trim_end_matches('.');
        if HostVendor::from_host(h) != HostVendor::OpenCode {
            return None;
        }
        let path = u.path().trim_end_matches('/');
        let root = path.strip_suffix("/google/v1beta").unwrap_or_else(|| {
            let path = path.strip_suffix("/v1").unwrap_or(path);
            ["/openai", "/anthropic", "/google"]
                .iter()
                .find_map(|s| path.strip_suffix(s))
                .unwrap_or(path)
        });
        match root {
            "/zen/go" | "/inference/go" => return Some("opencode-go"),
            "/zen" | "/inference" => return Some("opencode"),
            _ => {}
        }
    }
    None
}

pub(super) fn zen_free(m: &Model) -> bool {
    free_id(&m.id) || m.cost.as_ref().is_some_and(|raw| free_cost(raw.get()))
}
fn free_id(id: &str) -> bool {
    id.ends_with("-free") || matches!(id, "big-pickle" | "grok-code")
}

/// Facts common to every row in a listing. Resolve the host once per provider.
pub(super) struct Vendor<'a> {
    bedrock: bool,
    responses: bool,
    zen: Option<&'static str>,
    cline: bool,
    db: &'a Metadata,
}
impl<'a> Vendor<'a> {
    pub fn new(p: &ProviderSettings, db: &'a Metadata) -> Self {
        let first = bases(p)
            .next()
            .or(p.decide.as_deref())
            .and_then(|s| Url::parse(s).ok());
        let vendor = first
            .as_ref()
            .and_then(Url::host_str)
            .map(HostVendor::from_host)
            .unwrap_or_default();
        Self {
            bedrock: matches!(p.preset.as_deref(), Some("bedrock" | "bedrock-mantle"))
                || vendor.is_bedrock(),
            responses: p.endpoints.responses.is_some(),
            zen: opencode(p),
            cline: p.options.pin_upstream
                && (p.preset.as_deref() == Some("clinepass") || vendor == HostVendor::Cline),
            db,
        }
    }
    pub fn apply(&self, e: &mut Entry) {
        use Protocol::{Chat, Messages, Responses};
        let m = &mut e.model;
        if self.cline && !e.original.starts_with("cline-free/") {
            let leaf = e
                .original
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            e.cline_maker = match leaf.as_str() {
                "glm-5.3-flash" => Some("z-ai"),
                s if s.starts_with("deepseek") => Some("deepseek"),
                s if s.starts_with("glm") => Some("zai"),
                _ => None,
            };
        }
        if self.bedrock && m.apis.is_empty() {
            let id = e.original.to_ascii_lowercase();
            if id.contains("anthropic.claude") {
                m.apis.push(Messages);
            } else {
                if self.responses && id.contains("openai.gpt-") && !id.contains("gpt-oss") {
                    m.apis.push(Responses);
                }
                m.apis.push(Chat);
            }
        }
        if let Some(cat) = self.zen {
            let record = |pid: &str| self.db.vendors.get(pid)?.models.get(&e.original);
            let own = record(cat);
            let zen = record("opencode");
            e.zen_free = (cat == "opencode" || own.is_none_or(|r| r.cost.is_none()))
                && (free_id(&e.original)
                    || m.free
                    || m.cost.as_ref().is_some_and(|c| free_cost(c.get()))
                    || zen
                        .and_then(|r| r.cost.as_ref())
                        .is_some_and(|c| free_cost(c.get())));
            if m.apis.is_empty()
                && let Some(api) = (if e.zen_free { zen } else { own }).and_then(|r| r.api())
            {
                m.apis.push(api);
            }
        }
    }
}
fn free_cost(s: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(s).is_ok_and(|c| {
        ["input", "output"]
            .iter()
            .all(|&k| c[k].as_f64().unwrap_or_default() == 0.0)
    })
}
impl Entry {
    pub fn native_compaction(&self, p: &ProviderSettings) -> bool {
        p.id == self.provider
            && !p.account_only
            && p.options.native_compaction
            && p.endpoints.responses.is_some()
            && (self.model.apis.is_empty() || self.model.apis.contains(&Protocol::Responses))
    }
}
