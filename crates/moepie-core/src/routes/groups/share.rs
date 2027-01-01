use super::*;
use serde::{Deserialize, Serialize};
use validate::unique;

#[derive(Serialize)]
struct Shared {
    magpie: &'static str,
    version: u32,
    group: Group,
}
#[derive(Deserialize)]
struct Envelope {
    magpie: String,
    version: Option<i64>,
    group: Option<Box<serde_json::value::RawValue>>,
}

pub(super) fn object(text: &str) -> Option<&str> {
    text.get(text.find('{')?..=text.rfind('}')?)
}
fn read(text: &str) -> Result<Group, Error> {
    let invalid = Error::Share("not_shared");
    let envelope: Envelope = serde_json::from_str(object(text).ok_or_else(|| invalid.clone())?)
        .map_err(|_| invalid.clone())?;
    if envelope.magpie != "routing-group" {
        return Err(invalid);
    }
    match envelope.version.unwrap_or_default() {
        1 => {}
        n if n > 1 => return Err(Error::ShareVersion(n)),
        _ => return Err(Error::Share("no_format")),
    }
    let err = Error::Share("unreadable");
    let mut group: Group =
        serde_json::from_str(envelope.group.ok_or_else(|| err.clone())?.get()).map_err(|_| err)?;
    group.name = crate::termsafe::line(&group.name);
    Ok(group)
}
impl Snapshot {
    pub fn share(&self, id: &str) -> Result<String, Error> {
        let mut group = self.group(id).ok_or(Error::Missing)?.as_ref().clone();
        group.own_members();
        group.auto = false;
        group.hidden = false;
        group.disabled = false;
        group.rules.retain(|r| !r.by_folder());
        let text = serde_json::to_string(&Shared {
            magpie: "routing-group",
            version: 1,
            group,
        })
        .map_err(|_| Error::Share("unreadable"))?;
        // Keep encoding/json's HTML escapes and its nil slice for pattern-only groups.
        Ok(text
            .replacen("\"members\":[]", "\"members\":null", 1)
            .replace('&', "\\u0026")
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029"))
    }
    fn local_member(&self, id: &str) -> String {
        let id = self.canonical_ref(id.trim().strip_prefix("magpie/").unwrap_or(id.trim()));
        let (base, effort) = self.member_effort(&id);
        if let Some(g) = base.strip_prefix("group/") {
            return if self.group(g).is_some() {
                id
            } else {
                String::new()
            };
        }
        let Some((p, m)) = base.split_once('/') else {
            return String::new();
        };
        if self.providers.contains_key(p) || self.lookup(base).is_some() {
            return id;
        }
        let key = refs::auto_id(self.merge(p, m));
        self.models
            .iter()
            .find(|e| refs::auto_id(self.merge(&e.provider, &e.model.id)) == key)
            .map(|e| member::suffix(&e.id, &effort))
            .unwrap_or_default()
    }
    pub fn import(&self, text: &str) -> Result<(Config, Imported), Error> {
        let mut g = read(text)?;
        let mut res = Imported::default();
        let mut here = HashMap::new();
        g.own_members();
        let mut place = |id: &str| {
            let id = id.trim();
            if let Some(local) = here.get(id) {
                return String::clone(local);
            }
            let local = self.local_member(id);
            if local.is_empty() {
                res.missing.push(id.to_string())
            } else if id != local {
                res.instead.push(format!("{id} → {local}"))
            }
            here.insert(id.to_string(), local.clone());
            local
        };
        g.members = unique(
            g.members
                .iter()
                .filter(|s| !s.trim().is_empty())
                .map(|s| place(s)),
        );
        if g.members.is_empty() && g.patterns.is_empty() {
            return Err(Error::NoModels(res.missing));
        }
        if !g.classifier.trim().is_empty() {
            g.classifier = place(&g.classifier);
        }
        let mapped = |s: &str| here.get(s.trim()).cloned().unwrap_or_default();
        let kept = |v: &[String]| unique(v.iter().map(|s| mapped(s)));
        g.off = kept(&g.off);
        if g.routing != "manual" && g.off.len() == g.members.len() {
            g.off.clear()
        }
        g.fast = kept(&g.fast);
        g.fast.retain(|id| {
            self.resolve(self.member_effort(id).0)
                .is_none_or(|(p, m)| self.can_fast(&p, &m))
        });
        for (id, w) in std::mem::take(&mut g.weights) {
            let id = mapped(&id);
            if !id.is_empty() {
                g.set_weight(&id, w.max(g.weight(&id)))
            }
        }
        g.pick = mapped(&g.pick);
        if g.classifier.trim().is_empty() || g.classifier == format!("group/{}", g.id) {
            g.classifier.clear()
        }
        if g.classifier.is_empty() {
            g.effort.clear()
        }
        let hits = self.matches(&g);
        g.rules.retain_mut(|r| {
            r.map_targets(|id| {
                let to = if !here.contains_key(id.trim()) && !pattern::pattern(id) {
                    self.local_member(id)
                } else {
                    mapped(id)
                };
                if g.members.contains(&to) || hits.contains(&to) {
                    to
                } else {
                    String::new()
                }
            });
            let skip = r.target.is_empty()
                || !r.intent.is_empty() && g.classifier.is_empty()
                || r.by_folder();
            res.rules += usize::from(skip);
            !skip
        });
        let name = if g.name.is_empty() {
            "Shared group"
        } else {
            &g.name
        };
        (g.name, g.id) = self.free_name(name, "");
        g.auto = false;
        g.hidden = false;
        g.disabled = false;
        res.id.clone_from(&g.id);
        res.name.clone_from(&g.name);
        Ok((self.save(g)?, res))
    }
}
