//! Decision model metadata. Resolving a member of a routing group and
//! sending a classifier request are separate operations.
use super::{Entry, Kind, Listing, Live, Model, merge};
use crate::providers::ProviderSettings;
use moepie_protocol::vendor::Vendor;
use url::Url;

fn host(p: &ProviderSettings) -> String {
    p.decision_base()
        .and_then(|s| Url::parse(s).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default()
}
pub(super) fn router(p: &ProviderSettings) -> bool {
    !p.is_remote()
        && super::local::Service::of(p).is_none()
        && Vendor::from_host(&host(p)) == Vendor::OpenRouter
}
pub(super) fn jev(id: &str) -> bool {
    id.split('/').any(|s| {
        s.eq_ignore_ascii_case("jev") || s.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("jev-"))
    })
}
fn fixed(host: &str, source: Vendor) -> Option<(&'static str, &'static str)> {
    if moepie_protocol::vendor::decision_maas(host) {
        Some(("decision-model-preview", "Decision model (preview)"))
    } else if source == Vendor::Ark {
        Some(("doubao-seed-2-1-lite-260915", "Doubao Seed 2.1 Lite"))
    } else {
        None
    }
}
fn decision(id: &str, name: &str) -> Model {
    Model {
        id: id.into(),
        name: name.into(),
        kind: Kind::Decision,
        ..Model::default()
    }
}
pub(super) fn facts(m: &mut Model) {
    m.kind = Kind::Decision;
    let last =
        m.id.rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
    let (context, images) = match last.trim_start_matches('~') {
        _ if jev(&m.id) => (32000, false),
        "clef" | "clef-flash" => (65536, true),
        "decision-model-preview" => (65536, false),
        "doubao-seed-2-1-lite-260915" => (0, false),
        _ => return,
    };
    if m.context == 0 {
        m.context = context;
    }
    m.images = *m.image_input.get_or_insert(images);
}
/// A mixed provider either reports classifiers in a separate list or marks
/// its own chat rows. In particular, a Jev chat router is not a classifier
/// merely because it shares a prefix with one on the separate list.
pub(super) fn separate(
    p: &ProviderSettings,
    live: Option<&Live>,
    models: &mut [Model],
) -> Vec<Model> {
    if p.is_remote() || p.decision_base().is_none() || merge::decisions_only(p) {
        return vec![];
    }
    if super::local::Service::of(p).is_some() {
        let feed = live.map(|l| l.decisions.clone()).unwrap_or_default();
        let ids: std::collections::HashSet<_> = feed.iter().map(|m| m.id.as_str()).collect();
        for m in models {
            if ids.contains(m.id.as_str()) {
                m.kind = Kind::Decision;
            } else if m.kind == Kind::Decision {
                m.kind = Kind::Chat;
            }
        }
        return feed;
    }
    let hostname = host(p);
    let source = Vendor::from_host(&hostname);
    let mut feed = if source == Vendor::OpenRouter {
        live.map(|l| l.decisions.clone())
            .filter(|ms| !ms.is_empty())
            .unwrap_or_else(|| vec![decision("~typesafe/jev-latest", "Jev")])
    } else if let Some((id, name)) = fixed(&hostname, source) {
        vec![decision(id, name)]
    } else {
        for m in models.iter_mut() {
            if jev(&m.id)
                || source == Vendor::Cloudflare
                    && matches!(
                        m.id.as_str(),
                        "@cf/cloudflare/clef" | "@cf/cloudflare/clef-flash"
                    )
            {
                facts(m);
            }
        }
        return vec![];
    };
    for m in &mut feed {
        facts(m);
    }
    for m in models {
        if feed.iter().any(|v| v.id == m.id) {
            facts(m);
        }
    }
    feed
}
impl Listing {
    pub fn decision(&self, id: &str) -> Option<&Entry> {
        let exact = |s: &str| {
            self.decisions
                .iter()
                .find(|m| m.model.id == s)
                .map(AsRef::as_ref)
        };
        exact(id).or_else(|| {
            let (base, suffix) = id.rsplit_once(':')?;
            if !self.decision_variants || suffix.is_empty() || suffix.contains('/') {
                return None;
            }
            exact(base)
        })
    }
}
impl Live {
    /// The worker should refill older OpenRouter lists that only carry IDs.
    pub fn needs_decision_facts(&self, p: &ProviderSettings) -> bool {
        let only = merge::decisions_only(p);
        let explicit = only
            && p.discovery
                .get("modelsURL")
                .and_then(|r| serde_json::from_str::<String>(r.get()).ok())
                .and_then(|s| Url::parse(&s).ok())
                .is_some_and(|u| u.host_str().map(Vendor::from_host) == Some(Vendor::OpenRouter));
        let feed = if only { &self.models } else { &self.decisions };
        p.enabled
            && (router(p) || explicit)
            && !feed
                .iter()
                .any(|m| m.context > 0 || m.image_input.is_some())
    }
}
