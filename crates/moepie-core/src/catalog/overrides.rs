use super::{
    Discovery, Entry, Kind, Listed, Metadata, Model, Preferences, facts::bare, levels::LEVELS,
    metadata::window, same_model,
};
use crate::providers::{Protocol, ProviderSettings};
use regex_lite::Regex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

pub(super) fn protocols(p: &ProviderSettings) -> Vec<Protocol> {
    [
        Protocol::Chat,
        Protocol::Responses,
        Protocol::Messages,
        Protocol::Gemini,
    ]
    .into_iter()
    .filter(|&a| p.endpoints.get(a).is_some())
    .collect()
}
fn number(values: &BTreeMap<String, u32>, key: &str, wild: &str) -> u32 {
    values
        .get(key)
        .filter(|&&n| n != 0)
        .or_else(|| values.get(wild))
        .copied()
        .unwrap_or_default()
}
fn keep_levels(all: &mut Vec<String>, kept: Option<&Vec<String>>) {
    let Some(kept) = kept.filter(|k| !k.is_empty()) else {
        return;
    };
    if all.is_empty() {
        *all = LEVELS[..7]
            .iter()
            .filter(|&&l| kept.iter().any(|s| s == l))
            .map(|&s| s.into())
            .collect();
    } else if all.iter().any(|l| kept.contains(l)) {
        all.retain(|l| kept.contains(l));
    }
}
static ULTRA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^gpt-(?:6\.1-sol|6-(?:sol|astra)|5\.6-(?:sol|terra))(?:-(?:\d{4}-\d{2}-\d{2}|\d{8}))?$",
    )
    .unwrap()
});

