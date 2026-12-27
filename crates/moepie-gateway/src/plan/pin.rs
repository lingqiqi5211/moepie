//! Select only within the authorized plan. Naming a stopped credential is a
//! one-request exception and never enables it in the scheduler or provider.
use super::*;
use crate::own::accounts::{Item, Scope};
use explain::error;

const HEADER: &str = "X-Magpie-Account";
const STOP: &str = "; no other account is tried in its place";

// Path escapes, not form data. '+' is literal and a bad escape invalidates
// the entire decoding, including any otherwise valid prefix.
fn decoded(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return None;
    }
    let mut bytes = raw.bytes();
    let mut out = Vec::with_capacity(raw.len());
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    Some(String::from_utf8(out).ok()?.trim().to_owned())
}

// Resolve before visibility, eligibility and cooldown checks. A hidden or
// resting provider must never transfer its pin to a different provider.
enum Prefix<'a> {
    Name,
    Provider(&'a str),
    Internal,
    Ambiguous,
}
fn prefix<'a>(want: &str, view: &'a View<'a>) -> Prefix<'a> {
    let directory = view.directory;
    // Check actual keys before splitting an ID containing '/'. A provider
    // name alone is also a perfectly valid local part of an email address.
    if want.contains(['@', '#']) {
        let mut internal = directory.providers.values().filter(|p| {
            let Some(tail) = want.strip_prefix(&p.id) else {
                return false;
            };
            if let Some(id) = tail.strip_prefix('@') {
                return view
                    .readings
                    .accounts
                    .get(&p.id)
                    .is_some_and(|rows| rows.iter().any(|a| a.id.to_lowercase() == id));
            }
            tail.strip_prefix('#')
                .is_some_and(|id| p.keys.iter().any(|k| k.id == id))
        });
        if internal.next().is_some() {
            return if internal.next().is_none() {
                Prefix::Internal
            } else {
                Prefix::Ambiguous
            };
        }
    }
    let Some((p, id)) = want.split_once('/') else {
        return Prefix::Name;
    };
    if id.trim().is_empty() {
        return Prefix::Name;
    }
    if let Some(exact) = directory.providers.get(p) {
        return Prefix::Provider(&exact.id);
    }
    let mut matches = directory
        .providers
        .keys()
        .filter(|s| s.eq_ignore_ascii_case(p));
    match (matches.next(), matches.next()) {
        (None, _) => Prefix::Name,
        (Some(only), None) => Prefix::Provider(only),
        _ => Prefix::Ambiguous,
    }
}

pub(super) struct Pin<'a> {
    prefix: Prefix<'a>,
    want: String,
    view: &'a View<'a>,
    scope: Scope<'a>,
    held: bool,
}

fn stable(c: &Credential, id: &str) -> bool {
    match c {
        // Match the account library's uniqueness rule, keeping the stored ID intact.
        Credential::Account { id: actual, .. } => actual.to_lowercase() == id.to_lowercase(),
        Credential::Key(k) => k.legacy_fingerprint().eq_ignore_ascii_case(id),
        Credential::None => false,
    }
}

