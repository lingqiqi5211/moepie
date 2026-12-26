//! Resolve user-facing references against the same generation used for edits.
use super::*;

fn unprefix(id: &str) -> &str {
    let s = id.trim();
    s.strip_prefix("magpie/")
        .or_else(|| s.strip_prefix("moepie/"))
        .unwrap_or(s)
}
fn bare(s: &str) -> &str {
    s.split_once('/').map_or(s, |(_, m)| m)
}
fn one<'a>(mut hits: impl Iterator<Item = &'a str>) -> Result<Option<&'a str>, Error> {
    let first = hits.next();
    if hits.next().is_some() {
        return Err(Error::Invalid("ambiguous member, use a qualified name"));
    }
    Ok(first)
}
impl Snapshot {
    pub fn named_group(&self, name: &str) -> Result<&Group, Error> {
        let reference = self.canonical_ref(unprefix(name));
        let id = reference.strip_prefix("group/").unwrap_or(&reference);
        self.groups
            .iter()
            .find(|g| g.id.eq_ignore_ascii_case(id))
            .or_else(|| {
                self.groups
                    .iter()
                    .find(|g| !g.hidden && g.name.eq_ignore_ascii_case(id))
            })
            .map(AsRef::as_ref)
            .ok_or(Error::Missing)
    }
    /// Without an explicit ID the legacy add command replaces by display name.
    pub fn save_named(&self, mut group: Group) -> Result<Config, Error> {
        if group.id.is_empty() {
            group.id = self
                .groups
                .iter()
                .find(|g| !g.hidden && g.name.eq_ignore_ascii_case(&group.name))
                .map_or_else(|| self.free_name(&group.name, "").1, |g| g.id.clone());
        } else if self
            .groups
            .iter()
            .any(|g| g.id.eq_ignore_ascii_case(&group.id))
        {
            return Err(Error::Exists);
        }
        self.save(group)
    }
    /// Only offered models can become new members. A temporarily unavailable
    /// saved member can still be retained when the rest of the group changes.
    pub fn member_id(&self, name: &str, keep: &[String]) -> Result<String, Error> {
        let name = unprefix(name);
        if keep.iter().any(|s| s == name) {
            return Ok(name.into());
        }
        let (id, fast) = self.fast_suffix(name);
        let (base, effort) = self.member_effort(id);
        let mut found = if let Some(gid) = self.group_id(base) {
            let group = self
                .groups
                .iter()
                .find(|g| !g.hidden && g.id.eq_ignore_ascii_case(&gid))
                .ok_or(Error::Missing)?;
            format!("group/{}", group.id)
        } else if keep.iter().any(|s| s == base)
            || base
                .split_once('/')
                .is_some_and(|(p, m)| self.decision(p, m))
        {
            base.into()
        } else if let Some(e) = self.models.iter().find(|e| e.id.eq_ignore_ascii_case(base)) {
            e.id.clone()
        } else {
            one(self
                .models
                .iter()
                .filter(|e| e.model.id.eq_ignore_ascii_case(base))
                .map(|e| e.id.as_str()))?
            .ok_or(Error::Invalid("unknown model"))?
            .into()
        };
        found = member::suffix(&found, &effort);
        if fast {
            found.push_str(":fast");
        }
        Ok(found)
    }
    /// Rules also accept the final component or a name without its effort,
    /// provided that the shorter spelling still selects one member.
    pub fn select_member<'a>(
        &self,
        g: &'a Group,
        name: &str,
        rule: bool,
    ) -> Result<&'a str, Error> {
        let name = unprefix(name);
        for pass in 0..if rule { 6 } else { 3 } {
            let candidates = g.members.iter().map(String::as_str).filter(|m| match pass {
                0 => *m == name,
                1 => m.eq_ignore_ascii_case(name),
                2 => bare(m).eq_ignore_ascii_case(name),
                3 => m
                    .rsplit('/')
                    .next()
                    .is_some_and(|v| v.eq_ignore_ascii_case(name)),
                4 => self.member_effort(m).0.eq_ignore_ascii_case(name),
                _ => bare(self.member_effort(m).0).eq_ignore_ascii_case(name),
            });
            if let Some(id) = one(candidates)? {
                return Ok(id);
            }
        }
        Err(Error::Invalid("model is not in this group"))
    }
    pub fn suggested_templates(&self) -> Vec<Template> {
        let input = &self.inputs;
        let book = catalog::tariff::PriceBook::new(
            input.metadata.clone(),
            &input.providers,
            &input.preferences,
            &input.catalog,
            jiff::tz::TimeZone::UTC,
        )
        .for_templates();
        let prices = self
            .models
            .iter()
            .map(|e| (e.id.clone(), book.template_rate(&e.provider, &e.model.id)))
            .collect();
        let deciders = input
            .providers
            .providers
            .iter()
            .filter(|p| p.enabled)
            .filter_map(|p| input.catalog.listing(&p.id))
            .flat_map(|l| l.decisions.iter().map(|e| e.id.clone()))
            .collect::<Vec<_>>();
        self.templates(&prices, &deciders)
    }
}
impl Group {
    /// Keep remaining rule targets in order, dropping only empty rules.
    pub fn prune_rules(&mut self) {
        self.rules.retain_mut(|rule| {
            rule.map_targets(|id| {
                self.members
                    .iter()
                    .find(|m| m.as_str() == id)
                    .cloned()
                    .unwrap_or_default()
            });
            !rule.target.is_empty()
        });
    }
}
