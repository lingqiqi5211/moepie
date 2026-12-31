//! One read-only view of a Bun publication, pinned with its gateway generation.
//! The account library applies its usual discovery, order and preferences. It is
//! never handed to an editor or used to check out credentials.
mod seats;
mod sign_in;

pub use super::rpc::MovedLapse;
use super::{Snapshot, listed::Published, rpc};
use crate::{
    accounts::{self, AccountKey, Library, Source, Store},
    catalog,
    clock::{Clock, Timestamp},
    providers::{ProviderSet, ProviderSettings, presets},
};
use seats::Seats;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

pub struct Projection {
    publication: Arc<Published>,
    channels: HashMap<String, Arc<Seats>>,
    accounts: Option<Arc<accounts::Snapshot>>,
    proxy_policy: Option<rpc::ProxySource>,
}

fn reserved(id: &str) -> bool {
    matches!(
        id,
        "auto"
            | "group"
            | "magpie"
            | "dimagent"
            | "antigravity"
            | "claude"
            | "codex"
            | "copilot"
            | "gemini"
            | "chatgpt-api"
    ) || presets().get(id).is_some()
}

fn occupied(p: &ProviderSettings) -> bool {
    let e = &p.endpoints;
    !p.account_only
        || p.preset.is_some()
        || !p.keys.is_empty()
        || p.decide.is_some()
        || e.chat.is_some()
        || e.responses.is_some()
        || e.anthropic.is_some()
        || e.gemini.is_some()
}

fn channel(set: &ProviderSet, id: &str, spec: &str) -> Option<String> {
    if id.is_empty()
        || id.contains(['/', '@', '#'])
        || id.contains(char::is_whitespace)
        || id.contains(char::is_control)
    {
        return None;
    }
    let held = crate::migrate::retired::package(id)
        .is_some_and(|(package, _)| super::store::package(spec) != package);
    if !held && !reserved(id) && !set.get(id).is_some_and(occupied) {
        return Some(id.into());
    }
    let other = format!("{id}-plugin");
    (!set.get(&other).is_some_and(occupied)).then_some(other)
}

fn talks(m: &rpc::Model) -> bool {
    !m.id.is_empty()
        && m.outputs.as_ref().is_none_or(|v| {
            v.iter()
                .any(|s| matches!(s.as_str(), "text" | "image" | "video"))
        })
}

fn model(raw: &str, m: &rpc::Model) -> catalog::Model {
    let cost = m.cost.as_ref().filter(|c| c.input > 0. || c.output > 0.).and_then(|c| {
        serde_json::value::to_raw_value(&serde_json::json!({
            "input": c.input, "output": c.output, "cache_read": c.cache.read, "cache_write": c.cache.write
        })).ok()
    });
    catalog::Model {
        id: m.id.clone(),
        name: if m.name.is_empty() {
            m.id.clone()
        } else {
            m.name.clone()
        },
        provider: raw.into(),
        released: m.released.clone(),
        apis: vec![m.protocol(raw)],
        context: [m.input, m.context]
            .into_iter()
            .filter(|&n| n >= 2048)
            .min()
            .unwrap_or_default(),
        output: m.output,
        free: m.free,
        cost,
        temperature: m.temperature,
        tiers: m.service_tiers.clone(),
        reasoning: m.reasoning,
        efforts: if m.reasoning {
            m.variants.clone()
        } else {
            vec![]
        },
        web_search: if m.searches {
            "native".into()
        } else {
            String::new()
        },
        image_input: m.image,
        images: m.image.unwrap_or_default(),
        inputs: m.image.and(m.inputs.clone()),
        outputs: m.outputs.clone(),
        ..Default::default()
    }
}

