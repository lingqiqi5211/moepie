use super::*;
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
fn rank(s: &str) -> Option<usize> {
    EFFORTS.iter().position(|x| *x == s)
}
fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}
impl Rule {
    pub fn uses(&self) -> Vec<String> {
        self.targets().cloned().collect()
    }
    pub(super) fn targets(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.target)
            .filter(|s| !s.is_empty())
            .chain(&self.more)
    }
    pub(super) fn map_targets(&mut self, mut f: impl FnMut(&str) -> String) {
        let mut out = vec![];
        for id in self.targets() {
            let v = f(id);
            if !v.is_empty() && !out.contains(&v) {
                out.push(v)
            }
        }
        let mut ids = out.into_iter();
        self.target = ids.next().unwrap_or_default();
        self.more = ids.collect();
    }
    pub fn without(&self, id: &str) -> Option<Self> {
        let mut r = self.clone();
        r.map_targets(|s| if s == id { String::new() } else { s.into() });
        (!r.target.is_empty()).then_some(r)
    }
    pub(super) fn by_folder(&self) -> bool {
        !self.folders.is_empty() || !self.except_folders.is_empty()
    }
    fn contextual(&self) -> bool {
        self.time.is_some() || !self.agents.is_empty() || self.by_folder()
    }
    fn message(&self) -> bool {
        self.tokens > 0
            || self.images
            || !self.effort.is_empty()
            || !self.intent.is_empty()
            || self.compact
    }
    pub fn conditions(&self) -> Vec<String> {
        let mut out = vec![];
        if self.tokens > 0 {
            out.push(format!("tokens ≥ {}", self.tokens));
        }
        if self.images {
            out.push("images".into());
        }
        match self.effort.as_str() {
            "" => {}
            "on" => out.push("reasoning".into()),
            s => out.push(format!("effort ≥ {s}")),
        }
        if !self.agents.is_empty() {
            out.push(format!("agent {}", self.agents.join("|")));
        }
        if !self.intent.is_empty() {
            out.push(format!("intent {:?}", self.intent));
        }
        if self.compact {
            out.push("compacting".into());
        }
        if let Some(t) = &self.time {
            out.push(format!("time {}", t.text()));
        }
        for (label, dirs) in [
            ("folder", &self.folders),
            ("not folder", &self.except_folders),
        ] {
            if !dirs.is_empty() {
                out.push(format!("{label} {}", dirs.join("|")));
            }
        }
        out
    }
    pub(super) fn clean(&mut self, members: Option<&[String]>) -> Result<(), &'static str> {
        self.map_targets(|s| s.trim().into());
        self.effort = self.effort.trim().to_lowercase();
        self.use_effort = self.use_effort.trim().to_lowercase();
        self.intent = self.intent.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut agents = vec![];
        for a in &self.agents {
            let s = a.trim().to_string();
            if !s.is_empty() && !agents.contains(&s) {
                agents.push(s)
            }
        }
        self.agents = agents.iter().map(|s| s.to_lowercase()).collect();
        folder::clean(&mut self.folders)?;
        folder::clean(&mut self.except_folders)?;
        if let Some(w) = &mut self.time {
            w.clean()?;
        }
        if self.target.is_empty()
            || members.is_some_and(|ids| self.targets().any(|x| !ids.contains(x)))
        {
            return Err("expected a group member");
        }
        if self.tokens < 0 {
            return Err("negative token count");
        }
        if !matches!(self.effort.as_str(), "" | "on") && rank(&self.effort).is_none()
            || !self.use_effort.is_empty() && rank(&self.use_effort).is_none()
        {
            return Err("invalid reasoning effort");
        }
        if self.intent.chars().count() > 200 {
            return Err("intent exceeds 200 characters");
        }
        if !self.contextual() && !self.message() {
            return Err("missing condition");
        }
        if self.pause && (!self.more.is_empty() || self.message() || !self.use_effort.is_empty()) {
            return Err("a pause needs one target and only time, agent or folder conditions");
        }
        Ok(())
    }
    fn in_context(&self, q: &RuleRequest) -> bool {
        let under = |s: &String| folder::under(&q.folder, s, &q.home);
        self.time.as_ref().is_none_or(|t| t.holds(q.at))
            && (self.agents.is_empty() || self.agents.contains(&q.agent.to_lowercase()))
            && (self.folders.is_empty() || self.folders.iter().any(under))
            && !self.except_folders.iter().any(under)
    }
    pub fn matches(&self, q: &RuleRequest) -> bool {
        (self.intent.is_empty() || same(&self.intent, &q.intent)) && self.matches_besides_intent(q)
    }
    pub fn matches_besides_intent(&self, q: &RuleRequest) -> bool {
        !self.pause
            && (self.contextual() || self.message())
            && (self.tokens <= 0 || q.tokens >= self.tokens)
            && (!self.images || q.images)
            && (!self.compact || q.compact)
            && self.in_context(q)
            && match self.effort.as_str() {
                "" => true,
                "on" => q.thinking || !q.effort.is_empty(),
                s => rank(&q.effort) >= rank(s),
            }
    }
    pub fn pauses(&self, q: &RuleRequest) -> bool {
        self.pause && self.contextual() && self.in_context(q)
    }
}
impl Group {
    pub fn ruled(&self) -> bool {
        self.rules.iter().any(|r| !r.pause) || self.effort == "auto"
    }
    pub fn live(&self) -> &[Rule] {
        if self.routing == "manual" {
            &[]
        } else {
            &self.rules
        }
    }
    pub fn match_rule(&self, q: &RuleRequest) -> Option<usize> {
        self.live().iter().position(|r| r.matches(q))
    }
    pub fn then_uses(&self, q: &RuleRequest, start: usize, skip: &[String]) -> Vec<String> {
        let mut out = vec![];
        for id in self
            .live()
            .iter()
            .skip(start)
            .filter(|r| r.matches(q))
            .flat_map(Rule::targets)
        {
            if !skip.contains(id) && !out.contains(id) {
                out.push(id.clone())
            }
        }
        out
    }
    pub fn intents(&self, q: &RuleRequest) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for r in self.live().iter().filter(|r| r.matches_besides_intent(q)) {
            if r.intent.is_empty() {
                break;
            }
            if !out.iter().any(|s| same(s, &r.intent)) {
                out.push(r.intent.clone());
            }
        }
        out
    }
    pub fn pauses_by_folder(&self, ms: &[Member]) -> bool {
        std::iter::once(self)
            .chain(ms.iter().flat_map(|m| m.via.iter().map(Arc::as_ref)))
            .any(|g| g.live().iter().any(|r| r.pause && r.by_folder()))
    }
    fn paused(&self, m: &Member, q: &RuleRequest) -> Option<Paused> {
        for (d, g) in std::iter::once(self)
            .chain(m.via.iter().map(Arc::as_ref))
            .enumerate()
        {
            let id = m.path.get(d)?;
            for (i, r) in g.live().iter().enumerate() {
                if (id == &r.target
                    || !r.target.starts_with("group/") && m.path.last() == Some(&r.target))
                    && r.pauses(q)
                {
                    return Some(Paused {
                        member: m.spelled(),
                        group: if d == 0 { String::new() } else { g.id.clone() },
                        rule: i + 1,
                        target: r.target.clone(),
                        when: r.conditions(),
                        by_folder: r.by_folder(),
                        folder: if r.by_folder() {
                            q.folder.clone()
                        } else {
                            String::new()
                        },
                    });
                }
            }
        }
        None
    }
    pub fn paused_out(&self, ms: &[Member], q: &RuleRequest) -> (Vec<Member>, Vec<Paused>) {
        let (mut kept, mut paused) = (vec![], vec![]);
        for m in ms {
            if let Some(hit) = self.paused(m, q) {
                paused.push(hit)
            } else {
                kept.push(m.clone())
            }
        }
        (kept, paused)
    }
}