impl Metadata {
    pub(super) fn apply_same(&mut self, s: &Preferences) {
        self.equivalents.clear();
        for (key, other) in &s.model_same_as {
            if let Some((_, model)) = key.split_once('/')
                && !matches!(model, "" | "*")
                && !other.trim().is_empty()
            {
                self.equivalents
                    .entry(bare(model))
                    .or_insert_with(|| bare(other.trim()));
            }
        }
    }
}
impl Preferences {
    pub fn original<'a>(&'a self, pid: &str, model: &'a str) -> &'a str {
        self.model_ids
            .get(&format!("{pid}/{model}"))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(model)
    }
    pub fn upstream(&self, pid: &str, model: &str) -> String {
        self.upstream_as(pid, model, self.original(pid, model))
    }
    /// A model override expands the local name. A provider pattern expands
    /// the variant actually selected for this request.
    pub fn upstream_as(&self, pid: &str, model: &str, variant: &str) -> String {
        let key = format!("{pid}/{model}");
        if let Some(v) = self
            .model_wires
            .get(&key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return v.replace('*', model);
        }
        self.model_wires
            .get(&format!("{pid}/*"))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map_or_else(|| variant.into(), |s| s.replace('*', variant))
    }
    pub(super) fn entry(
        &self,
        p: &ProviderSettings,
        d: &Discovery,
        db: &Metadata,
        mut m: Model,
    ) -> Entry {
        let id = format!("{}/{}", p.id, m.id);
        if m.kind == Kind::Decision && !p.is_remote() {
            // Classifier facts come from the capability feed. Conversation
            // overrides apply only to decisions explicitly named by a peer.
            return Entry {
                id,
                provider: p.id.clone(),
                provider_name: p.name.clone(),
                original: m.id.clone(),
                upstream: m.id.clone(),
                canonical: same_model(&m.id).into_owned(),
                images: m.images,
                keys: m.keys.clone(),
                model: m,
                ..Default::default()
            };
        }
        let wild = format!("{}/*", p.id);
        let original = self.original(&p.id, &m.id).to_owned();
        let upstream = self.upstream_as(&p.id, &m.id, &original);
        let same = self
            .model_same_as
            .get(&id)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&m.id);
        let canonical = same_model(same).into_owned();
        let ctx = number(&d.contexts, &m.id, "*");
        m.context = if ctx > 0 {
            let max = window(m.context).max(m.max_context);
            if d.contexts.get(&m.id).copied().unwrap_or(0) == 0 && max > 0 {
                max.min(ctx)
            } else {
                ctx
            }
        } else if window(m.context) != 0 {
            m.context
        } else {
            db.context(&m.id)
        };
        let output = number(&self.model_outputs, &id, &wild);
        if output > 0 {
            m.output = output;
        } else if m.output == 0 {
            m.output = db.output(&m.id);
        }
        if p.id == "commandcode-plan" {
            m.output = m.output.min(200000);
        }
        let mut compact = number(&self.model_compacts, &id, &wild);
        if compact == 0 && ctx > 0 && self.compact_at == 0 {
            compact = m.context;
        }
        let renamed = self.model_names.get(&id).filter(|s| !s.is_empty());
        if m.name.is_empty() {
            m.name.clone_from(&m.id);
        }
        let default_name = renamed.map(|v| {
            m.plain.clear();
            std::mem::replace(&mut m.name, v.clone())
        });
        if let Some(&v) = self.model_images.get(&id) {
            m.image_input = Some(v);
        }
        m.images = m
            .image_input
            .unwrap_or_else(|| m.images || db.sees_images(&m.id));
        if let Some(input) = &mut m.inputs {
            input.retain(|s| s != "image");
            if m.images {
                input.insert(
                    usize::from(input.first().is_some_and(|s| s == "text")),
                    "image".into(),
                );
            }
        } else if m.images {
            m.inputs = Some(vec!["text".into(), "image".into()]);
        } else if m.image_input.is_some() {
            m.inputs = Some(vec!["text".into()]);
        }
        if m.efforts.is_empty() && m.provider.is_empty() && m.codex.is_none() {
            m.efforts = db.borrowed_levels(&m.id);
        }
        m.reasoning |= m.always_thinks || !m.efforts.is_empty() || db.thinks(&m.id);
        keep_levels(&mut m.efforts, self.model_efforts.get(&id));
        m.reasoning |= !m.efforts.is_empty();
        if m.codex.is_none()
            && m.efforts.iter().any(|l| l == "max")
            && !(p.account_only
                && p.accounts
                    .get("agent")
                    .and_then(|r| serde_json::from_str::<String>(r.get()).ok())
                    .filter(|s| !s.is_empty())
                    .as_deref()
                    .unwrap_or(&p.id)
                    == "codex")
            && !m.efforts.iter().any(|l| l == "ultra")
            && ULTRA.is_match(&bare(&m.id))
        {
            m.efforts.push("ultra".into());
        }
        let reasonless = self.model_reasonless.get(&id) == Some(&true);
        if reasonless {
            m.efforts.clear();
            m.reasoning = false;
            m.always_thinks = false;
            m.default_effort.clear();
        }
        let apis = protocols(p);
        let preferred_api = self
            .model_apis
            .get(&id)
            .filter(|a| {
                apis.len() > 1 && apis.contains(a) && p.preset.as_deref() != Some("google-vertex")
            })
            .copied();
        if p.is_vertex() {
            m.apis = vec![crate::providers::vertex::Vertex::protocol(&upstream)];
        }
        if let Some(api) = preferred_api {
            m.apis = vec![api];
        }
        if !p.account_only
            && p.preset.as_deref() != Some("remote-magpie")
            && (p.endpoints.chat.is_some() || p.endpoints.responses.is_some())
        {
            match self.model_kinds.get(&id).map(String::as_str) {
                Some("image") => m.kind = Kind::Image,
                Some("video") => m.kind = Kind::Video,
                _ => {}
            }
        }
        Entry {
            id,
            provider: p.id.clone(),
            provider_name: p.name.clone(),
            family: d.family.clone(),
            original,
            upstream,
            canonical,
            images: m.images,
            context_set: ctx > 0,
            output_set: output > 0,
            compact,
            reasonless,
            preferred_api,
            zen_free: false,
            cline_maker: None,
            group: None,
            renamed: renamed.is_some(),
            default_name,
            keys: m.keys.clone(),
            model: m,
        }
    }
    pub fn disabled(&self, pid: &str, model: &str) -> bool {
        if self.disabled_models.is_empty() {
            return false;
        }
        let full = format!("{pid}/{model}").to_lowercase();
        let model = model.trim().to_lowercase();
        self.disabled_models.iter().any(|s| {
            let pat = s.trim().to_lowercase();
            !pat.is_empty()
                && [
                    &full[..],
                    &model,
                    model.rsplit('/').next().unwrap_or_default(),
                ]
                .into_iter()
                .any(|v| !v.is_empty() && glob(pat.as_bytes(), v.as_bytes()))
        })
    }
    /// Narrow and order the public list for one client. Groups follow the same
    /// choices as models. `public` spells a saved reference as it is listed now.
    pub fn for_agent<'a>(
        &self,
        listed: impl IntoIterator<Item = Listed<'a>>,
        agent: &str,
        public: impl Fn(&str) -> String,
    ) -> Vec<&'a Entry> {
        let agent = agent.trim().to_lowercase();
        let saved = |ids: &Vec<String>| ids.iter().map(|id| public(id)).collect::<HashSet<_>>();
        let order: HashMap<_, _> = self
            .ordered_models
            .get(&agent)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, s)| (public(s), i))
            .collect();
        let mut entries: Vec<_> = listed
            .into_iter()
            .filter(|e| {
                self.visible
                    .get(&agent)
                    .is_none_or(|names| names.iter().any(|name| e.answers_to(name)))
            })
            .collect();
        if !order.is_empty() {
            // A model added after the user sorted the list joins the last
            // explicitly placed model from the same provider.
            let mut last = HashMap::new();
            for e in &entries {
                if let Some(&rank) = order.get(&e.entry.id) {
                    let at = last.entry(e.section()).or_insert(0);
                    *at = rank.max(*at);
                }
            }
            entries.sort_by_key(|e| match order.get(&e.entry.id) {
                Some(&rank) => (rank, false),
                None => (last.get(e.section()).copied().unwrap_or(usize::MAX), true),
            });
        }
        let picked = self.picked_models.get(&agent).map(saved);
        let hidden = self.hidden_models.get(&agent).map(saved);
        entries
            .into_iter()
            .map(|e| e.entry)
            .filter(|e| match &picked {
                Some(ids) => ids.contains(&e.id),
                None => hidden.as_ref().is_none_or(|ids| !ids.contains(&e.id)),
            })
            .collect()
    }
    fn suffix_mode(&self, agent: &str) -> &str {
        let key = agent.trim().to_lowercase();
        let key = key
            .split("@wsl:")
            .next()
            .unwrap_or_default()
            .split('#')
            .next()
            .unwrap_or_default();
        match self.agent_suffix.get(key).map(String::as_str) {
            Some(m @ ("on" | "off" | "id" | "own" | "first")) if !agent.is_empty() => m,
            _ if self.id_names => "id",
            _ if self.provider_first => "first",
            _ if self.plain_names => "off",
            _ if self.plain_own_names => "own",
            _ => "on",
        }
    }
    pub fn display_labels(&self, agent: &str) -> bool {
        matches!(self.suffix_mode(agent), "id" | "first")
    }
    pub fn labels(&self, agent: &str, entries: &[&Entry]) -> Vec<String> {
        let mode = self.suffix_mode(agent);
        let mut models = HashMap::new();
        let mut groups = HashMap::new();
        for e in entries {
            if mode == "id" {
                *models.entry(e.id.to_lowercase()).or_insert(0) += 1;
                if e.renamed {
                    *models.entry(e.model.name.to_lowercase()).or_insert(0) += 1;
                }
            } else if matches!(mode, "own" | "off") {
                let counts = if e.group.is_some() {
                    &mut groups
                } else {
                    &mut models
                };
                *counts.entry(plain(e).to_lowercase()).or_insert(0) += 1;
            }
        }
        entries
            .iter()
            .map(|e| {
                let name = &e.model.name;
                if mode == "id" {
                    return if e.renamed
                        && !name.is_empty()
                        && models.get(&name.to_lowercase()) == Some(&1)
                    {
                        name.clone()
                    } else {
                        e.id.clone()
                    };
                }
                let mine = e.renamed || e.group == Some(super::GroupKind::Named);
                if (mode == "off" || mode == "own" && mine) && !plain(e).is_empty() {
                    let key = plain(e).to_lowercase();
                    let unique = if e.group.is_some() {
                        !models.contains_key(&key) && groups.get(&key) == Some(&1)
                    } else {
                        models.get(&key) == Some(&1)
                    };
                    if unique {
                        return plain(e).into();
                    }
                }
                let by = match (e.group, mode) {
                    (None, _) => e.provider_name.as_str(),
                    (Some(_), "first") => "Routing group",
                    (Some(_), _) => "routing group",
                };
                if e.renamed && name.to_lowercase().contains(&by.to_lowercase()) {
                    name.clone()
                } else if mode == "first" {
                    format!("{by} · {name}")
                } else {
                    format!("{name} · {by}")
                }
            })
            .collect()
    }
}
impl<'a> Listed<'a> {
    fn answers_to(&self, name: &str) -> bool {
        let e = self.entry;
        if !e.family.is_empty() && name.eq_ignore_ascii_case(&e.family) {
            return true;
        }
        match self.group {
            Some(id) => {
                let name = name.to_lowercase();
                let id = id.to_lowercase();
                name == id
                    || name.strip_prefix("group/") == Some(id.as_str())
                    || name == e.id.to_lowercase()
            }
            None => name.eq_ignore_ascii_case(&e.provider),
        }
    }
    /// What one client's saved order keeps together: all groups, or one provider.
    fn section(self) -> &'a str {
        match self.group {
            Some(_) => "\0groups",
            None if self.entry.provider_name.is_empty() => &self.entry.provider,
            None => &self.entry.provider_name,
        }
    }
}
fn plain(e: &Entry) -> &str {
    if e.model.plain.is_empty() {
        &e.model.name
    } else {
        &e.model.plain
    }
}
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if p.get(pi) == Some(&b'*') {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if p.get(pi) == Some(&b'?') || p.get(pi) == Some(&s[si]) {
            pi += 1;
            si += 1;
        } else if let Some(i) = star {
            mark += 1;
            pi = i + 1;
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&b| b == b'*')
}
