//! Client-facing data only. Protocol adapters own the response envelope.
use super::*;
use moepie_core::catalog::{Entry, Preferences};
use routes::Timestamp;

pub(super) fn error(status: u16, message: impl Into<String>) -> NoRoute {
    NoRoute {
        status,
        message: message.into(),
        ..Default::default()
    }
}
fn restricted(view: &View<'_>) -> bool {
    view.identity.is_some_and(Identity::restricted)
}
pub(super) fn denied(account: bool) -> NoRoute {
    error(
        403,
        if account {
            "The gateway key is not allowed to use any account or key behind this model."
        } else {
            "The gateway key may not use this model."
        },
    )
}
pub(super) fn decision_model(name: &str, view: &View<'_>) -> NoRoute {
    if restricted(view) {
        return denied(false);
    }
    error(
        400,
        format!("{name} only decides a routing group's model and effort; it holds no conversation"),
    )
}
pub(super) fn decision(g: &Group, view: &View<'_>) -> NoRoute {
    if restricted(view) {
        return denied(false);
    }
    error(
        400,
        format!(
            "the routing group {} holds decision models: it only decides a routing group's model and effort, asked at /v1/systemone; it holds no conversation",
            g.name
        ),
    )
}
pub(super) fn disabled(
    groups: &routes::groups::Snapshot,
    view: &View<'_>,
    name: &str,
    m: &Member,
) -> NoRoute {
    if restricted(view) {
        return denied(false);
    }
    let mut prefs = Preferences::default();
    let pat = groups
        .disabled_patterns()
        .iter()
        .find(|s| {
            prefs.disabled_models = vec![(*s).clone()];
            prefs.disabled(&m.provider, &m.model)
        })
        .map_or(name, String::as_str);
    error(
        403,
        format!(
            "model {name} is disabled in magpie (it matches {pat:?} in Settings › Models › Disabled models); enable it there or with `magpie model enable {pat}`. Only requests through magpie are refused"
        ),
    )
}
fn available(p: &ProviderSettings, view: &View<'_>) -> bool {
    let now = view.planning.now;
    p.ready(now)
        || p.account_only
            && view.readings.accounts.get(&p.id).is_some_and(|accounts| {
                accounts.iter().any(|a| {
                    !a.disabled && a.expires_ms.is_none_or(|end| end > now.as_millisecond())
                })
            })
}

/// GroupDisabledOut runs the ordinary expansion without disabled-model filters.
/// A private snapshot uses each listing's exposed rows instead of the filtered
/// public index. It is built only for a failed, unrestricted group lookup.
fn disabled_members(generation: &Generation, view: &View<'_>, g: &Group) -> Vec<String> {
    use routes::groups::{Inputs, Snapshot};
    if generation.groups.disabled_patterns().is_empty() {
        return vec![];
    }
    let mut providers = (*generation.providers).clone();
    let mut signed_in = std::collections::HashSet::new();
    for p in &mut providers.providers {
        if p.account_only {
            if available(p, view) {
                signed_in.insert(p.id.clone());
            }
        } else {
            p.discovery.insert(
                "unlisted".into(),
                serde_json::value::to_raw_value(&true).expect("boolean"),
            );
        }
    }
    let inputs = Inputs {
        providers: providers.into(),
        catalog: generation.catalog.clone(),
        preferences: Arc::default(),
        metadata: Arc::default(),
        now: view.planning.now,
        defaults: view.planning.defaults.clone(),
    };
    let whole =
        Snapshot::build_with_accounts(inputs, generation.groups.config().clone(), &signed_in);
    whole
        .members_of(g)
        .into_iter()
        .filter(|m| generation.groups.model_disabled(&m.provider, &m.model))
        .map(|m| format!("{}/{}", m.provider, m.model))
        .collect()
}

