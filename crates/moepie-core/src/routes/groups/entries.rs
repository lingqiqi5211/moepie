use super::*;
use crate::providers::ProviderSettings;
use Protocol::{Chat, Messages, Responses};

use moepie_protocol::vendor::{Vendor, azure, openai_api};

fn responses_first(p: &ProviderSettings, model: &str, leaf: &str) -> bool {
    let host = member::host(&p.endpoints.responses);
    let vendor = Vendor::from_host(&host);
    if p.endpoints.chat.is_some()
        && (p.preset.as_deref() == Some("modelscope") || vendor == Vendor::ModelScope)
    {
        return true;
    }
    if member::bedrock(p) {
        let id = model.to_ascii_lowercase();
        return id.contains("openai.gpt-") && !id.contains("gpt-oss");
    }
    (member::openai(leaf) || leaf.starts_with("codex"))
        && (p.id == "copilot"
            || openai_api(&host)
            || vendor == Vendor::PipeLlm
            || p.preset.as_deref() == Some("azure")
            || vendor == Vendor::Azure
            || azure(&member::host(&p.endpoints.chat)))
}

fn native(p: &ProviderSettings, m: &str, x: Option<&Entry>) -> (Vec<Protocol>, Option<Protocol>) {
    if p.account_only && matches!(p.id.as_str(), "claude" | "devin") {
        return (vec![], None);
    }
    let apis = x.map_or(&[][..], |x| x.model.apis.as_slice());
    let list: Vec<_> = [Chat, Responses, Messages]
        .into_iter()
        .filter(|&a| p.endpoints.get(a).is_some() && (apis.is_empty() || apis.contains(&a)))
        .collect();
    let name = m
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let responses = list.contains(&Responses) && responses_first(p, m, &name);
    let base = match p.base_api.as_deref() {
        Some("chat") => Some(Chat),
        Some("responses") => Some(Responses),
        Some("anthropic") => Some(Messages),
        _ => None,
    };
    let preferred = [
        responses.then_some(Responses),
        (name.starts_with("claude") || name.contains("anthropic.claude")).then_some(Messages),
        base,
    ]
    .into_iter()
    .flatten()
    .find(|a| list.contains(a))
    .or_else(|| list.first().copied());
    (list, preferred)
}

fn any_image(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

#[derive(Default)]
struct Efforts {
    fixed: Vec<String>,
    levels: Option<Vec<String>>,
    ultra: bool,
}
impl Efforts {
    fn include(&mut self, m: &Member, x: Option<&Entry>) {
        let quiet = x.is_some_and(|x| x.reasonless);
        let offered = if !quiet && !m.levels.is_empty() {
            &m.levels
        } else if let Some(v) = m.via.iter().find(|v| !v.levels.is_empty()) {
            &v.levels
        } else if quiet {
            return;
        } else if !m.effort.is_empty() {
            self.fixed.push(m.effort.clone());
            return;
        } else if let Some(v) = x.map(|x| &x.model).filter(|v| !v.efforts.is_empty()) {
            &v.efforts
        } else {
            return;
        };
        self.ultra |= offered.iter().any(|s| s == "ultra");
        if let Some(l) = &mut self.levels {
            l.retain(|v| offered.contains(v))
        } else {
            self.levels = Some(offered.clone())
        }
    }
}
fn include_capabilities(e: &mut Entry, x: Option<&Entry>, first: bool, smallest: &mut (u32, bool)) {
    let f = x.map(|x| &x.model);
    let image = f.and_then(|x| x.image_input);
    let v = &mut e.model;
    v.image_input = if first {
        image
    } else {
        any_image(v.image_input, image)
    };
    v.always_thinks = (first || v.always_thinks) && f.is_some_and(|x| x.always_thinks);
    v.dynamic_tools = (first || v.dynamic_tools) && f.is_some_and(|x| x.dynamic_tools);
    let effort = f.map_or("", |x| x.default_effort.as_str());
    if first {
        v.default_effort = effort.into()
    } else if effort != v.default_effort {
        v.default_effort.clear()
    }
    if let Some(x) = x {
        let n = x.model.context;
        if n > 0 && n >= v.context {
            e.context_set = x.context_set || (v.context == n && e.context_set);
            v.context = n
        }
        if n > 0 && (smallest.0 == 0 || n <= smallest.0) {
            *smallest = (n, x.context_set || (smallest.0 == n && smallest.1))
        }
        v.output = v.output.max(x.model.output);
        v.reasoning |= x.model.reasoning;
        v.images |= x.images;
    }
}
impl Snapshot {
    pub(super) fn group_entry(&self, g: &Group, ms: &[Member]) -> Option<GroupEntry> {
        let first = ms.first()?;
        if ms.iter().all(|m| self.decision(&m.provider, &m.model)) {
            return None;
        }
        let mut e = Entry {
            id: self.public_ref(&format!("group/{}", g.id)),
            group: Some(if g.auto {
                catalog::GroupKind::Automatic
            } else {
                catalog::GroupKind::Named
            }),
            family: g.family.clone(),
            provider: first.provider.clone(),
            original: first.model.clone(),
            model: catalog::Model {
                id: first.model.clone(),
                name: g.name.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut efforts = Efforts::default();
        let mut icons = vec![];
        let mut seen = HashSet::new();
        let mut endpoints = vec![];
        let (mut responses, mut blocked, mut codex) = (false, false, false);
        let mut smallest = (0, false);
        for (i, m) in ms.iter().enumerate() {
            let p = self.inputs.providers.get(&m.provider)?;
            let x = self.lookup(&format!("{}/{}", m.provider, m.model));
            let (apis, best) = native(p, &m.model, x);
            responses |= best == Some(Responses);
            blocked |= best.is_some() && !apis.contains(&Responses);
            if i == 0 {
                endpoints = apis;
                e.provider_name.clone_from(&p.name)
            } else {
                endpoints.retain(|a| apis.contains(a))
            }
            if seen.insert(&p.id) {
                icons.push(
                    p.display
                        .get("icon")
                        .and_then(|r| serde_json::from_str(r.get()).ok())
                        .unwrap_or_default(),
                )
            }
            codex |= p.account_only && p.id == "codex";
            include_capabilities(&mut e, x, i == 0, &mut smallest);
            efforts.include(m, x);
        }
        let shared = efforts
            .levels
            .unwrap_or_else(|| member::levels(&efforts.fixed));
        let v = &mut e.model;
        v.efforts = if g.levels.is_empty() {
            shared.clone()
        } else {
            g.levels.clone()
        };
        if efforts.ultra
            && v.efforts.iter().any(|l| l == "max")
            && !v.efforts.iter().any(|l| l == "ultra")
        {
            v.efforts.push("ultra".into())
        }
        let agents_v2 = !codex && v.efforts.iter().any(|l| l == "ultra");
        v.reasoning |= !v.efforts.is_empty();
        v.images &= v.image_input != Some(false);
        // The initial window is already the largest. Only an image rule can add a capability.
        if !v.images && g.live().iter().any(|r| r.images) {
            self.apply_rules(g, ms, v);
        }
        if g.context > 0 {
            v.context = g.context as u32;
            e.context_set = true
        } else if g.context == -1 && smallest.0 > 0 {
            (v.context, e.context_set) = smallest
        }
        e.images = v.images;
        e.preferred_api = (responses && !blocked).then_some(Responses);
        Some(GroupEntry {
            group: g.id.clone(),
            named: !g.auto,
            entry: e,
            shared,
            icons,
            agents_v2,
            endpoints,
        })
    }
}
