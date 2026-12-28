//! Assemble small borrowed pools for the core scheduler. No credential that
//! failed scope checks reaches sorting, status explanations or strict restore.
use super::*;
use routes::{Pool, Timestamp, groups::Paused};
use std::collections::HashSet;

pub(crate) fn setting<T: serde::de::DeserializeOwned + Default>(
    p: &ProviderSettings,
    key: &str,
) -> T {
    p.routing
        .get(key)
        .or_else(|| p.billing.get(key))
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default()
}

struct Slot {
    key: String,
    credential: Credential,
    skip: Option<Skip>,
    detail: String,
    until: Option<i64>,
    window: Option<(f64, u8)>,
    free: bool,
    weight: i32,
}
impl Slot {
    fn new(key: String, credential: Credential, weight: i32) -> Self {
        Self {
            key,
            credential,
            weight,
            skip: None,
            detail: String::new(),
            until: None,
            window: None,
            free: false,
        }
    }
    fn exclude(&mut self, reason: Skip, detail: &str) {
        self.skip = Some(reason);
        self.detail = detail.into();
    }
    fn core<'a>(&'a self, work: &'a Expansion<'_>) -> routes::Candidate<'a> {
        let mut c = routes::Candidate {
            key: &self.key,
            skip: self.skip,
            free: self.free,
            weight: self.weight,
            allowance: work.view.readings.allowances.get(&self.key),
            busy: work.view.readings.busy.contains(&self.key),
            ..Default::default()
        };
        match &self.credential {
            Credential::Key(k) => {
                c.protocol = k.protocol;
                c.native = k.protocol.is_none_or(|p| p == work.protocol);
            }
            Credential::Account { agent, .. } => {
                c.agent = agent;
                c.spend_credits = !work
                    .view
                    .readings
                    .caps
                    .get(&self.key)
                    .is_some_and(|c| c.no_credits);
                c.credits_last = work.view.readings.credits_last.contains(&self.key)
                    && c.allowance.is_some_and(Allowance::on_credits);
            }
            Credential::None => {}
        }
        c
    }
}

#[derive(Default)]
struct Bundle {
    routing: String,
    max_accounts: usize,
    sink: bool,
    slots: Vec<Slot>,
}
impl Bundle {
    // perKeyEvery uses the provider's original endpoints once when every
    // active key specifies a protocol with no URL. Keep the same key ID.
    fn restore_endpoint(&mut self) {
        if !self
            .slots
            .iter()
            .all(|s| matches!(s.skip, Some(Skip::Disabled | Skip::Unavailable)))
        {
            return;
        }
        if let Some(slot) = self
            .slots
            .iter_mut()
            .find(|s| s.skip == Some(Skip::Unavailable))
            && let Credential::Key(key) = &mut slot.credential
        {
            key.protocol = None;
            slot.skip = None;
            slot.detail.clear();
        }
    }

    fn pool<'a>(&'a self, work: &'a Expansion<'_>) -> Pool<'a> {
        Pool {
            routing: &self.routing,
            max_accounts: self.max_accounts,
            sink: self.sink,
            candidates: self.slots.iter().map(|s| s.core(work)).collect(),
        }
    }
}

#[derive(Default)]
struct Output {
    core: routes::Plan,
    left: Vec<LeftOut>,
    unlisted: Vec<Candidate>,
    capped: Vec<Candidate>,
    held: Vec<Candidate>,
    credentials: HashMap<String, Credential>,
    fallback: HashSet<(String, String)>,
    places: HashMap<String, usize>,
}

// Hold only the current request's authorized pools while a rule can still
// suspend planning. The public plan never owns them.
struct PendingGroup<'a> {
    group: &'a Group,
    members: Vec<Member>,
    bundles: HashMap<usize, Bundle>,
    kept: Option<(usize, String)>,
}

pub(super) struct Expansion<'a> {
    pub pin: Option<pin::Pin<'a>>,
    pub stopped: Vec<Candidate>,
    pub ruled: bool,
    pub owner: Option<affinity::Answer>,
    pending: Option<PendingGroup<'a>>,
    pub generation: &'a Generation,
    pub view: &'a View<'a>,
    pub facts: RuleRequest,
    protocol: Protocol,
    root: Option<&'a Group>,
    output: Output,
    pub denied: bool,
    pub paused: Vec<Paused>,
    pub strict_held: bool,
}