pub(super) fn empty(generation: &Generation, view: &View<'_>, name: &str, g: &Group) -> NoRoute {
    if restricted(view) {
        return denied(false);
    }
    let off = disabled_members(generation, view, g);
    if !off.is_empty() {
        return error(
            403,
            format!(
                "model group/{} is disabled in magpie: every model of the routing group {} is ({}); enable one in Settings › Models › Disabled models or with `magpie model enable`. Only requests through magpie are refused",
                g.id,
                g.name,
                off.join(", ")
            ),
        );
    }
    if g.members.is_empty() {
        if g.patterns.is_empty() {
            return error(404, format!("the group {} has no model in it", g.name));
        }
        return error(
            404,
            format!(
                "the group {} has no model now: its patterns ({}) match no model magpie serves; magpie group {} shows them",
                g.name,
                g.patterns.join(", "),
                g.id
            ),
        );
    }
    missing(generation, name)
}
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::<String>::new();
    let mut kind = 0;
    for c in text.to_lowercase().chars() {
        let k = if c.is_alphabetic() {
            1
        } else if c.is_numeric() {
            2
        } else {
            0
        };
        if k != 0 {
            if k != kind {
                out.push(String::new());
            }
            if let Some(s) = out.last_mut() {
                s.push(c);
            }
        }
        kind = k;
    }
    out
}
fn score(query: &[String], whole: &str, e: &Entry, group: Option<&str>) -> usize {
    let mut names = words(&e.model.name);
    names.extend(words(e.default_name.as_deref().unwrap_or_default()));
    let model = words(group.unwrap_or(&e.model.id));
    let mut provider = vec![];
    if group.is_none() {
        provider = words(&e.provider);
        provider.extend(words(&e.provider_name));
    }
    let mut total = 0;
    let mut own = false;
    for w in query {
        if names.contains(w) {
            total += 4;
            own = true;
        } else if model.contains(w) {
            total += 3;
            own = true;
        } else if provider.contains(w) {
            total += 1;
        }
    }
    if !own {
        return 0;
    }
    if words(&e.model.name).concat().contains(whole) || words(&e.id).concat().contains(whole) {
        total += 4;
    }
    total
}
fn missing(generation: &Generation, name: &str) -> NoRoute {
    let mut msg = format!("magpie knows no model {name:?}");
    let mut ids = vec![];
    let query = words(name);
    let whole = query.concat();
    let mut hits = vec![];
    let groups = &generation.groups;
    let entries = groups
        .entries()
        .iter()
        .map(|g| (&g.entry, Some(g.group.as_str())))
        .chain(
            rules::models(generation)
                .filter(|(e, hidden)| !hidden && groups.unlisted(&e.id).is_empty())
                .map(|(e, _)| (e, None)),
        );
    for (e, g) in entries {
        ids.push(e.id.as_str());
        if !whole.is_empty() {
            let rank = score(&query, &whole, e, g);
            if rank > 0 {
                hits.push((rank, e.id.as_str()));
            }
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    let mut near = vec![];
    for (_, id) in hits {
        if !near.contains(&id) {
            near.push(id);
        }
        if near.len() == 3 {
            break;
        }
    }
    if !near.is_empty() {
        msg += &format!("; did you mean {}?", near.join(", "));
    }
    msg += " Name a model as provider/model (as /v1/models lists it), a routing group's id or name, or a bare model id (one served by several providers goes to the group magpie found for it, else to the first of them in the Providers order)";
    ids.sort_unstable();
    if ids.is_empty() {
        msg += "; add a provider in magpie first";
    } else {
        msg += &format!("; it has {}", ids.join(", "));
    }
    error(404, msg)
}
pub(super) fn unavailable_accounts() -> NoRoute {
    error(503, "subscription account data unavailable")
}

pub(super) fn unknown(work: &Expansion<'_>, target: &str, name: &str) -> NoRoute {
    if restricted(work.view) {
        return error(404, "unknown model, see /v1/models");
    }
    let groups = &work.generation.groups;
    if let Some(g) = groups.disabled(target) {
        return error(
            404,
            format!(
                "the routing group {} is switched off in Magpie, so {name:?} is not served; switch it on again on Magpie's Routing page to use it",
                g.name
            ),
        );
    }
    let (p, m) = target.split_once('/').unwrap_or(("", target));
    if groups.model_disabled(p, m) {
        return disabled(
            groups,
            work.view,
            name,
            &Member {
                provider: p.into(),
                model: m.into(),
                ..Default::default()
            },
        );
    }
    let providers = &work.generation.providers.providers;
    let exposed = |p: &ProviderSettings| {
        work.generation
            .catalog
            .listing(&p.id)
            .into_iter()
            .flat_map(|l| &l.exposed)
    };
    if !groups.disabled_patterns().is_empty() {
        for provider in providers
            .iter()
            .filter(|p| p.enabled && available(p, work.view))
        {
            if let Some(e) = exposed(provider).find(|e| {
                e.model.id.eq_ignore_ascii_case(target)
                    && groups.model_disabled(&provider.id, &e.model.id)
            }) {
                return disabled(
                    groups,
                    work.view,
                    name,
                    &Member {
                        provider: provider.id.clone(),
                        model: e.model.id.clone(),
                        ..Default::default()
                    },
                );
            }
        }
    }
    if let Some(provider) = work
        .view
        .directory
        .providers
        .get(p)
        .filter(|p| !p.enabled)
        .map(AsRef::as_ref)
        .or_else(|| {
            providers.iter().find(|p| {
                !p.enabled && available(p, work.view) && exposed(p).any(|e| e.model.id == target)
            })
        })
    {
        return error(
            404,
            format!(
                "{} is switched off in Magpie, so {name:?} is not served; switch it on again in Magpie's Providers to use it",
                provider.name
            ),
        );
    }
    let unavailable = &work.view.readings.unavailable_accounts;
    if unavailable.contains(p)
        || (p.is_empty()
            && providers.iter().any(|provider| {
                provider.enabled
                    && unavailable.contains(&provider.id)
                    && exposed(provider).any(|e| e.model.id == target)
            }))
    {
        return unavailable_accounts();
    }
    unknown_subscription(work, name, p, m)
}

fn unknown_subscription(work: &Expansion<'_>, name: &str, p: &str, m: &str) -> NoRoute {
    // A channel kept for its agent has no public model entries. Preserve the
    // ordinary direct-account refusal, after scope and availability checks.
    if !m.is_empty()
        && matches!(p, "claude" | "antigravity")
        && let Some(rows) = work.view.readings.accounts.get(p)
        && !rows.is_empty()
        && rows.iter().all(|a| a.agent == p && a.disabled)
    {
        let left = rows
            .iter()
            .map(|a| LeftOut {
                provider: p.into(),
                model: m.into(),
                key: format!("{p}@{}", a.id.to_lowercase()),
                reason: Skip::Disabled,
                detail: "account disabled".into(),
                until_ms: None,
                window: None,
            })
            .collect();
        return work.refusal(name, left);
    }
    missing(work.generation, name)
}

const BUDGET_ADVICE: &str = "raise or lift the provider's budget in magpie (Providers → the provider → Budget, or magpie provider budget), or add a fallback";
fn budget_reason(name: &str, b: &Budget) -> String {
    let period = match b.period.as_str() {
        "week" => "weekly",
        "month" => "monthly",
        _ => "daily",
    };
    let sign = if b.currency == "cny" { "¥" } else { "$" };
    let money = |v: f64| format!("{sign}{:.2}", (v * 100. + 0.5).floor() / 100.);
    let limit = money(b.limit);
    if b.unread {
        return format!(
            "{name}'s {period} budget of {limit} can't be checked: magpie's usage log can't be read right now, so the provider is held rather than spend past it"
        );
    }
    let mut s = format!(
        "{name} has spent {} of the {limit} {period} budget set on it",
        money(b.spent)
    );
    if b.flight > 0. {
        s += &format!(", with requests under way held at {} more", money(b.flight));
    }
    s + ", as magpie's usage estimates this computer's calls to it"
}
#[derive(Default)]
struct AccountHolds {
    cap: bool,
    credits: bool,
}
impl AccountHolds {
    fn advice(&self) -> &'static str {
        if !self.credits {
            "raise or lift the cap in magpie (Providers → the account's cap, or magpie provider account-cap)"
        } else if !self.cap {
            "to go on now, if an account holds credits, let it spend them (Usage → the account's Use credits, or magpie quota credits <account> on)"
        } else {
            "to go on now, raise or lift a cap (Providers → the account's cap, or magpie provider account-cap) or, if an account holds credits, let it spend them (Usage → the account's Use credits, or magpie quota credits <account> on)"
        }
    }
}
fn clock(view: &View<'_>, t: Timestamp) -> String {
    moepie_core::outage::held_clock(t, view.planning.now, view.zone)
}
fn label(c: &Credential) -> &str {
    match c {
        Credential::Account { user, .. } => user,
        Credential::Key(k) => k.label.as_deref().unwrap_or(""),
        Credential::None => "",
    }
}
impl Expansion<'_> {
    fn held_reason(&self, l: &LeftOut) -> String {
        let name = &self.view.directory.providers[&l.provider].name;
        let who = self.credential(&l.key).map_or("", label);
        let readings = self.view.readings;
        let mut s = match l.detail.as_str() {
            "budget" | "budget unread" => budget_reason(name, &readings.budgets[&l.provider]),
            "credits" => format!(
                "{name} ({who}) has used up a usage window and is set not to spend its credits"
            ),
            "usage unread" => format!(
                "{name} ({who}) is held, as {} and its provider is set to check usage near the cap",
                readings.caps[&l.key].unread
            ),
            _ => {
                let (used, percent) = l.window.expect("usage cap requires a measured window");
                format!(
                    "{name} ({who}) is at {used:.0}% of a usage window, past its {percent}% cap"
                )
            }
        };
        if let Some(t) = l.until_ms.and_then(|n| Timestamp::from_millisecond(n).ok()) {
            s += &format!(", until {}", clock(self.view, t));
        }
        s
    }
    fn capped(&self, name: &str, left: &[LeftOut]) -> NoRoute {
        let mut reasons = vec![];
        let mut budgets = vec![];
        let mut reported = std::collections::HashSet::new();
        let mut back = None;
        let mut holds = AccountHolds::default();
        let (mut unread, mut spent) = (false, false);
        for l in left.iter().filter(|l| l.reason == Skip::Capped) {
            if let Some(t) = l.until_ms {
                back = Some(back.map_or(t, |b: i64| b.min(t)));
            }
            if l.detail.starts_with("budget") {
                spent |= l.detail == "budget";
                if reported.insert(&l.provider) {
                    budgets.push(self.held_reason(l));
                }
            } else {
                holds.credits |= l.detail == "credits";
                holds.cap |= l.detail != "credits";
                unread |= l.detail == "usage unread";
                reasons.push(self.held_reason(l));
            }
            // Strict keeps one owner. Several models may record the same credit hold.
            if self.strict_held {
                break;
            }
        }
        let why = reasons.join("; ");
        let budget = budgets.join("; ");
        let tip = holds.advice();
        let mut msg = if reasons.is_empty() {
            if spent {
                format!(
                    "budget reached: every provider that serves {name:?} has spent a budget set on it in magpie — {budget}. The spend is magpie's local estimate. magpie uses the provider again once that period renews; {BUDGET_ADVICE}"
                )
            } else {
                format!(
                    "budget unknown: every provider that serves {name:?} has a budget set on it in magpie that can't be checked right now — {budget}. magpie reads its usage again in a minute; {BUDGET_ADVICE}"
                )
            }
        } else if unread {
            format!(
                "usage cap reached: every account that serves {name:?} is held at the usage cap set on it in magpie, or held as its usage can't be told right now — {why}. magpie reads it again at the next request and uses it once it is under its cap; {tip}, or turn off Check usage near the cap (Providers → the provider's accounts, or magpie provider pool <id> --careful off)"
            )
        } else {
            let (kind, detail) = if !holds.credits {
                ("cap", "is held at the usage cap set on it in magpie")
            } else if !holds.cap {
                (
                    "limit",
                    "has used up its allowance and is set in magpie not to spend its credits",
                )
            } else {
                ("limit", "is held by magpie")
            };
            format!(
                "usage {kind} reached: every account that serves {name:?} {detail} — {why}. magpie uses it again once that window renews; {tip}"
            )
        };
        if !reasons.is_empty() && !budgets.is_empty() {
            msg += &format!("; and {budget} (to use it, {BUDGET_ADVICE})");
        }
        if self.strict_held {
            msg += ". The conversation stays strictly on that account (Stays: Strict), so magpie doesn't move it to another";
        }
        let now = self.view.planning.now.as_millisecond();
        let mut reply = error(429, msg);
        reply.recover_at_ms = back;
        reply.retry_after = back
            .filter(|t| *t > now)
            .map(|t| ((t - now) / 1000 + 1) as u64);
        reply
    }
    pub fn refusal(&self, name: &str, left: Vec<LeftOut>) -> NoRoute {
        let mut reply = if !self.paused.is_empty() && left.iter().all(|l| l.reason == Skip::Paused)
        {
            let bits: Vec<_> = self
                .paused
                .iter()
                .map(|p| {
                    let mut by = format!("rule {}", p.rule);
                    if !p.group.is_empty() {
                        by += &format!(" of {}", p.group);
                    }
                    format!("{} ({by}: {})", p.member, p.when.join(" · "))
                })
                .collect();
            error(
                503,
                format!(
                    "every model of {name} is paused now by its rules: {}; change the rules on Magpie's Routing page, or ask again when they end",
                    bits.join(", ")
                ),
            )
        } else if left.iter().any(|l| l.reason == Skip::Capped) {
            self.capped(name, &left)
        } else if self.denied {
            denied(true)
        } else if left.iter().any(|l| l.reason == Skip::Held) {
            let mut names = vec![];
            for l in left.iter().filter(|l| l.reason == Skip::Held) {
                let n = self.view.directory.providers[&l.provider].name.as_str();
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            error(
                403,
                format!(
                    "model {name:?} is set not to be served by any account or key of {}: each one's own list of models leaves it out. Add it to an account's models in magpie (Providers → the account's Models), or pick another model",
                    names.join(", ")
                ),
            )
        } else {
            error(404, format!("none of {name}'s models is ready"))
        };
        reply.left = left;
        reply
    }
    pub fn pin(&self, result: &mut Plan, want: &str) -> Result<(), NoRoute> {
        const HEADER: &str = "X-Magpie-Account";
        const STOP: &str = "; no other account is tried in its place";
        let matches = |key: &str| {
            key == want
                || key
                    .strip_prefix(want)
                    .is_some_and(|tail| tail.starts_with('#'))
                    && self.view.directory.providers.get(want).is_some_and(|p| {
                        p.enabled_keys(self.view.planning.now).take(2).count() == 1
                    })
                || self
                    .credential(key)
                    .is_some_and(|c| label(c).eq_ignore_ascii_case(want))
        };
        let mut rests = vec![];
        let mut have = vec![];
        let mut back = None;
        for c in &result.order {
            let who = label(&c.credential);
            if matches!(c.credential, Credential::Account { .. }) && !have.contains(&who) {
                have.push(who);
            }
            if !matches(&c.row.key) {
                continue;
            }
            if let Some(r) = &c.row.rest {
                let at = r.until.to_zoned_datetime(self.view.zone.clone());
                let name = if who.is_empty() {
                    c.provider.id.clone()
                } else {
                    format!("{} ({who})", c.provider.id)
                };
                let t = r.until.as_millisecond();
                back = Some(back.map_or(t, |b: i64| b.min(t)));
                let stamp = if at.offset().seconds() == 0 {
                    at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
                } else {
                    at.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
                };
                let why = format!("{:?}", r.reason).to_ascii_lowercase();
                rests.push(format!("{name} rests until {stamp} ({why})"));
            } else {
                result
                    .order
                    .retain(|c| matches(&c.row.key) && c.row.rest.is_none());
                result.unlisted.clear();
                result.left.clear();
                result.pinned = Some(want.into());
                return Ok(());
            }
        }
        if restricted(self.view) {
            return Err(denied(true));
        }
        if !rests.is_empty() {
            let mut reply = error(429, format!("{HEADER}: {}{STOP}", rests.join("; ")));
            reply.recover_at_ms = back;
            return Err(reply);
        }
        for l in &result.left {
            // KeysOn and AlsoOn omit inactive credentials before pinning.
            if matches!(
                l.reason,
                Skip::Disabled | Skip::Unavailable | Skip::Planless
            ) {
                continue;
            }
            let Some(c) = self.credential(&l.key) else {
                continue;
            };
            let who = label(c);
            if matches(&l.key) {
                if l.reason == Skip::Capped {
                    let mut reply = self.capped(&l.model, std::slice::from_ref(l));
                    reply.message = format!("{HEADER}: {}{STOP}", reply.message);
                    reply.retry_after = None;
                    return Err(reply);
                }
                return Err(error(
                    400,
                    format!("{HEADER}: {who}'s plan doesn't list {}", l.model),
                ));
            }
            if matches!(c, Credential::Account { .. }) && !have.contains(&who) {
                have.push(who);
            }
        }
        let mut msg = format!("{HEADER}: no account {want:?} serves this model");
        if !have.is_empty() {
            msg += &format!("; its accounts are {}", have.join(", "));
        }
        Err(error(404, msg))
    }
}
