use super::*;
use validate::unique;
impl Snapshot {
    pub fn save(&self, g: Group) -> Result<Config, Error> {
        let mut g = self.check(g)?;
        let mut c = self.config.clone();
        c.drop_alias(&g.id);
        g.disabled = false;
        if let Some(old) = c.groups.iter_mut().find(|x| x.id == g.id) {
            g.disabled = old.disabled && !old.hidden;
            *old = g
        } else {
            c.groups.push(g)
        }
        Ok(c)
    }
    pub fn rename(&self, from: &str, to: &str) -> Result<Config, Error> {
        let from = from.trim().to_lowercase();
        let to = to.trim().to_lowercase();
        if to.is_empty() || refs::slug(&to, true) != to {
            return Err(Error::Invalid("group id"));
        }
        let mut c = self.config.clone();
        if from == to {
            return Ok(c);
        }
        let mut g = self.group(&from).ok_or(Error::Missing)?.as_ref().clone();
        if self.reserved(&to) {
            return Err(Error::Exists);
        }
        g.strip_matches();
        g.id.clone_from(&to);
        g.auto = false;
        g.spelled.clear();
        g.former.retain(|s| s != &from && s != &to);
        g.former.push(from.clone());
        c.groups.retain(|o| o.id != from);
        c.drop_alias(&to);
        if self.found.contains(&from) {
            c.hide(&from)
        }
        c.groups.push(g);
        for id in &mut c.group_order {
            if id == &from {
                id.clone_from(&to)
            }
        }
        let old = format!("group/{from}");
        let new = format!("group/{to}");
        for o in &mut c.groups {
            o.rename_member(&old, &new);
            if o.classifier == old {
                o.classifier.clone_from(&new)
            }
        }
        Ok(c)
    }
    pub fn delete(&self, ids: &[String]) -> Result<Config, Error> {
        let removed: HashSet<_> = ids.iter().map(String::as_str).collect();
        if ids.iter().any(|id| self.group(id).is_none()) {
            return Err(Error::Missing);
        }
        if self
            .groups
            .iter()
            .filter(|g| !g.hidden && !removed.contains(g.id.as_str()))
            .any(|g| self.references(g, |id| removed.contains(id)))
        {
            return Err(Error::InUse);
        }
        let mut c = self.config.clone();
        c.groups.retain(|g| !removed.contains(g.id.as_str()));
        for id in unique(ids.iter().cloned()) {
            if self.found.contains(&id) {
                c.hide(&id)
            }
        }
        Ok(c)
    }
    fn references(&self, g: &Group, mut test: impl FnMut(&str) -> bool) -> bool {
        g.members
            .iter()
            .chain([&g.classifier])
            .filter_map(|s| self.group_id(s))
            .any(|s| test(&s))
    }
    pub(super) fn reserved(&self, id: &str) -> bool {
        self.groups.iter().any(|g| g.id.eq_ignore_ascii_case(id))
            || self
                .config
                .groups
                .iter()
                .any(|g| g.id.eq_ignore_ascii_case(id))
    }
    pub(super) fn free_name(&self, name: &str, slug: &str) -> (String, String) {
        let mut new = name.to_string();
        let mut n = 2;
        while self
            .groups
            .iter()
            .any(|g| !g.hidden && g.name.to_lowercase() == new.to_lowercase())
        {
            new = format!("{name} {n}");
            n += 1;
        }
        let mut base = if slug.is_empty() {
            refs::slug(&new, true)
        } else {
            slug.into()
        };
        if base.is_empty() {
            base = "group".into()
        }
        let mut id = base.clone();
        let mut n = 2;
        while self.reserved(&id) {
            id = format!("{base}-{n}");
            n += 1
        }
        (new, id)
    }
    pub fn copy(&self, id: &str, name: &str) -> Result<Config, Error> {
        let mut g = self.group(id).ok_or(Error::Missing)?.as_ref().clone();
        let default = format!("{} copy", g.name);
        let name = if name.trim().is_empty() {
            &default
        } else {
            name.trim()
        };
        (g.name, g.id) = self.free_name(name, "");
        g.former.clear();
        let next = g.id.clone();
        let mut c = self.save(g)?;
        c.group_order.clear();
        for o in &self.groups {
            c.group_order.push(o.id.clone());
            if o.id == id {
                c.group_order.push(next.clone())
            }
        }
        Ok(c)
    }
    pub fn set_order(&self, ids: &[String]) -> Result<Config, Error> {
        let mut seen = HashSet::new();
        for id in ids {
            if !seen.insert(id) {
                return Err(Error::Invalid("duplicate group in order"));
            }
            if !self.groups.iter().any(|g| g.id == *id) {
                return Err(Error::Missing);
            }
        }
        let mut c = self.config.clone();
        c.group_order = unique(
            ids.iter()
                .cloned()
                .chain(self.groups.iter().map(|g| g.id.clone())),
        );
        Ok(c)
    }
    pub fn set_auto(&self, on: bool) -> Result<Config, Error> {
        if !on
            && !self.config.no_auto_groups
            && self
                .groups
                .iter()
                .filter(|g| !g.auto && !g.hidden)
                .any(|g| self.references(g, |id| self.group(id).is_some_and(|g| g.auto)))
        {
            return Err(Error::InUse);
        }
        let mut c = self.config.clone();
        c.no_auto_groups = !on;
        Ok(c)
    }
}
impl Config {
    fn drop_alias(&mut self, id: &str) {
        for g in &mut self.groups {
            g.former.retain(|s| s != id)
        }
    }
    fn hide(&mut self, id: &str) {
        self.groups.push(Group {
            id: id.into(),
            hidden: true,
            ..Default::default()
        })
    }
    pub fn named_count(&self) -> usize {
        self.groups.iter().filter(|g| !g.auto && !g.hidden).count()
    }
    pub fn removed(&self) -> impl Iterator<Item = &str> {
        self.groups
            .iter()
            .filter(|g| g.hidden)
            .map(|g| g.id.as_str())
    }
    pub fn show(&mut self, id: &str) {
        self.groups.retain(|g| !g.hidden || g.id != id)
    }
    pub fn switch(&mut self, id: &str, on: bool) -> Result<(), Error> {
        let i = self
            .groups
            .iter()
            .position(|g| !g.hidden && g.id == id)
            .ok_or(Error::Missing)?;
        if !on
            && !self.groups[i].disabled
            && self.groups.iter().any(|g| {
                !g.hidden && !g.disabled && g.id != id && g.classifier == format!("group/{id}")
            })
        {
            return Err(Error::InUse);
        }
        self.groups[i].disabled = !on;
        Ok(())
    }
    pub fn pick(&mut self, id: &str, pick: &str) -> Result<(), Error> {
        let g = self
            .groups
            .iter_mut()
            .find(|g| !g.hidden && g.id == id)
            .ok_or(Error::Missing)?;
        if g.routing != "manual" || !g.members.iter().any(|m| m == pick) {
            return Err(Error::Invalid("manual pick"));
        }
        g.pick = pick.into();
        Ok(())
    }
    pub fn set_skip(&mut self, ids: &[String]) {
        self.auto_group_skip = unique(ids.iter().map(|s| s.trim().to_lowercase()))
    }
    pub fn mirror_order(&mut self, ids: &[String]) {
        if !ids.is_empty() {
            self.group_order = unique(ids.iter().chain(&self.group_order).cloned())
        }
    }
    /// Move exact qualified model references when the host changes a local ID.
    /// Effort suffixes and patterns are separate spellings and stay untouched.
    pub fn rename_model(&mut self, from: &str, to: &str) {
        if from.is_empty() || from == to {
            return;
        }
        for g in &mut self.groups {
            g.rename_member(from, to);
            if g.classifier == from {
                g.classifier = to.into();
            }
        }
    }
    pub fn rename_provider(&mut self, from: &str, to: &str) {
        let prefix = format!("{from}/");
        let new = format!("{to}/");
        let rename = |s: &str| {
            s.strip_prefix(&prefix)
                .map(|tail| format!("{new}{tail}"))
                .unwrap_or_else(|| s.into())
        };
        for g in &mut self.groups {
            for m in g
                .members
                .iter_mut()
                .chain(&mut g.off)
                .chain(&mut g.fast)
                .chain(&mut g.placed)
                .chain(&mut g.matched)
                .chain([&mut g.pick, &mut g.classifier])
            {
                *m = rename(m)
            }
            for r in &mut g.rules {
                r.map_targets(rename)
            }
            for (k, w) in std::mem::take(&mut g.weights) {
                let id = rename(&k);
                g.set_weight(&id, w.max(g.weight(&id)))
            }
        }
        self.auto_group_skip = unique(
            self.auto_group_skip
                .iter()
                .map(|s| if s == from { to.into() } else { s.clone() }),
        )
    }
}
/// Apply alongside Snapshot::rename when the host publishes preferences.
pub fn rename_preferences(p: &mut Preferences, d: &mut Defaults, from: &str, to: &str) {
    let old = format!("group/{from}");
    let new = format!("group/{to}");
    let update = |ids: &mut Vec<String>, sort: bool| {
        if ids.contains(&old) {
            *ids = unique(
                ids.iter()
                    .map(|v| if v == &old { new.clone() } else { v.clone() }),
            );
            if sort {
                ids.sort()
            }
        }
    };
    for map in [&mut p.hidden_models, &mut p.picked_models] {
        for ids in map.values_mut() {
            update(ids, true)
        }
    }
    for map in [&mut p.ordered_models, &mut p.fast_picks] {
        for ids in map.values_mut() {
            update(ids, false)
        }
    }
    update(&mut d.fallback, false)
}
