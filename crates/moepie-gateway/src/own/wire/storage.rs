use super::super::{Time, limit, usage};
use super::*;
use moepie_core::{
    access::AccountRef,
    clock::TimeZone,
    usage::{SqliteLedger, UsageView},
};

impl Host {
    pub(super) fn key(&self, call: Call<'_>, frame: &Frame, now: Timestamp) -> Response {
        let accounts: Vec<_> = frame
            .generation
            .providers
            .providers
            .iter()
            .flat_map(|p| {
                p.keys.iter().map(move |k| AccountRef {
                    provider: &p.id,
                    id: &k.id,
                    label: k.label.as_deref().unwrap_or_default(),
                })
            })
            .collect();
        let data = keys::Data {
            store: &self.keys,
            now,
            accounts: &accounts,
        };
        if let Some(id) = call.request.extensions().get::<Revoke>() {
            return keys::revoke(call, &data, &id.0);
        }
        if call.request.uri().path().ends_with("/oidc") {
            return oidc::issue(
                call,
                &data,
                &oidc::Exchange {
                    provider: &NoRules,
                    rules: &[],
                    replay: &self.replay,
                    throttle: &self.throttle,
                    instant: Instant::now(),
                },
            );
        }
        if call.request.method() == Method::POST {
            keys::issue(call, &data)
        } else {
            keys::list(call, &data)
        }
    }
    pub(super) fn ledger(
        &self,
        call: Call<'_>,
        frame: &Frame,
        inv: &models::Inventory<'_>,
        now: Timestamp,
    ) -> Response {
        let time = Time {
            now,
            zone: &TimeZone::system(),
        };
        let g = &frame.generation;
        let view = UsageView {
            prices: g.prices.clone(),
            ..Default::default()
        };
        let ledger = self
            .gateway
            .services()
            .root
            .as_deref()
            .map(|dir| SqliteLedger::reporting(dir, view.clone()));
        let limiter = ledger.as_ref().map(|db| db as &dyn limit::Balances);
        match call.request.uri().path() {
            "/v1/magpie/limit" => return limit::get(call, limiter, time),
            "/v1/magpie/me" => {
                let Some(db) = &ledger else {
                    return me::bad_query(call).unwrap_or_else(me::no_key);
                };
                return me::get(
                    call,
                    &me::Data {
                        ledger: db,
                        limiter,
                        inventory: inv,
                        time,
                        version: env!("CARGO_PKG_VERSION"),
                    },
                );
            }
            _ if call.request.method() == Method::POST => {
                return usage::ingest_into(call, ledger.as_ref(), now);
            }
            _ => (),
        }
        let keys = if let Some(who) = call.held() {
            vec![(who.key_id.clone(), who.key_name.clone())]
        } else {
            self.keys
                .list()
                .map(|v| v.keys.into_iter().map(|k| (k.id, k.name)).collect())
                .unwrap_or_default()
        };
        let data = usage::Data {
            ledger: ledger.as_ref(),
            time,
            names: view.names.as_ref(),
            path: ledger
                .as_ref()
                .and_then(|db| db.database_path().to_str())
                .unwrap_or_default(),
            keys: &keys,
        };
        if call.request.uri().path().ends_with("/requests") {
            return usage::requests(call, &data);
        }
        let configured = &g.providers.providers;
        let places: Vec<_> = configured.iter().map(destination).collect();
        let providers: Vec<_> = configured
            .iter()
            .zip(&places)
            .map(|(p, place)| usage::Provider {
                id: &p.id,
                place: place.as_deref().unwrap_or_default(),
                account: p.account_only,
                keyed: !p.keys.is_empty(),
                // Migration puts the legacy primary key before the extra keys.
                subscription: p.account_only
                    || p.keys
                        .first()
                        .and_then(|k| k.plan.as_deref())
                        .is_some_and(|v| !v.is_empty()),
                free: p
                    .billing
                    .get("countFree")
                    .is_some_and(|v| v.get() == "true"),
            })
            .collect();
        usage::summary_with_providers(call, &data, &providers)
    }
}
// Historical usage records keep the authority including its port, unlike
// protocol matching which uses the hostname alone. Never include userinfo.
fn destination(p: &moepie_core::providers::ProviderSettings) -> Option<String> {
    let e = &p.endpoints;
    let vertex = p.vertex().ok().flatten().and_then(|v| v.base().ok());
    [
        &vertex,
        &e.chat,
        &e.responses,
        &e.anthropic,
        &e.gemini,
        &p.decide,
    ]
    .into_iter()
    .flatten()
    .find_map(|s| {
        let url = url::Url::parse(s).ok()?;
        url.host_str()?;
        Some(url[url::Position::BeforeHost..url::Position::AfterPort].to_owned())
    })
}
struct NoRules;
impl oidc::Provider for NoRules {
    fn verify_rs256(&self, _: &str, _: &str) -> Option<serde_json::Value> {
        None
    }
}
