use super::*;
use crate::providers::ProviderSettings;
use Protocol::{Anthropic, Chat, Responses};

fn azure(host: &str) -> bool {
    [
        ".openai.azure.com",
        ".cognitiveservices.azure.com",
        ".services.ai.azure.com",
    ]
    .iter()
    .any(|suffix| host.len() > suffix.len() && host.ends_with(suffix))
}
fn responses_first(p: &ProviderSettings, model: &str, leaf: &str) -> bool {
    let host = member::host(&p.endpoints.responses);
    if p.endpoints.chat.is_some()
        && (p.preset.as_deref() == Some("modelscope") || host == "api-inference.modelscope.cn")
    {
        return true;
    }
    if member::bedrock(p) {
        let id = model.to_ascii_lowercase();
        return id.contains("openai.gpt-") && !id.contains("gpt-oss");
    }
    (member::openai(leaf) || leaf.starts_with("codex"))
        && (p.id == "copilot"
            || matches!(host.as_str(), "api.openai.com" | "api.pipellm.ai")
            || p.preset.as_deref() == Some("azure")
            || azure(&host)
            || azure(&member::host(&p.endpoints.chat)))
}

fn native(p: &ProviderSettings, m: &str, x: Option<&Entry>) -> (Vec<Protocol>, Option<Protocol>) {
    if p.account_only && matches!(p.id.as_str(), "claude" | "devin") {
        return (vec![], None);
    }
    let apis = x.map_or(&[][..], |x| x.model.apis.as_slice());
    let list: Vec<_> = [Chat, Responses, Anthropic]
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
        Some("anthropic") => Some(Anthropic),
        _ => None,
    };
    let preferred = [
        responses.then_some(Responses),
        (name.starts_with("claude") || name.contains("anthropic.claude")).then_some(Anthropic),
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

impl Snapshot {
    pub(super) fn group_entry(&self, g: &Group, ms: &[Member]) -> Option<GroupEntry> {
        let first = ms.first()?;
        if ms.iter().all(|m| self.decision(&m.provider, &m.model)) {
            return None;
        }
        let mut e = Entry {
            id: self.public_ref(&format!("group/{}", g.id)),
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
        let mut fixed = vec![];
        let mut levels: Option<Vec<String>> = None;
        let mut icons = vec![];
        let mut seen = HashSet::new();
        let mut endpoints = vec![];
        let (mut responses, mut blocked, mut codex, mut ultra) = (false, false, false, false);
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
            let f = x.map(|x| &x.model);
            let image = f.and_then(|x| x.image_input);
            let v = &mut e.model;
            v.image_input = if i == 0 {
                image
            } else {
                any_image(v.image_input, image)
            };
            v.always_thinks = (i == 0 || v.always_thinks) && f.is_some_and(|x| x.always_thinks);
            v.dynamic_tools = (i == 0 || v.dynamic_tools) && f.is_some_and(|x| x.dynamic_tools);
            let effort = f.map_or("", |x| x.default_effort.as_str());
            if i == 0 {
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
                    smallest = (n, x.context_set || (smallest.0 == n && smallest.1))
                }
                v.output = v.output.max(x.model.output);
                v.reasoning |= x.model.reasoning;
                v.images |= x.images;
            }
            let quiet = x.is_some_and(|x| x.reasonless);
            let offered = if !quiet && !m.levels.is_empty() {
                &m.levels
            } else if let Some(v) = m.via.iter().find(|v| !v.levels.is_empty()) {
                &v.levels
            } else if quiet {
                continue;
            } else if !m.effort.is_empty() {
                fixed.push(m.effort.clone());
                continue;
            } else if let Some(v) = f.filter(|v| !v.efforts.is_empty()) {
                &v.efforts
            } else {
                continue;
            };
            ultra |= offered.iter().any(|s| s == "ultra");
            if let Some(l) = &mut levels {
                l.retain(|v| offered.contains(v))
            } else {
                levels = Some(offered.clone())
            }
        }
        let shared = levels.unwrap_or_else(|| member::levels(&fixed));
        let v = &mut e.model;
        v.efforts = if g.levels.is_empty() {
            shared.clone()
        } else {
            g.levels.clone()
        };
        if ultra && v.efforts.iter().any(|l| l == "max") && !v.efforts.iter().any(|l| l == "ultra")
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