fn direct_member(provider: String, model: String) -> Member {
    let id = format!("{provider}/{model}");
    Member {
        path: vec![id.clone()],
        id,
        provider,
        model,
        weight: 1,
        ..Default::default()
    }
}

impl<'a> Expansion<'a> {
    pub fn new(
        generation: &'a Generation,
        view: &'a View<'a>,
        protocol: Protocol,
        facts: RuleRequest,
    ) -> Self {
        Self {
            generation,
            view,
            protocol,
            facts,
            pin: None,
            stopped: Vec::new(),
            ruled: false,
            owner: None,
            pending: None,
            root: None,
            output: Output::default(),
            denied: false,
            paused: vec![],
            strict_held: false,
        }
    }
    pub fn decision(&self, m: &Member) -> bool {
        self.generation
            .catalog
            .listing(&m.provider)
            .is_some_and(|l| l.decision(&m.model).is_some())
    }
    pub fn direct(&self, target: &str, name: &str) -> Result<Member, NoRoute> {
        let groups = &self.generation.groups;
        let Some((p, m)) = groups.resolve(target) else {
            return Err(explain::unknown(self, target, name));
        };
        let member = direct_member(p, m);
        if self
            .view
            .identity
            .is_some_and(|id| !id.allows_member(groups, &member))
        {
            return Err(explain::denied(false));
        }
        if groups.model_disabled(&member.provider, &member.model) {
            return Err(explain::disabled(groups, self.view, name, &member));
        }
        if self.decision(&member) {
            return Err(explain::decision_model(name, self.view));
        }
        Ok(member)
    }
    fn allows(&mut self, m: &Member, id: &str) -> bool {
        let Some(key) = self.view.identity else {
            return true;
        };
        let groups = &self.generation.groups;
        if key.allows_candidate(groups, self.root, m, id) {
            return true;
        }
        // A model outside scope (including a fallback) is invisible. Only a
        // credential behind an allowed model can cause an account denial.
        self.denied |=
            self.root.is_some_and(|g| key.names_group(groups, g)) || key.allows_member(groups, m);
        false
    }
    fn bundle(&mut self, m: &Member) -> Bundle {
        let p = &self.view.directory.providers[&m.provider];
        let max_accounts = setting::<Option<usize>>(p, "maxAccounts").unwrap_or_else(|| {
            self.view
                .readings
                .plugin_max_accounts
                .get(&p.id)
                .copied()
                .unwrap_or_default()
        });
        let mut b = Bundle {
            routing: setting(p, "routing"),
            max_accounts,
            sink: setting::<bool>(p, "sink")
                || !setting::<bool>(p, "noSink") && self.view.planning.defaults.sink,
            slots: vec![],
        };
        let logins = self.view.readings.accounts.get(&p.id);
        if let Some(accounts) = logins {
            for account in accounts {
                if self.allows(m, &account.id) {
                    b.slots.push(self.account(m, account));
                }
            }
        } else if !p.account_only && !p.keys.is_empty() {
            for k in &p.keys {
                if self.allows(m, &k.id) {
                    b.slots.push(self.key(m, p, k));
                }
            }
            b.restore_endpoint();
        } else if self.allows(m, "") && p.ready(self.view.planning.now) {
            b.slots.push(Slot::new(p.id.clone(), Credential::None, 1));
        }
        if setting::<bool>(p, "countFree")
            || self
                .generation
                .groups
                .lookup(&format!("{}/{}", m.provider, m.model))
                .is_some_and(|entry| entry.model.free || entry.zen_free)
        {
            for s in &mut b.slots {
                s.free = true;
            }
        }
        // Preserve eligible key IDs for strict owners and account pins. Only
        // the client-facing explanation combines holds by provider.
        if logins.is_none()
            && !b.slots.is_empty()
            && let Some(budget) = self.view.readings.budgets.get(&p.id)
        {
            let now = self.view.planning.now.as_millisecond();
            if budget.limit > 0.
                && (budget.unread
                    || budget.renew_ms.is_none_or(|t| t > now)
                        && budget.spent + budget.flight >= budget.limit)
            {
                let (reason, until) = if budget.unread {
                    ("budget unread", Some(now.saturating_add(60_000)))
                } else {
                    ("budget", budget.renew_ms)
                };
                // Hold the keys that would have served. Scheduler::split tries
                // the next tier once they are out, so take that one out too,
                // each key keeping its own reason.
                let tier = |s: &Slot| match s.skip {
                    None => Some(0),
                    Some(Skip::Unlisted) => Some(1),
                    Some(Skip::Planless) => Some(2),
                    _ => None,
                };
                let serving = b.slots.iter().filter_map(tier).min();
                for slot in &mut b.slots {
                    match (tier(slot), slot.skip) {
                        (t, _) if t.is_some() && t == serving => {
                            slot.exclude(Skip::Capped, reason);
                            slot.until = until;
                        }
                        (_, Some(Skip::Unlisted)) => slot.skip = Some(Skip::Held),
                        (_, Some(Skip::Planless)) => slot.skip = Some(Skip::Unavailable),
                        _ => (),
                    }
                }
            }
        }
        b
    }
    fn key(&self, m: &Member, p: &ProviderSettings, k: &ProviderKey) -> Slot {
        let mut slot = Slot::new(
            format!("{}#{}", p.id, k.id),
            Credential::Key(k.clone()),
            k.effective_weight().into(),
        );
        let entry = self
            .generation
            .groups
            .lookup(&format!("{}/{}", p.id, m.model));
        let own = entry.map_or(&m.model, |e| &e.original);
        if !k.enabled_at(self.view.planning.now) {
            slot.exclude(Skip::Disabled, "key disabled");
            slot.until = k
                .off_until
                .as_ref()
                .and_then(|s| s.parse::<Timestamp>().ok())
                .map(|t| t.as_millisecond());
        } else if barred(&k.models, &m.model, own) {
            slot.exclude(Skip::Held, "barred");
        } else if k.protocol.is_some() && {
            let e = p.endpoints_for(k);
            [e.chat, e.responses, e.anthropic, e.gemini]
                .iter()
                .all(Option::is_none)
        } {
            slot.exclude(Skip::Unavailable, "no endpoint for key protocol");
        } else if let Some(list) = self.generation.catalog.listing(&p.id) {
            if k.models.as_ref().is_none_or(Vec::is_empty)
                && list
                    .plan_models
                    .get(&k.id)
                    .is_some_and(|ids| !ids.iter().any(|id| id.eq_ignore_ascii_case(own)))
            {
                slot.exclude(Skip::Planless, "not in plan");
            } else if entry.is_some_and(|e| !list.serves(k, e)) {
                slot.exclude(Skip::Unlisted, "not listed");
            }
        }
        slot
    }
    fn account(&self, m: &Member, a: &Account) -> Slot {
        let key = format!("{}@{}", m.provider, a.id.to_lowercase());
        let mut slot = Slot::new(
            key,
            Credential::Account {
                id: a.id.clone(),
                agent: a.agent.clone(),
                user: a.user.clone(),
            },
            a.weight,
        );
        let now = self.view.planning.now;
        let own = self
            .generation
            .groups
            .lookup(&format!("{}/{}", m.provider, m.model))
            .map_or(&m.model, |e| &e.original);
        let review = a.agent == "codex" && m.model.eq_ignore_ascii_case("codex-auto-review");
        slot.free = review && !a.plan.trim().eq_ignore_ascii_case("free");
        if a.disabled {
            slot.exclude(Skip::Disabled, "account disabled");
        } else if !a.current(now.as_millisecond()) {
            slot.exclude(Skip::Disabled, "account expired");
        } else if !a.permits(&m.model, own) {
            slot.exclude(Skip::Held, "barred");
        } else if let Some(cap) = self.view.readings.caps.get(&slot.key) {
            let allowance = self.view.readings.allowances.get(&slot.key);
            cap.check(&mut slot, allowance, &m.model, now);
        }
        if slot.skip.is_none() && a.listed.as_ref().is_some_and(|ids| !ids.contains(own)) {
            slot.exclude(Skip::Unlisted, "not listed");
        }
        slot
    }