fn accounts(
    channels: &HashMap<String, Arc<Seats>>,
    root: &Path,
    clock: Arc<dyn Clock>,
    providers: &Arc<ProviderSet>,
    now: Timestamp,
) -> Option<Arc<accounts::Snapshot>> {
    if channels.is_empty() {
        return None;
    }
    let sources = channels
        .values()
        .map(|s| s.clone() as Arc<dyn Source>)
        .collect();
    let library = Library::new(root, clock, sources).ok()?;
    library.reload(now).ok()?;
    let mut snapshot = library.snapshot(providers, now).ok()?;
    drop(library);
    let rows = Arc::get_mut(&mut snapshot)?;
    if rows.discovery == accounts::Discovery::Disabled {
        for (id, seats) in channels {
            match seats.public(providers.get(id)?, now) {
                Ok(pool) if !pool.is_empty() => {
                    rows.accounts.insert(id.clone(), pool);
                }
                Ok(_) => (),
                Err(_) => {
                    Arc::make_mut(&mut rows.unavailable).insert(id.clone());
                }
            }
        }
    }
    rows.accounts.retain(|id, pool| {
        // Matching a user, a label or an ID must never point at a different
        // seat. Fail only the ambiguous pool, preserving unrelated accounts.
        let seats = &channels[id];
        let users: HashSet<_> = pool
            .iter()
            .map(|row| row.login.user.trim().to_lowercase())
            .collect();
        for row in pool.iter_mut() {
            if row.label == row.login.user
                && let Some(mut display) = seats.display(&row.login)
            {
                // A saved secondary can own the default name even after the
                // primary is replaced. Qualify only the generated label, never
                // a saved selector or an explicit alias. Managed IDs are hex.
                if users.contains(&display.to_lowercase()) {
                    display.push_str(&format!(" ({})", &row.login.key.id[..8]));
                }
                row.label = display;
            }
        }
        let mut names = HashMap::new();
        let unique = pool.iter().enumerate().all(|(i, row)| {
            [&row.login.key.id, &row.login.user, &row.label]
                .into_iter()
                .all(|name| {
                    names
                        .insert(name.trim().to_lowercase(), i)
                        .is_none_or(|prev| prev == i)
                })
        });
        if unique && channels[id].valid() {
            seats.suspend_replaced(pool);
            return true;
        }
        Arc::make_mut(&mut rows.unavailable).insert(id.clone());
        false
    });
    Some(snapshot)
}

fn channels(providers: &ProviderSet, publication: &Arc<Published>) -> HashMap<String, Arc<Seats>> {
    let mut channels = HashMap::new();
    let mut ambiguous = HashSet::new();
    for (index, p) in publication.providers.iter().enumerate() {
        let Some(id) = channel(providers, &p.id, &p.spec) else {
            continue;
        };
        if channels
            .insert(
                id.clone(),
                Arc::new(Seats::new(&id, index, publication.clone())),
            )
            .is_some()
        {
            ambiguous.insert(id);
        }
    }
    channels.retain(|id, _| !ambiguous.contains(id));
    channels
}

/// Facts tied to one serving slot. The published list keeps the old
/// plugin ordering, including slots excluded by current preferences.
pub struct CheckinSeat<'a> {
    pub account: &'a accounts::Account,
    pub raw: &'a rpc::Provider,
    pub slot: &'a rpc::Account,
}

