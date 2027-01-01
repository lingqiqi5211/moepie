use super::*;
pub(super) const MAX_DEPTH: usize = 8;
#[derive(Default)]
struct Walk {
    path: Vec<String>,
    via: Vec<Arc<Group>>,
    seen: HashMap<String, usize>,
    out: Vec<Member>,
    at: usize,
}
impl Snapshot {
    /// A dedicated decision endpoint accepts names beyond its catalog. Saved
    /// members keep this identity even when their provider is off or idle.
    pub fn decision(&self, p: &str, m: &str) -> bool {
        if let Some(&i) = self.providers.get(p)
            && catalog::decisions_only(&self.inputs.providers.providers[i])
        {
            return !m.trim().is_empty();
        }
        self.inputs
            .catalog
            .listing(p)
            .is_some_and(|l| l.decision(m).is_some())
    }
    /// Resolve a requested model. Unlike a saved route, a qualified request
    /// may also name an unlisted model on a routable provider.
    pub fn resolve(&self, id: &str) -> Option<(String, String)> {
        if let Some(e) = self.lookup(id) {
            return Some((e.provider.clone(), e.model.id.clone()));
        }
        if let Some((p, m)) = id.split_once('/')
            && self.routable.contains(p)
            && !m.is_empty()
        {
            return Some((p.into(), m.into()));
        }
        if let Some(&i) = self.bare.get(id) {
            let e = &self.models[i];
            return Some((e.provider.clone(), e.model.id.clone()));
        }
        Some((self.listed.get(id)?.clone()?, id.into()))
    }
    pub fn route(&self, id: &str) -> Option<(String, String)> {
        let id = id.trim();
        let id = id.strip_suffix("[1m]").unwrap_or(id);
        let (p, m) = self.resolve(id)?;
        if self
            .inputs
            .providers
            .get(&p)
            .is_some_and(|pr| !pr.models.is_empty())
            && self.lookup(&format!("{p}/{m}")).is_none()
            && !self.decision(&p, &m)
        {
            return None;
        }
        Some((p, m))
    }
    pub(super) fn expand(&self, g: &Group) -> Vec<Member> {
        let mut state = Walk::default();
        self.walk(g, &g.id, &mut state);
        state.out
    }
    fn walk(&self, g: &Group, root: &str, w: &mut Walk) {
        let picked = g.picked();
        for id in &g.members {
            if if g.routing == "manual" {
                id != picked || id.is_empty()
            } else {
                g.off.contains(id)
            } {
                continue;
            }
            w.path.push(id.clone());
            if let Some(gid) = self.group_id(id) {
                if gid != root
                    && w.via.len() < MAX_DEPTH
                    && !w.via.iter().any(|v| v.id == gid)
                    && let Some(sub) = self.group(&gid)
                    && !sub.disabled
                {
                    let mut next = sub.clone();
                    if next.routing.is_empty()
                        && !matches!(g.routing.as_str(), "" | "weight" | "order" | "manual")
                    {
                        Arc::make_mut(&mut next).routing.clone_from(&g.routing)
                    }
                    if next.routing == "manual" && !next.rules.is_empty() {
                        Arc::make_mut(&mut next).rules.clear()
                    }
                    w.via.push(next.clone());
                    self.walk(&next, root, w);
                    w.via.pop();
                }
            } else {
                self.leaf(g, id, w)
            }
            w.path.pop();
            if g.routing == "manual" {
                break;
            }
        }
    }
    fn leaf(&self, g: &Group, id: &str, w: &mut Walk) {
        let (base, effort) = self.member_effort(id);
        let Some((provider, model)) = self.route(base) else {
            return;
        };
        let key = member::suffix(&format!("{provider}/{model}"), &effort);
        let (effort, levels) = if effort.contains('+') {
            (
                String::new(),
                effort.split('+').map(str::to_owned).collect(),
            )
        } else {
            (effort, vec![])
        };
        let leaf = Member {
            id: w.path[0].clone(),
            path: w.path.clone(),
            via: w.via.clone(),
            provider,
            model,
            effort,
            levels,
            fast: g.fast.iter().any(|m| m == id),
            weight: g.weight(id),
            at: w.at,
            also: vec![],
        };
        w.at += 1;
        if let Some(&i) = w.seen.get(&key) {
            w.out[i].also.push(leaf)
        } else if !self
            .inputs
            .preferences
            .disabled(&leaf.provider, &leaf.model)
        {
            w.seen.insert(key, w.out.len());
            w.out.push(leaf)
        }
    }
}