    pub fn provider(&mut self, scheduler: &mut Scheduler, m: &Member, p: &ProviderSettings) {
        self.add(scheduler, None, std::slice::from_ref(m), false);
        let capped = self.output.core.rows.is_empty()
            && self.output.left.iter().any(|l| l.reason == Skip::Capped);
        if capped && setting::<bool>(p, "capStop") {
            return;
        }
        let mut seen = HashSet::from([m.id.clone()]);
        let ids = self.generation.groups.fallback_ids(&p.id);
        let own = setting::<Vec<String>>(p, "fallback").len().min(ids.len());
        for id in &ids[..own] {
            self.fallback(scheduler, id, &mut seen);
        }
        let ordinary_cap = self
            .output
            .left
            .iter()
            .any(|l| l.reason == Skip::Capped && l.detail != "credits");
        if ordinary_cap && self.output.core.rows.is_empty() {
            for id in self.generation.groups.groups_after(&m.id) {
                self.fallback(scheduler, &id, &mut seen);
            }
        }
        for id in &ids[own..] {
            self.fallback(scheduler, id, &mut seen);
        }
    }
    fn fallback(&mut self, scheduler: &mut Scheduler, id: &str, seen: &mut HashSet<String>) {
        let groups = &self.generation.groups;
        if let Some((g, ms)) = groups.find(id) {
            let unique: Vec<_> = ms
                .iter()
                .filter(|m| !seen.contains(&format!("{}/{}", m.provider, m.model)))
                .cloned()
                .collect();
            self.add(scheduler, Some(g), &unique, true);
            for m in unique {
                if self
                    .output
                    .fallback
                    .contains(&(m.provider.clone(), m.model.clone()))
                {
                    seen.insert(format!("{}/{}", m.provider, m.model));
                }
            }
        } else if let Some((p, m)) = groups.route(id)
            && !groups.model_disabled(&p, &m)
            && seen.insert(format!("{p}/{m}"))
        {
            self.add(scheduler, None, &[direct_member(p, m)], true);
        }
    }
    fn authorized(&mut self, ms: &[Member]) -> (Vec<Member>, HashMap<usize, Bundle>) {
        // Filter before even a paused rule can add an unauthorized name.
        let groups = &self.generation.groups;
        let mut bundles = HashMap::new();
        let mut members = vec![];
        for m in ms {
            if self.decision(m) || groups.model_disabled(&m.provider, &m.model) {
                continue;
            }
            let b = self.bundle(m);
            if b.slots.is_empty() {
                continue;
            }
            for s in &b.slots {
                self.output
                    .credentials
                    .entry(s.key.clone())
                    .or_insert_with(|| s.credential.clone());
            }
            bundles.insert(m.at, b);
            members.push(m.clone());
        }
        (members, bundles)
    }
    pub fn add(
        &mut self,
        scheduler: &mut Scheduler,
        g: Option<&'a Group>,
        ms: &[Member],
        fallback: bool,
    ) {
        if ms.is_empty() {
            return;
        }
        if !fallback {
            self.root = g;
        }
        let (members, bundles) = self.authorized(ms);
        let Some(first) = members.first() else {
            return;
        };
        let input = &self.view.planning;
        let work: &Self = self;
        let defer =
            self.ruled && self.view.session.is_some() && input.mode == routes::Mode::Advance;
        let mut plan = if let Some(group) = g {
            let preview = Planning {
                mode: routes::Mode::Peek,
                ..*input
            };
            scheduler.group(
                routes::GroupSelection {
                    group,
                    members: &members,
                },
                &self.facts,
                if defer { &preview } else { input },
                |m| bundles[&m.at].pool(work),
            )
        } else {
            scheduler.provider(first, bundles[&first.at].pool(self), input)
        };
        let paused: HashSet<_> = plan
            .out
            .iter()
            .filter(|s| s.reason == Skip::Paused)
            .map(|s| s.member.at)
            .collect();
        for m in &members {
            if paused.contains(&m.at) {
                continue;
            }
            if fallback {
                self.output
                    .fallback
                    .insert((m.provider.clone(), m.model.clone()));
            } else if g.is_some() {
                let n = self.output.places.len() + 1;
                self.output.places.entry(m.id.clone()).or_insert(n);
            }
        }
        // Check omitted paths before reporting a full pause. Their names
        // never enter the diagnostic, even when they too are paused.
        if !fallback
            && !plan.paused.is_empty()
            && (members.len() == ms.len()
                || g.is_some_and(|group| group.paused_out(ms, &self.facts).0.is_empty()))
        {
            self.paused = plan.paused;
        }
        for skipped in plan.out {
            self.defer(scheduler, &bundles[&skipped.member.at], skipped);
        }
        if fallback && let Some(group) = g {
            let shared = Arc::new(group.clone());
            for r in &mut plan.rows {
                r.member.via.insert(0, shared.clone());
                r.member.path.insert(0, format!("group/{}", group.id));
            }
        }
        self.output.core.rows.append(&mut plan.rows);
        if defer && let Some(group) = g {
            self.pending = Some(PendingGroup {
                group,
                members,
                bundles,
                kept: None,
            });
        }
    }
    pub fn retain_for_advance(&mut self, kept: Option<usize>, order: &[Candidate]) {
        if let Some(pending) = &mut self.pending
            && let Some(i) = kept
        {
            let row = &order[i].row;
            pending.kept = Some((row.member.at, row.key.clone()));
        }
    }
    // Repeat only the scheduler pass, under the same exclusive borrow. Its
    // Advance rows carry the probe/weight bookkeeping absent from a preview.
    pub fn advance(&mut self, scheduler: &mut Scheduler, decision: &affinity::Decision) {
        let Some(p) = self.pending.take() else { return };
        let plan = scheduler.group(
            routes::GroupSelection {
                group: p.group,
                members: &p.members,
            },
            &self.facts,
            &self.view.planning,
            |m| p.bundles[&m.at].pool(self),
        );
        // A later rule can cancel the original affinity choice.
        if decision.kept.is_some()
            && let Some((at, key)) = p.kept
            && let Some(i) = plan
                .rows
                .iter()
                .position(|r| r.member.at == at && r.key == key)
        {
            scheduler.kept(&plan, i);
        }
    }
    fn defer(&mut self, scheduler: &Scheduler, b: &Bundle, s: routes::Skipped) {
        let mut left = left(&s);
        if let Some(slot) = b.slots.iter().find(|c| c.key == s.key) {
            left.detail.clone_from(&slot.detail);
            left.until_ms = slot.until;
            left.window = slot.window;
            if s.reason == Skip::Disabled
                && self
                    .pin
                    .as_ref()
                    .is_some_and(|pin| pin.stopped(&s.member.provider, &s.key, &slot.credential))
            {
                self.stopped.push(self.candidate(scheduler.row(
                    &s.member,
                    &slot.core(self),
                    &b.routing,
                    &self.view.planning,
                )));
            } else if matches!(s.reason, Skip::Unlisted | Skip::Capped) {
                let row =
                    scheduler.row(&s.member, &slot.core(self), &b.routing, &self.view.planning);
                let c = self.candidate(row);
                match slot.detail.as_str() {
                    "credits" | "budget" | "budget unread" => self.output.held.push(c),
                    "not listed" => self.output.unlisted.push(c),
                    _ => self.output.capped.push(c),
                }
            }
        }
        self.output.left.push(left);
    }
    pub fn candidate(&self, row: PlanRow) -> Candidate {
        let m = &row.member;
        let provider = self.view.directory.providers[&m.provider].clone();
        let defaults = self.view.planning.defaults;
        let mut policy = self.root.map_or_else(
            || Policy {
                first_token: if provider.options.first_token_seconds == 0 {
                    defaults.first_token
                } else {
                    provider.options.first_token_seconds as i32
                },
                patience: patience(provider.options.patience_seconds, defaults.patience),
                sink: setting::<bool>(&provider, "sink")
                    || defaults.sink && !setting::<bool>(&provider, "noSink"),
            },
            |g| g.policy(defaults),
        );
        for g in &m.via {
            if g.first_token != 0 {
                policy.first_token = g.first_token;
            }
            if g.patience != 0 {
                policy.patience = patience(g.patience, 0);
            }
        }
        Candidate {
            provider,
            credential: self.output.credentials[&row.key].clone(),
            policy,
            fallback: self
                .output
                .fallback
                .contains(&(m.provider.clone(), m.model.clone())),
            place: self.output.places.get(&m.id).copied().unwrap_or_default(),
            row,
        }
    }
    pub fn finish(&mut self, result: &mut Plan) {
        self.output.core.rest_last();
        result.order = std::mem::take(&mut self.output.core.rows)
            .into_iter()
            .map(|r| self.candidate(r))
            .collect();
        result.left = std::mem::take(&mut self.output.left);
        result.unlisted = std::mem::take(&mut self.output.unlisted);
    }
    pub fn filter_owners(&mut self, eligible: impl Fn(&Candidate) -> bool) {
        self.output.capped.retain(&eligible);
        self.output.held.retain(eligible);
    }
    pub fn has_deferred_reader(&self) -> bool {
        !self.output.capped.is_empty() || !self.output.held.is_empty()
    }
    pub fn strict(&mut self, result: &mut Plan) {
        let Some(owner) = self.owner.as_ref() else {
            return;
        };
        match owner.strict(&result.order, &self.output.capped, &self.output.held) {
            affinity::Strict::Ordinary => {}
            affinity::Strict::Restore(indices) => {
                for i in indices.into_iter().rev() {
                    let c = self.output.capped.remove(i);
                    result.left.retain(|l| {
                        l.key != c.row.key
                            || l.model != c.row.member.model
                            || l.reason != Skip::Capped
                    });
                    result.order.insert(0, c);
                }
            }
            affinity::Strict::Held(i) => {
                let key = &self.output.held[i].row.key;
                result.order.clear();
                result
                    .left
                    .retain(|l| &l.key == key && l.reason == Skip::Capped);
                self.strict_held = result.left.iter().any(|l| l.detail == "credits");
            }
        }
    }
    pub fn probe(&self, result: &mut Plan) {
        if result
            .order
            .iter()
            .filter(|c| c.row.rest.is_some())
            .take(2)
            .count()
            < 2
        {
            return;
        }
        let mut p = rows(result);
        p.probe_one();
        for s in p.out {
            let mut l = left(&s);
            if let Some(r) = self.view.planning.rests.active(
                moepie_core::outage::Target {
                    key: &l.key,
                    model: &l.model,
                    ..Default::default()
                },
                self.view.planning.now,
            ) {
                l.until_ms = Some(r.until.as_millisecond());
                l.detail = format!("{:?}", r.reason);
            }
            result.left.push(l);
        }
        result.order = p.rows.into_iter().map(|r| self.candidate(r)).collect();
    }
    pub fn credential(&self, key: &str) -> Option<&Credential> {
        self.output.credentials.get(key)
    }
}