impl<'a> Pin<'a> {
    pub fn new(raw: &str, g: &'a Generation, view: &'a View<'a>) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let who = view.identity.filter(|w| w.restricted() || w.limited());
        let want = decoded(raw).unwrap_or_else(|| raw.into());
        Some(Self {
            prefix: prefix(&want, view),
            want,
            view,
            scope: Scope::new(g, who),
            held: who.is_some(),
        })
    }
    fn item<'b>(&'b self, provider: &str, c: &'b Credential) -> Option<Item<'b>> {
        match c {
            Credential::None => None,
            Credential::Key(k) => Some(Item::Key(k)),
            Credential::Account { id, .. } => self
                .view
                .readings
                .accounts
                .get(provider)?
                .iter()
                .find(|a| &a.id == id)
                .map(Item::Login),
        }
    }
    fn matches(&self, provider: &str, key: &str, c: &Credential) -> bool {
        let want = self.want.as_str();
        match self.prefix {
            Prefix::Internal => return key == want,
            Prefix::Provider(p) => {
                return p == provider
                    && want
                        .split_once('/')
                        .is_some_and(|(_, id)| stable(c, id.trim()));
            }
            Prefix::Ambiguous => return false,
            Prefix::Name => (),
        }
        let name = match c {
            Credential::Account { user, .. } => user.as_str(),
            Credential::Key(k) => k.label.as_deref().unwrap_or_default(),
            Credential::None => return false,
        };
        if !name.is_empty() && want.to_lowercase() == name.to_lowercase() {
            return true;
        }
        !want.contains('/') && !want.is_empty() && stable(c, want)
            || provider == want
                && matches!(c, Credential::Key(k) if k.enabled_at(self.view.planning.now))
                && self.view.directory.providers[provider]
                    .enabled_keys(self.view.planning.now)
                    .take(2)
                    .count()
                    == 1
    }
    pub fn stopped(&self, provider: &str, key: &str, c: &Credential) -> bool {
        if !self.matches(provider, key, c) {
            return false;
        }
        let now = self.view.planning.now;
        match self.item(provider, c) {
            Some(Item::Login(a)) => {
                a.test_off && a.expires_ms.is_none_or(|t| t > now.as_millisecond())
            }
            Some(Item::Key(k)) => !k.enabled_at(now),
            None => false,
        }
    }
    fn told(&self, provider: &str, c: &Credential) -> bool {
        !self.held
            || self
                .item(provider, c)
                .is_some_and(|i| self.scope.tells(provider, i))
    }
    fn name(&self, provider: &str, c: &Credential) -> String {
        if !self.told(provider, c) {
            return "the requested account".into();
        }
        self.item(provider, c)
            .map(Item::label)
            .unwrap_or_else(|| provider.into())
    }
    fn missing(&self, work: &Expansion<'_>, result: &Plan) -> NoRoute {
        let mut have = vec![];
        let ordered = result
            .order
            .iter()
            .map(|c| (c.provider.id.as_str(), &c.credential));
        let left = result
            .left
            .iter()
            .filter(|l| {
                !matches!(
                    l.reason,
                    Skip::Disabled | Skip::Unavailable | Skip::Planless
                )
            })
            .filter_map(|l| Some((l.provider.as_str(), work.credential(&l.key)?)));
        for (provider, c) in ordered.chain(left) {
            if !self.told(provider, c) {
                continue;
            }
            let Some(item) = self.item(provider, c) else {
                continue;
            };
            let label = item.label();
            let shown = match item {
                Item::Key(k) if k.label.as_deref().is_none_or(str::is_empty) => {
                    crate::own::accounts::pin(provider, &k.legacy_fingerprint())
                }
                Item::Login(a) if !a.user.is_empty() && a.user != label => {
                    format!("{} ({label})", a.user)
                }
                _ => label,
            };
            if !shown.is_empty() {
                have.push(shown);
            }
        }
        // A budget can move a credential from order to left. That must not
        // change the visible list in a missing-account response.
        have.sort_unstable();
        have.dedup();
        let echo = !self.held
            || self.view.identity.is_some_and(|w| w.quotas) && !self.want.contains(['#', '@']);
        let asked = if echo {
            format!(" {:?}", self.want)
        } else {
            String::new()
        };
        let mut msg = format!("{HEADER}: no account{asked} serves this model");
        if !have.is_empty() {
            msg += &format!("; its accounts are {}", have.join(", "));
        }
        error(404, msg)
    }
    fn barred(&self, provider: &str, model: &str, c: &Credential) -> NoRoute {
        let name = self.name(provider, c);
        if self.held {
            return error(
                400,
                format!("{HEADER}: {name}'s own list of models in magpie leaves out this model"),
            );
        }
        error(
            400,
            format!(
                "{HEADER}: {name}'s own list of models in magpie leaves out {model}. Add it in Providers → the account's Models, or with magpie provider account-models {provider}"
            ),
        )
    }
    fn excluded(&self, work: &Expansion<'_>, l: &LeftOut, c: &Credential) -> NoRoute {
        if l.reason == Skip::Capped {
            if self.held {
                let name = self.name(&l.provider, c);
                return error(
                    429,
                    format!("{HEADER}: {name} is past the cap magpie sets on it{STOP}"),
                );
            }
            let mut reply = work.capped(&l.model, std::slice::from_ref(l));
            reply.message = format!("{HEADER}: {}{STOP}", reply.message);
            reply.retry_after = None;
            return reply;
        }
        if l.detail == "barred" {
            return self.barred(&l.provider, &l.model, c);
        }
        let name = self.name(&l.provider, c);
        let model = if self.held { "this model" } else { &l.model };
        error(400, format!("{HEADER}: {name}'s plan doesn't list {model}"))
    }
    fn ready(&self, result: &mut Plan) -> Result<bool, NoRoute> {
        let mut rests = vec![];
        let mut back = None;
        let mut ready = vec![];
        for (i, c) in result.order.iter().enumerate() {
            if !self.matches(&c.provider.id, &c.row.key, &c.credential) {
                continue;
            }
            let Some(r) = &c.row.rest else {
                ready.push(i);
                continue;
            };
            let at = r.until.to_zoned_datetime(self.view.zone.clone());
            let t = r.until.as_millisecond();
            back = Some(back.map_or(t, |b: i64| b.min(t)));
            let stamp = if at.offset().seconds() == 0 {
                at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
            } else {
                at.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
            };
            let who = self.name(&c.provider.id, &c.credential);
            if self.held {
                rests.push(format!("{who} rests until {stamp}"));
            } else {
                let why = format!("{:?}", r.reason).to_ascii_lowercase();
                rests.push(format!(
                    "{} ({who}) rests until {stamp} ({why})",
                    c.provider.id
                ));
            }
        }
        if ready.is_empty() && !rests.is_empty() {
            let mut reply = error(429, format!("{HEADER}: {}{STOP}", rests.join("; ")));
            reply.recover_at_ms = back;
            return Err(reply);
        }
        if ready.is_empty() {
            return Ok(false);
        }
        let mut indices = ready.into_iter().peekable();
        result.order = std::mem::take(&mut result.order)
            .into_iter()
            .enumerate()
            .filter_map(|(i, c)| indices.next_if_eq(&i).map(|_| c))
            .collect();
        Ok(true)
    }
    // Like pinOff, visit members in the final plan's order. A disabled
    // credential cannot put a filtered or paused member back in the plan.
    fn first_stopped(&self, work: &Expansion<'_>, result: &Plan) -> Option<Candidate> {
        let mut stopped = HashMap::new();
        for c in &work.stopped {
            stopped
                .entry((&c.provider.id, &c.row.member.model))
                .or_insert(c);
        }
        if stopped.is_empty() {
            return None;
        }
        for planned in &result.order {
            let member = &planned.row.member;
            if let Some(&c) = stopped.get(&(&member.provider, &member.model)) {
                let mut selected = c.clone();
                selected.row.member.clone_from(member);
                selected.policy.clone_from(&planned.policy);
                selected.fallback = planned.fallback;
                return Some(selected);
            }
        }
        result
            .left
            .iter()
            .filter(|l| matches!(l.reason, Skip::Held | Skip::Capped | Skip::Unlisted))
            .find_map(|l| stopped.get(&(&l.provider, &l.model)).copied().cloned())
    }
    fn choose(
        &self,
        work: &Expansion<'_>,
        result: &mut Plan,
        eligible: &dyn Fn(&Candidate) -> bool,
    ) -> Result<(), NoRoute> {
        if self.ready(result)? {
            return Ok(());
        }
        for l in &result.left {
            if matches!(
                l.reason,
                Skip::Disabled | Skip::Unavailable | Skip::Planless
            ) {
                continue;
            }
            if let Some(c) = work.credential(&l.key)
                && self.matches(&l.provider, &l.key, c)
            {
                return Err(self.excluded(work, l, c));
            }
        }
        let Some(c) = self.first_stopped(work, result) else {
            return Err(self.missing(work, result));
        };
        if self.held {
            return Err(error(
                403,
                format!(
                    "{HEADER}: the requested account is turned off in magpie, and a gateway key held to limits doesn't send to an account that is off"
                ),
            ));
        }
        let m = &c.row.member;
        let original = work
            .generation
            .groups
            .lookup(&m.id)
            .map_or(&m.model, |e| &e.original);
        if !self
            .item(&m.provider, &c.credential)
            .is_some_and(|i| i.serves(&m.model, original))
        {
            return Err(self.barred(&m.provider, &m.model, &c.credential));
        }
        if !eligible(&c) {
            return Err(self.missing(work, result));
        }
        result.order = vec![c];
        result.test_off = true;
        Ok(())
    }
    pub fn select(
        &self,
        work: &Expansion<'_>,
        result: &mut Plan,
        eligible: &dyn Fn(&Candidate) -> bool,
    ) -> Result<(), NoRoute> {
        self.choose(work, result, eligible).map_err(|mut e| {
            e.scoped_pin = true;
            e
        })?;
        result.left.clear();
        result.unlisted.clear();
        result.pinned = Some(self.want.clone());
        Ok(())
    }
}
