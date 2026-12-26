use super::*;
use refs::slug;

pub(super) fn unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .collect()
}
fn trimmed(ids: &[String]) -> Vec<String> {
    unique(ids.iter().map(|m| m.trim().to_owned()))
}
pub(super) fn valid_routing(s: &str) -> bool {
    matches!(
        s,
        "order"
            | "rotate"
            | "usage"
            | "pace"
            | "weight"
            | "free"
            | "fast"
            | "cheap"
            | "drain"
            | "manual"
    ) || s.split_once('/').is_some_and(|(a, b)| {
        !a.is_empty()
            && b.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && a.bytes()
                .chain(b.bytes())
                .all(|x| x.is_ascii_alphanumeric() || b"._-".contains(&x))
    })
}
impl Snapshot {
    fn normal(&self, id: &str) -> String {
        let c = self.canonical_ref(id.trim());
        let (m, e) = self.member_effort(&c);
        member::suffix(m, &e)
    }
    fn key(&self, id: &str) -> String {
        self.normal(self.fast_suffix(id.trim()).0)
    }
    pub fn check(&self, g: Group) -> Result<Group, Error> {
        self.validate_group(g, true)
    }
    /// A saved group can refer to models that only exist after discovery or login.
    pub(crate) fn check_structure(&self, g: Group) -> Result<Group, Error> {
        self.validate_group(g, false)
    }
    // Keep overrides for absent providers and pattern matches. The editor's
    // intersection with the current membership would discard them.
    fn saved_members(&self, g: &mut Group) -> Result<(), Error> {
        let keys = |ids: &[String]| unique(ids.iter().map(|m| self.key(m)));
        for m in &g.members {
            let (base, fast) = self.fast_suffix(m);
            if fast {
                g.fast.push(base.to_owned());
            }
            let (id, effort) = self.member_effort(base);
            if !effort.is_empty() && self.group_id(id).is_some() {
                return Err(Error::Invalid("group effort suffix"));
            }
        }
        g.members = keys(&g.members);
        g.off = keys(&g.off);
        g.fast = keys(&g.fast);
        g.placed = keys(&g.placed);
        g.pick = self.key(unprefix(&g.pick));
        for (id, weight) in std::mem::take(&mut g.weights) {
            if !(0..=1000).contains(&weight) {
                return Err(Error::Invalid("member weight"));
            }
            let current = g.weights.entry(self.key(&id)).or_default();
            *current = weight.max(*current);
        }
        Ok(())
    }
    fn validate_group(&self, mut g: Group, editing: bool) -> Result<Group, Error> {
        g.id = g.id.trim().to_lowercase();
        g.name = g.name.trim().into();
        if g.id.is_empty() {
            g.id = slug(&g.name, true)
        }
        if g.id.is_empty() || g.id != slug(&g.id, true) {
            return Err(Error::Invalid("group id"));
        }
        if g.name.is_empty() {
            g.name.clone_from(&g.id)
        }
        g.first_token = g.first_token.max(-1);
        g.patience = g.patience.clamp(-1, 240);
        g.context = g.context.max(-1);
        if g.sink {
            g.no_sink = false
        }
        let prior = self.config.groups.iter().find(|o| o.id == g.id);
        if let Some(old) = prior {
            if g.former.is_empty() {
                g.former.clone_from(&old.former)
            }
            if g.placed.is_empty() {
                g.placed.clone_from(&old.placed)
            }
        }
        g.former = trimmed(&g.former);
        g.former.retain(|s| s != &g.id);
        if !editing {
            g.matched = trimmed(&g.matched);
        }
        g.own_members();
        g.patterns = pattern::clean(g.patterns)?;
        g.members = unique(g.members.iter().map(|id| self.canonical_ref(id)));
        if g.members.is_empty() && g.patterns.is_empty() {
            return Err(Error::Invalid("empty group"));
        }
        let own = if editing {
            let own = self.normalize_members(&mut g)?;
            self.check_member_settings(&mut g)?;
            own
        } else {
            self.saved_members(&mut g)?;
            g.members.clone()
        };
        self.check_tree(&g, &mut vec![], editing)?;
        g.classifier = self.canonical_ref(unprefix(&g.classifier));
        g.effort = g.effort.trim().to_lowercase();
        if editing {
            self.check_decisions(&g)?;
        }
        self.check_group_rules(&mut g, editing)?;
        g.auto = false;
        g.hidden = false;
        g.spelled.clear();
        g.members = own;
        Ok(g)
    }
    fn normalize_members(&self, g: &mut Group) -> Result<Vec<String>, Error> {
        let given = g.members.clone();
        let hits = self.matches(g);
        g.members.extend(hits);
        let named = given.len();
        for id in &mut g.members {
            let (m, fast) = self.fast_suffix(id);
            if fast {
                g.fast.push(m.to_string())
            }
            let (base, effort) = self.member_effort(m);
            if !effort.is_empty() && self.group_id(base).is_some() {
                return Err(Error::Invalid("group effort suffix"));
            }
            *id = self.normal(m);
        }
        let mut own = trimmed(&g.members[..named]);
        g.members = trimmed(&g.members);
        let keys = |ids: &[String]| ids.iter().map(|id| self.key(id)).collect::<Vec<_>>();
        g.placed = pattern::over(&g.members, &keys(&g.placed), &keys(&given));
        if !g.placed.is_empty() {
            own = g
                .placed
                .iter()
                .filter(|m| own.contains(m))
                .cloned()
                .collect()
        }
        Ok(own)
    }
    fn check_member_settings(&self, g: &mut Group) -> Result<(), Error> {
        let kept = |ids: &[String]| {
            unique(
                ids.iter()
                    .map(|m| self.normal(m))
                    .filter(|m| g.members.contains(m)),
            )
        };
        g.off = kept(&g.off);
        g.fast = kept(&g.fast);
        for m in &g.fast {
            let base = self.member_effort(m).0;
            if self.group_id(base).is_some()
                || self
                    .resolve(base)
                    .is_some_and(|(p, id)| !self.can_fast(&p, &id))
            {
                return Err(Error::Invalid("unsupported fast member"));
            }
        }
        for (id, w) in std::mem::take(&mut g.weights) {
            if !(0..=1000).contains(&w) {
                return Err(Error::Invalid("member weight"));
            }
            let id = self.key(&id);
            if w > 1 && g.members.contains(&id) {
                g.set_weight(&id, w.max(g.weight(&id)))
            }
        }
        if g.routing != "manual" && !g.members.is_empty() && g.off.len() == g.members.len() {
            return Err(Error::Invalid("all members disabled"));
        }
        Ok(())
    }
    fn check_group_rules(&self, g: &mut Group, editing: bool) -> Result<(), Error> {
        if !valid_routing(&g.routing) {
            g.routing.clear()
        }
        if !matches!(g.affinity.as_str(), "session" | "turn" | "strict" | "off") {
            g.affinity.clear()
        }
        g.pick = self.normal(unprefix(&g.pick));
        if editing && !g.members.contains(&g.pick) {
            g.pick = if g.routing == "manual" {
                g.members.first().cloned().unwrap_or_default()
            } else {
                String::new()
            }
        }
        for (i, r) in g.rules.iter_mut().enumerate() {
            r.map_targets(|m| if editing { self.normal(m) } else { self.key(m) });
            let members = (editing || g.patterns.is_empty()).then_some(g.members.as_slice());
            r.clean(members).map_err(|s| Error::Rule(i + 1, s))?;
        }
        let levels = unique(g.levels.iter().map(|l| l.trim().to_lowercase()));
        g.levels = member::levels(&levels);
        if g.levels.len() != levels.len() {
            return Err(Error::Invalid("group reasoning levels"));
        }
        if !matches!(g.effort.as_str(), "" | "auto") {
            return Err(Error::Invalid("effort"));
        }
        if g.classifier == format!("group/{}", g.id) {
            return Err(Error::Invalid("recursive classifier"));
        }
        if !editing {
            return Ok(());
        }
        if g.effort.is_empty() && !g.rules.iter().any(|r| !r.intent.is_empty()) {
            g.classifier.clear()
        } else if let Some(id) = self.group_id(&g.classifier) {
            if self.group(&id).is_none_or(|c| c.disabled) {
                return Err(Error::Invalid("missing or disabled classifier group"));
            }
        } else if g.classifier.is_empty() || self.resolve(&g.classifier).is_none() {
            return Err(Error::Invalid("classifier required"));
        }
        Ok(())
    }
    fn check_tree<'a>(
        &'a self,
        g: &'a Group,
        path: &mut Vec<&'a str>,
        editing: bool,
    ) -> Result<(), Error> {
        // An unrelated cycle already on disk is cut during expansion. It
        // must not prevent the owner from editing a parent of that cycle.
        if path.contains(&g.id.as_str()) {
            return Ok(());
        }
        if path.len() > expand::MAX_DEPTH {
            return Err(Error::Invalid("group depth"));
        }
        path.push(&g.id);
        for m in &g.members {
            let reference = if editing { m } else { &self.key(m) };
            if let Some(id) = self.group_id(reference) {
                if path.first() == Some(&id.as_str()) {
                    return Err(Error::Invalid("circular group"));
                }
                if let Some(child) = self.group(&id) {
                    self.check_tree(child, path, editing)?;
                } else if editing && path.len() == 1 {
                    return Err(Error::MissingGroup(self.diagnostic_id(&id)));
                }
            }
        }
        path.pop();
        Ok(())
    }
    fn check_decisions(&self, g: &Group) -> Result<(), Error> {
        let decides = |id: &String| {
            self.member_effort(id)
                .0
                .split_once('/')
                .is_some_and(|(p, m)| self.decision(p, m))
        };
        if g.members.iter().any(decides) {
            if !g.members.iter().all(decides)
                || !g.patterns.is_empty()
                || !g.rules.is_empty()
                || !g.classifier.is_empty()
                || !g.effort.is_empty()
                || !g.levels.is_empty()
                || !g.fast.is_empty()
                || g.members
                    .iter()
                    .any(|m| !self.member_effort(m).1.is_empty())
            {
                return Err(Error::Invalid(
                    "decision group cannot mix conversation settings",
                ));
            }
        } else if g
            .members
            .iter()
            .filter_map(|id| self.group_id(id))
            .filter_map(|id| self.group(&id))
            .any(|g| !g.members.is_empty() && g.members.iter().all(decides))
        {
            return Err(Error::Invalid("nested decision group"));
        }
        Ok(())
    }
}
fn unprefix(s: &str) -> &str {
    s.trim().strip_prefix("magpie/").unwrap_or(s.trim())
}
