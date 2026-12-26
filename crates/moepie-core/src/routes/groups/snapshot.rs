use super::*;
impl Snapshot {
    pub fn build(inputs: Inputs, config: Config) -> Self {
        Self::build_with_accounts(inputs, config, &HashSet::new())
    }
    /// Publish a new generation when the set of signed-in providers changes.
    /// The host excludes agent-only logins. No credentials enter the snapshot.
    pub fn build_with_accounts(
        inputs: Inputs,
        config: Config,
        signed_in: &HashSet<String>,
    ) -> Self {
        Self::build_observed(inputs, config, signed_in, || {})
    }
    /// Observe the start of the optional unfiltered pass, without retaining
    /// the unfiltered catalog or changing the published generation.
    #[doc(hidden)]
    pub fn build_observed(
        inputs: Inputs,
        config: Config,
        signed_in: &HashSet<String>,
        on_recovery: impl FnOnce(),
    ) -> Self {
        let mut s = Self::expand_snapshot(inputs, config, signed_in, false);
        // Only retain the IDs of groups that lost every member. The unfiltered
        // expansion is temporary and cannot be used for routing.
        let mut missing = s
            .groups
            .iter()
            .zip(&s.members)
            .filter(|(g, ms)| !g.disabled && !g.hidden && ms.is_empty())
            .peekable();
        if !s.disabled_patterns().is_empty() && missing.peek().is_some() {
            on_recovery();
            let mut raw = s.inputs.clone();
            Arc::make_mut(&mut raw.preferences).disabled_models.clear();
            let whole = Self::expand_snapshot(raw, s.config.clone(), signed_in, true);
            for (g, _) in missing {
                if whole
                    .find(&format!("group/{}", g.id))
                    .is_some_and(|(_, all)| !all.is_empty())
                {
                    s.disabled_out.insert(g.id.clone());
                }
            }
        }
        s
    }
    pub fn disabled_out(&self, group: &Group) -> bool {
        self.disabled_out.contains(&group.id)
    }
    pub fn bare_disabled(&self, id: &str) -> bool {
        self.routable.iter().any(|p| {
            self.inputs.catalog.listing(p).is_some_and(|list| {
                list.exposed.iter().any(|e| {
                    e.model.id.eq_ignore_ascii_case(id) && self.model_disabled(p, &e.model.id)
                })
            })
        })
    }
    fn expand_snapshot(
        inputs: Inputs,
        config: Config,
        signed_in: &HashSet<String>,
        restore: bool,
    ) -> Self {
        let mut s = Self {
            inputs,
            config,
            providers: HashMap::new(),
            routable: HashSet::new(),
            listed: HashMap::new(),
            models: vec![],
            qualified: HashMap::new(),
            bare: HashMap::new(),
            member_groups: HashMap::new(),
            groups: vec![],
            by_id: HashMap::new(),
            aliases: HashMap::new(),
            members: vec![],
            entries: vec![],
            subscriptions: HashSet::new(),
            unlisted: HashMap::new(),
            found: HashSet::new(),
            all_auto: HashSet::new(),
            stand_ins: HashMap::new(),
            disabled_out: HashSet::new(),
        };
        s.build_groups(signed_in, restore);
        for (i, g) in s.groups.iter().enumerate() {
            if g.hidden {
                continue;
            }
            s.by_id.entry(g.id.clone()).or_insert(i);
            for id in &g.former {
                s.aliases.entry(id.clone()).or_insert(i);
            }
        }
        for g in &s.groups {
            let members = if g.disabled || g.hidden {
                vec![]
            } else {
                s.expand(g)
            };
            if !g.hidden {
                let reference = format!("group/{}", g.id);
                for m in g.members.iter().filter(|m| !m.starts_with("group/")) {
                    let base = s.member_effort(m).0;
                    let owners = s.member_groups.entry(base.into()).or_default();
                    if !owners.contains(&reference) {
                        owners.push(reference.clone());
                    }
                    if g.unlists
                        && !g.disabled
                        && let Some((p, id)) = s.resolve(base)
                    {
                        let names = s.unlisted.entry(format!("{p}/{id}")).or_default();
                        let name = if g.name.is_empty() { &g.id } else { &g.name };
                        if !names.contains(name) {
                            names.push(name.clone())
                        }
                    }
                }
            }
            s.members.push(members);
        }
        s.entries = s
            .groups
            .iter()
            .zip(&s.members)
            .filter_map(|(g, ms)| s.group_entry(g, ms))
            .collect();
        s
    }
    #[doc(hidden)]
    pub fn model_ids(&self) -> &std::collections::BTreeMap<String, String> {
        &self.inputs.preferences.model_ids
    }
    #[doc(hidden)]
    pub fn takes_model_ids(&self, provider: &str) -> bool {
        !self
            .inputs
            .providers
            .get(provider)
            .is_some_and(catalog::decisions_only)
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn groups(&self) -> &[Arc<Group>] {
        &self.groups
    }
    pub fn entries(&self) -> &[GroupEntry] {
        &self.entries
    }
    pub(super) fn group(&self, id: &str) -> Option<&Arc<Group>> {
        self.by_id.get(id).map(|&i| &self.groups[i])
    }
    pub fn find(&self, id: &str) -> Option<(&Group, &[Member])> {
        let gid = self.group_id(id)?;
        let &i = self.by_id.get(&gid).or_else(|| self.aliases.get(&gid))?;
        let g = &self.groups[i];
        (!g.disabled).then_some((g, &self.members[i]))
    }
    pub fn disabled(&self, id: &str) -> Option<&Group> {
        let gid = self
            .group_id(id)
            .or_else(|| self.group_id(&self.group_for(id)?))?;
        self.group(&gid).filter(|g| g.disabled).map(AsRef::as_ref)
    }
    /// Recompute live members after editing the patterns or explicit list.
    pub fn refresh_matches(&self, mut group: Group) -> Group {
        group.strip_matches();
        self.with_matches(group)
    }
    pub fn members_of(&self, group: &Group) -> Vec<Member> {
        self.expand(&self.refresh_matches(group.clone()))
    }
    pub fn fallback_ids(&self, provider: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .inputs
            .providers
            .get(provider)
            .and_then(|p| p.routing.get("fallback"))
            .and_then(|r| serde_json::from_str(r.get()).ok())
            .unwrap_or_default();
        for id in &self.inputs.defaults.fallback {
            if !out.contains(id) {
                out.push(id.clone())
            }
        }
        out
    }
    pub fn fallbacks(&self, provider: &str) -> Vec<Member> {
        let mut seen = HashSet::new();
        let mut out = vec![];
        for id in self.fallback_ids(provider) {
            if let Some((_, ms)) = self.find(&id) {
                for m in ms {
                    if seen.insert((m.provider.clone(), m.model.clone())) {
                        out.push(m.clone());
                    }
                }
            } else if let Some((p, m)) = self.route(&id)
                && seen.insert((p.clone(), m.clone()))
            {
                out.push(Member {
                    id: id.clone(),
                    path: vec![id],
                    provider: p,
                    model: m,
                    weight: 1,
                    ..Default::default()
                })
            }
        }
        out
    }
    /// Configuration order determines which matching pattern a refusal names.
    pub fn disabled_patterns(&self) -> &[String] {
        &self.inputs.preferences.disabled_models
    }
    pub(crate) fn catalog_sources(&self) -> (&Preferences, &Metadata) {
        (&self.inputs.preferences, &self.inputs.metadata)
    }
    pub fn model_disabled(&self, provider: &str, model: &str) -> bool {
        self.inputs.preferences.disabled(provider, model)
    }
    /// Includes providers hidden from discovery but available to routing.
    pub fn lookup(&self, id: &str) -> Option<&Entry> {
        self.qualified.get(id).map(|&i| self.models[i].as_ref())
    }
    /// Direct memberships in display order, including disabled groups.
    pub fn member_groups(&self, id: &str) -> &[String] {
        self.member_groups.get(id).map_or(&[], Vec::as_slice)
    }
    pub fn groups_after(&self, id: &str) -> Vec<String> {
        self.member_groups(id)
            .iter()
            .filter(|reference| {
                self.find(reference).is_some_and(|(g, ms)| {
                    !g.auto
                        && ms
                            .iter()
                            .any(|m| format!("{}/{}", m.provider, m.model) != id)
                })
            })
            .cloned()
            .collect()
    }
    pub fn unlisted(&self, id: &str) -> &[String] {
        self.unlisted.get(id).map_or(&[], Vec::as_slice)
    }
    /// What `agent` is offered: the groups, then the models that no group
    /// lists in their place. A named client keeps its signed-in subscription's
    /// models beside such a group.
    pub fn catalog_of<'a>(
        &'a self,
        agent: &str,
    ) -> impl Iterator<Item = catalog::Listed<'a>> + use<'a> {
        let named = !agent.trim().is_empty();
        let groups = self.entries.iter().map(|g| catalog::Listed {
            entry: &g.entry,
            group: Some(&g.group),
        });
        // The routing index includes signed-in subscriptions in provider order.
        // A provider's own visibility setting still wins over the client exception.
        let models = self
            .models
            .iter()
            .map(AsRef::as_ref)
            .filter(move |e| {
                let subscription = self.subscriptions.contains(&e.provider);
                (subscription || self.inputs.catalog.lookup(&e.id).is_some())
                    && (self.unlisted(&e.id).is_empty() || named && subscription)
            })
            .map(|entry| catalog::Listed { entry, group: None });
        groups.chain(models)
    }
    pub fn listed(&self, agent: &str) -> Vec<&Entry> {
        self.inputs
            .preferences
            .for_agent(self.catalog_of(agent), agent, |id| self.public_ref(id))
    }
}
impl Group {
    pub(super) fn strip_matches(&mut self) {
        self.members.retain(|m| !self.matched.contains(m));
        self.matched.clear();
    }
}