impl Projection {
    pub fn checkin_seats(&self) -> Vec<CheckinSeat<'_>> {
        let mut result = Vec::new();
        let Some(snapshot) = self.accounts.as_ref() else {
            return result;
        };
        let mut channels: Vec<_> = self.channels.iter().collect();
        channels.sort_unstable_by_key(|(_, seats)| seats.index);
        for (id, seats) in channels {
            if snapshot.unavailable.contains(id) {
                continue;
            }
            let Some((_, raw)) = self.serving(id) else {
                continue;
            };
            let Some(rows) = snapshot.accounts.get(id) else {
                continue;
            };
            let by_slot: HashMap<_, _> = rows
                .iter()
                .filter_map(|row| Some((seats.position(&row.login.key.id)?, row)))
                .collect();
            for (index, slot) in raw.accounts.iter().enumerate() {
                if !slot.public
                    && !slot.binding.is_empty()
                    && let Some(&account) = by_slot.get(&index)
                {
                    result.push(CheckinSeat { account, raw, slot });
                }
            }
        }
        result
    }

    /// Run on the assembly worker, before building the catalog and groups.
    pub fn build(
        publication: Arc<Published>,
        (root, clock, now): (&Path, Arc<dyn Clock>, Timestamp),
        providers: &mut Arc<ProviderSet>,
        listings: &mut HashMap<String, catalog::Live>,
        proxy_policy: Option<rpc::ProxySource>,
    ) -> Arc<Self> {
        let channels = channels(providers, &publication);
        // Preserve publication order even when two models share a bare name.
        for (index, p) in publication.providers.iter().enumerate() {
            let Some(id) = channel(providers, &p.id, &p.spec) else {
                continue;
            };
            if channels.get(&id).is_none_or(|s| s.index != index) {
                continue;
            }
            if providers.get(&id).is_none() {
                let mut row = ProviderSettings::new(&id);
                row.account_only = true;
                if !p.name.is_empty() {
                    row.name.clone_from(&p.name);
                }
                Arc::make_mut(providers).providers.push(row);
            }
            listings.insert(
                id,
                catalog::Live {
                    models: p
                        .models
                        .iter()
                        .filter(|m| talks(m))
                        .map(|m| model(&p.id, m))
                        .collect(),
                    ..Default::default()
                },
            );
        }
        let accounts = accounts(&channels, root, clock, providers, now);
        Arc::new(Self {
            publication,
            channels,
            accounts,
            proxy_policy,
        })
    }

    /// Route model hooks using a credential-free inventory from the host about
    /// to run them. No previous publication participates in this decision.
    pub(super) fn listing_routes(
        inventory: Arc<Published>,
        (root, clock, now): (&Path, Arc<dyn Clock>, Timestamp),
        providers: &Arc<ProviderSet>,
        global: rpc::ProxyPolicy,
    ) -> Result<rpc::ListingRoutes, rpc::Error> {
        let bindings = inventory
            .providers
            .iter()
            .map(|p| {
                (
                    p.id.clone(),
                    p.accounts
                        .iter()
                        .map(|a| (a.key.clone(), a.binding.clone()))
                        .collect(),
                )
            })
            .collect();
        let channels = channels(providers, &inventory);
        let accounts = accounts(&channels, root, clock, providers, now);
        if inventory.providers.iter().any(|p| !p.accounts.is_empty())
            && accounts.as_ref().is_none_or(|snapshot| {
                !matches!(
                    snapshot.discovery,
                    accounts::Discovery::Enabled | accounts::Discovery::Recovered
                )
            })
        {
            return Err(rpc::Error::Operation(super::ErrorCode::AccountChanged));
        }
        let projection = Self {
            publication: inventory,
            channels,
            accounts,
            proxy_policy: None,
        };
        Ok(rpc::ListingRoutes {
            bindings: Some(bindings),
            proxies: projection.proxies(providers),
            global: Some(global),
            inventory: false,
        })
    }

    pub async fn global_proxy(&self) -> Option<rpc::ProxyPolicy> {
        Some(self.proxy_policy.as_ref()?().await)
    }

    pub fn owns(&self, provider: &str) -> bool {
        self.channels.contains_key(provider)
    }
    pub fn providers(&self) -> impl Iterator<Item = &str> {
        self.channels.keys().map(String::as_str)
    }
    pub fn accounts(&self) -> Option<&Arc<accounts::Snapshot>> {
        self.accounts.as_ref()
    }

    pub fn serving(&self, id: &str) -> Option<(&Arc<Snapshot>, &rpc::Provider)> {
        let seats = self.channels.get(id)?;
        self.publication
            .serving(&self.publication.providers[seats.index].id)
    }

    /// Match a built-in account's email in the pinned plugin publication and
    /// return the key used to resolve that seat's exact binding.
    pub fn account_by_user(&self, provider: &str, user: &str) -> Option<&AccountKey> {
        let (id, seats) = self
            .channels
            .iter()
            .find(|(_, seats)| self.publication.providers[seats.index].id == provider)?;
        let snapshot = self.accounts.as_ref()?;
        if !matches!(
            snapshot.discovery,
            accounts::Discovery::Enabled | accounts::Discovery::Recovered
        ) || snapshot.unavailable.contains(id)
        {
            return None;
        }
        let (index, slot) = seats.by_email(user)?;
        let seat = snapshot
            .accounts
            .get(id)?
            .iter()
            .find(|row| seats.position(&row.login.key.id) == Some(index))?;
        // Legacy seats have no nonce to bind their saved login to this slot.
        // Their projected user must still agree with the published identity.
        if !seat.login.enabled()
            || (slot.seat.is_empty() && !seat.login.user.trim().eq_ignore_ascii_case(user.trim()))
        {
            return None;
        }
        Some(&seat.login.key)
    }

    pub fn max_accounts(&self, id: &str) -> Option<usize> {
        let (_, provider) = self.serving(id)?;
        (provider.max_accounts != 0).then_some(provider.max_accounts as usize)
    }

    /// A new login may start before this provider has an account. Resolve its
    /// raw name and owner through the same publication as existing bindings.
    pub fn login_provider(&self, id: &str) -> Option<(&Arc<Snapshot>, &rpc::Provider)> {
        let accounts = self.accounts.as_ref()?;
        if accounts.discovery != accounts::Discovery::Enabled || accounts.unavailable.contains(id) {
            return None;
        }
        self.serving(id)
    }

    /// Keep provider and per-user settings pinned to the same public seat.
    /// A malformed account proxy must not fall through to a different route.
    pub fn proxies(&self, providers: &ProviderSet) -> rpc::Proxies {
        use crate::logins::proxy::Route;
        let mut choices = rpc::Proxies::new();
        for (id, seats) in &self.channels {
            let Some(p) = providers.get(id) else { continue };
            let raw = &self.publication.providers[seats.index];
            let mut routes = std::collections::BTreeMap::new();
            let route = |user: Option<&str>| match Route::choose(p, user, None) {
                Ok(r) => r.choice().unwrap_or_default().to_owned(),
                Err(_) => "invalid://".to_owned(),
            };
            routes.insert(String::new(), route(None));
            if let Some(snapshot) = &self.accounts {
                if snapshot.unavailable.contains(id) {
                    for account in &raw.accounts {
                        routes.insert(account.key.clone(), "invalid://".to_owned());
                    }
                } else if let Some(rows) = snapshot.accounts.get(id) {
                    for row in rows {
                        if let Some(index) = seats.position(&row.login.key.id) {
                            routes.insert(
                                raw.accounts[index].key.clone(),
                                route(Some(&row.login.user)),
                            );
                        }
                    }
                }
            }
            choices.insert(raw.id.clone(), routes);
        }
        choices
    }

    /// Lookup only. The plan already applied the on/off, pin and cap policy.
    /// Keep the exact binding even for a permitted one-off disabled account.
    pub fn target(&self, key: &AccountKey) -> Option<(&Arc<Snapshot>, rpc::Target)> {
        let seats = self.channels.get(&key.provider)?;
        self.accounts
            .as_ref()?
            .accounts
            .get(&key.provider)?
            .iter()
            .find(|r| r.login.key == *key)?;
        let (host, provider) = self
            .publication
            .serving(&self.publication.providers[seats.index].id)?;
        let account = provider.accounts.get(seats.position(&key.id)?)?;
        if account.binding.is_empty() {
            return None;
        }
        Some((
            host,
            rpc::Target {
                provider: provider.id.clone(),
                account: account.key.clone(),
                binding: account.binding.clone(),
                proxy: String::new(),
                global: None,
            },
        ))
    }

    pub fn route(&self, key: &AccountKey, original: &str) -> Option<Route<'_>> {
        let (host, target) = self.target(key)?;
        let seats = self.channels.get(&key.provider)?;
        let provider = &self.publication.providers[seats.index];
        let account = provider.accounts.get(seats.position(&key.id)?)?;
        if account
            .models
            .as_ref()
            .is_some_and(|ids| !ids.iter().any(|id| id == original))
        {
            return None;
        }
        let model = provider
            .models
            .iter()
            .find(|m| m.id == original && talks(m))?;
        Some(Route {
            max_concurrency: provider.max_concurrency,
            host,
            target,
            model,
        })
    }
}

pub struct Route<'a> {
    pub max_concurrency: u32,
    pub host: &'a Arc<Snapshot>,
    pub target: rpc::Target,
    pub model: &'a rpc::Model,
}