pub(super) fn rows(result: &mut Plan) -> routes::Plan {
    routes::Plan {
        rows: result.order.drain(..).map(|c| c.row).collect(),
        ..Default::default()
    }
}
fn patience(n: i32, default: i32) -> u32 {
    match if n == 0 { default } else { n } {
        0 => 60,
        value => value.clamp(0, 240) as u32,
    }
}

impl Cap {
    fn check(&self, slot: &mut Slot, allowance: Option<&Allowance>, model: &str, now: Timestamp) {
        let limited =
            (1..100).contains(&self.percent) || self.windows.values().any(|n| (1..100).contains(n));
        if !self.no_credits && (!limited || slot.free) {
            return;
        }
        let mut unknown = false;
        let mut capped = false;
        let mut reading = Allowance::default();
        for limit in allowance.into_iter().flat_map(|a| &a.limits) {
            let percent = self
                .windows
                .get(&limit.name.trim().to_lowercase())
                .copied()
                .filter(|n| *n > 0)
                .unwrap_or(self.percent);
            let credits = slot.free || !(1..100).contains(&percent);
            if credits && !self.no_credits {
                continue;
            }
            let threshold = if credits { 100 } else { percent };
            if limit.used < f64::from(threshold) {
                continue;
            }
            // Delegate expiry and per-model matching to the allowance module.
            reading.limits.clear();
            reading.limits.push(limit.clone());
            let used = reading.for_model(model, now).0;
            if used < f64::from(threshold) {
                continue;
            }
            capped |= !credits;
            if slot.window.is_none_or(|(u, _)| used > u) {
                slot.window = Some((used, threshold));
            }
            if let Some(t) = limit.resets {
                slot.until = slot.until.max(Some(t.as_millisecond()));
            } else {
                unknown = true;
            }
        }
        if unknown {
            slot.until = None;
        }
        if slot.window.is_some() {
            slot.exclude(Skip::Capped, if capped { "usage cap" } else { "credits" });
        } else if !self.unread.is_empty() {
            slot.exclude(Skip::Capped, "usage unread");
        }
    }
}
