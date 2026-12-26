use super::*;
use refs::auto_id;
impl Snapshot {
    pub(super) fn build_groups(&mut self, signed_in: &HashSet<String>, restore: bool) {
        let candidates = self.index_models(signed_in, restore);
        self.index_stand_ins();
        let (hidden, saved) = self.saved_groups();
        self.auto_groups(&candidates, hidden, saved);
        let mut rank = HashMap::new();
        for (i, id) in self.config.group_order.iter().enumerate() {
            rank.entry(id).or_insert(i);
        }
        self.groups
            .sort_by_key(|g| rank.get(&g.id).copied().unwrap_or(usize::MAX));
    }
    fn index_models(&mut self, signed_in: &HashSet<String>, restore: bool) -> Vec<Arc<Entry>> {
        let mut candidates = vec![];
        for (at, p) in self.inputs.providers.providers.iter().enumerate() {
            self.providers.insert(p.id.clone(), at);
            let Some(list) = self.inputs.catalog.listing(&p.id) else {
                continue;
            };
            // Recovery must not turn a decision endpoint into an unlisted chat provider.
            if (restore || p.account_only) && catalog::decisions_only(p) {
                continue;
            }
            if p.account_only {
                if !signed_in.contains(&p.id) {
                    continue;
                }
            } else if !p.ready(self.inputs.now) {
                continue;
            }
            let d = catalog::Discovery::read(p).unwrap_or_default();
            if p.account_only && !d.unlisted {
                self.subscriptions.insert(p.id.clone());
            }
            if p.enabled && !(d.no_models && p.models.is_empty()) {
                self.routable.insert(p.id.clone());
                for e in &list.available {
                    if list.decision(&e.model.id).is_none() {
                        self.listed
                            .entry(e.model.id.clone())
                            .and_modify(|v| {
                                if v.as_ref() != Some(&p.id) {
                                    *v = None
                                }
                            })
                            .or_insert_with(|| Some(p.id.clone()));
                    }
                }
            }
            // The directory keeps the exposed list of an idle provider for group identity.
            for e in &list.exposed {
                if e.model.kind == catalog::Kind::Decision
                    || self.inputs.preferences.disabled(&p.id, &e.model.id)
                {
                    continue;
                }
                // Account listings are not published by the key-only catalog.
                if p.account_only
                    || !p.enabled
                    || d.unlisted
                    || restore
                    || self.inputs.catalog.lookup(&e.id).is_some()
                {
                    candidates.push(e.clone());
                    if p.enabled {
                        let i = self.models.len();
                        self.qualified.entry(e.id.clone()).or_insert(i);
                        self.bare.entry(e.model.id.clone()).or_insert(i);
                        self.models.push(e.clone());
                    }
                }
            }
        }
        candidates
    }
    fn skip_auto(&self, e: &Entry) -> bool {
        self.config.auto_group_skip.contains(&e.provider)
    }
    fn index_stand_ins(&mut self) {
        let mut preferred = HashSet::new();
        for e in &self.models {
            let gid = auto_id(self.merge(&e.provider, &e.model.id));
            if !self.skip_auto(e) && preferred.insert(gid.clone()) {
                self.stand_ins.insert(gid, e.id.clone());
            } else {
                self.stand_ins.entry(gid).or_insert_with(|| e.id.clone());
            }
        }
    }
    fn saved_groups(&mut self) -> (HashSet<String>, HashSet<String>) {
        let mut hidden = HashSet::new();
        let mut saved = HashSet::new();
        for original in &self.config.groups {
            if original.hidden {
                hidden.insert(original.id.clone());
                continue;
            }
            let mut g = original.clone();
            g.strip_matches();
            if g.id.starts_with("auto-") {
                self.prune_missing(&mut g)
            }
            g = self.with_matches(g);
            g.spelled = self.spelling(&g);
            for w in g.rules.iter_mut().filter_map(|r| r.time.as_mut()) {
                w.prepare()
            }
            saved.insert(g.id.clone());
            self.groups.push(Arc::new(g));
        }
        (hidden, saved)
    }
    fn auto_groups(
        &mut self,
        candidates: &[Arc<Entry>],
        hidden: HashSet<String>,
        mut saved: HashSet<String>,
    ) {
        let mut buckets: HashMap<String, Vec<&Entry>> = HashMap::new();
        let mut seen = HashSet::new();
        let mut first_visible = HashSet::new();
        let mut order = vec![];
        for e in candidates {
            let key = catalog::same_model(self.merge(&e.provider, &e.model.id)).into_owned();
            if !seen.insert((key.clone(), &e.provider)) {
                continue;
            }
            // Stand-ins need the unfiltered membership. Only a participating
            // provider can establish a group's position in the visible list.
            let bucket = buckets.entry(key.clone()).or_default();
            bucket.push(e);
            if bucket.len() == 2 {
                self.all_auto
                    .insert(format!("auto-{}", refs::slug(&key, false)));
            }
            if !self.skip_auto(e) && first_visible.insert(key.clone()) {
                order.push(key)
            }
        }
        let mut found = vec![];
        for key in order {
            let mut es = buckets.remove(&key).unwrap_or_default();
            if es.len() < 2 {
                continue;
            }
            let id = format!("auto-{}", refs::slug(&key, false));
            es.retain(|e| !self.skip_auto(e));
            if es.len() < 2 {
                continue;
            }
            self.found.insert(id.clone());
            if self.config.no_auto_groups || !saved.insert(id.clone()) {
                continue;
            }
            let mut g = Group {
                auto: true,
                hidden: hidden.contains(&id),
                id,
                members: es.iter().map(|e| e.id.clone()).collect(),
                ..Default::default()
            };
            g.spelled = self.spelling(&g);
            let label = |e: &Entry| e.default_name.as_ref().unwrap_or(&e.model.name).clone();
            g.name = label(es[0]);
            if g.name == es[0].model.id
                && let Some(e) = es.iter().find(|e| label(e) != e.model.id)
            {
                g.name = label(e)
            }
            if !g.spelled.is_empty() {
                let name = self.inputs.metadata.name(&g.spelled);
                if !name.is_empty() {
                    g.name = name
                } else if g.name == es[0].model.id {
                    g.name = g.spelled.clone()
                }
            }
            found.push(Arc::new(g));
        }
        self.groups.extend(found);
    }
    fn prune_missing(&self, g: &mut Group) {
        let pick = g.picked().to_owned();
        let gone = |m: &String| {
            !m.starts_with("group/")
                && !pattern::pattern(m)
                && m.split_once('/')
                    .is_some_and(|(p, _)| !self.providers.contains_key(p))
                && !(g.routing == "manual" && *m == pick)
                && !g.rules.iter().any(|r| r.targets().any(|t| t == m))
        };
        if !g.members.iter().any(gone) || g.patterns.is_empty() && g.members.iter().all(gone) {
            return;
        }
        g.members.retain(|m| !gone(m));
        g.off.retain(|m| !gone(m));
        g.fast.retain(|m| !gone(m));
        g.weights.retain(|m, _| !gone(m));
    }
}
