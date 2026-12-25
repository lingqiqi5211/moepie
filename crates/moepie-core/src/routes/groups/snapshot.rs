use super::*;
impl Snapshot {
    pub fn build(inputs: Inputs, config: Config) -> Self {
        let mut s = Self {
            inputs,
            config,
            providers: HashMap::new(),
            routable: HashSet::new(),
            listed: HashMap::new(),
            groups: vec![],
            by_id: HashMap::new(),
            aliases: HashMap::new(),
            members: vec![],
            entries: vec![],
            unlisted: HashMap::new(),
            found: HashSet::new(),
            all_auto: HashSet::new(),
            stand_ins: HashMap::new(),
        };
        s.build_groups();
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
            if g.unlists && !g.disabled && !g.hidden {
                for m in &g.members {
                    if let Some((p, id)) = s.route(s.member_effort(m).0) {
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
    pub fn members_of(&self, group: &Group) -> Vec<Member> {
        let mut g = group.clone();
        g.strip_matches();
        self.expand(&self.with_matches(g))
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
    pub fn groups_after(&self, id: &str) -> Vec<String> {
        self.groups
            .iter()
            .zip(&self.members)
            .filter(|(g, ms)| {
                !g.auto
                    && !g.hidden
                    && !g.disabled
                    && g.members.iter().any(|m| self.member_effort(m).0 == id)
                    && ms
                        .iter()
                        .any(|m| format!("{}/{}", m.provider, m.model) != id)
            })
            .map(|(g, _)| format!("group/{}", g.id))
            .collect()
    }
    pub fn unlisted(&self, id: &str) -> &[String] {
        self.unlisted.get(id).map_or(&[], Vec::as_slice)
    }
}
impl Group {
    pub(super) fn strip_matches(&mut self) {
        self.members.retain(|m| !self.matched.contains(m));
        self.matched.clear();
    }
}
