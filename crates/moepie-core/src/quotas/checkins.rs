//! Check-in eligibility and account identity. Execution belongs to the caller.
mod rules;
mod state;

pub use rules::{Answer, FailureReason, Outcome, OwnApp, Reading, Record};
pub use state::{Attempt, Begin, Completed, Error, File, Shown, Store};

use crate::accounts::AccountKey;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Automatic,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LegacySite {
    WorkBuddy,
    TraeCn,
    MiniMaxCode,
    MiniMaxCodeGlobal,
    Qoder,
    QoderCn,
}

impl LegacySite {
    pub fn from_id(id: &str) -> Option<Self> {
        [
            Self::WorkBuddy,
            Self::TraeCn,
            Self::MiniMaxCode,
            Self::MiniMaxCodeGlobal,
            Self::Qoder,
            Self::QoderCn,
        ]
        .into_iter()
        .find(|site| site.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::WorkBuddy => "workbuddy",
            Self::TraeCn => "trae-cn",
            Self::MiniMaxCode => "minimax-code",
            Self::MiniMaxCodeGlobal => "minimax-code-global",
            Self::Qoder => "qoder",
            Self::QoderCn => "qoder-cn",
        }
    }

    fn file(self) -> File {
        match self {
            Self::WorkBuddy => File::WorkBuddy,
            Self::TraeCn => File::Trae,
            Self::MiniMaxCode | Self::MiniMaxCodeGlobal => File::MiniMax,
            Self::Qoder | Self::QoderCn => File::Qoder,
        }
    }
}

/// Lowercase hex SHA-256 of `moepie legacy checkin key\n` followed by the
/// exact UTF-8 bytes of the full old key.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct LegacyTag(String);

impl LegacyTag {
    pub fn from_hex(text: &str) -> Option<Self> {
        valid_digest(text).then(|| Self(text.to_owned()))
    }

    pub fn as_hex(&self) -> &str {
        &self.0
    }

    fn of_old_key(key: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"moepie legacy checkin key\n");
        hash.update(key.as_bytes());
        Self(format!("{:x}", hash.finalize()))
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[derive(Clone)]
pub struct LegacyAccount {
    pub site: LegacySite,
    pub tag: LegacyTag,
    /// A matching identity can display an old reward even without a loader.
    pub runnable: bool,
}

#[derive(Clone)]
pub struct Hook {
    /// The plugin's provider ID, before any quota card prefix.
    pub provider: String,
    /// Tag of the old `provider|plugin-auth slot` key.
    pub slot: LegacyTag,
    /// Tag of the pre-plugins#254 `provider|display name` key, if available.
    pub display: Option<LegacyTag>,
}

/// Supply each exact current slot once, in the old enumeration order where
/// known. Exclude moving or unbound slots before calling `resolve`.
#[derive(Clone)]
pub struct Target {
    pub key: AccountKey,
    pub user: String,
    pub on: bool,
    pub provider_on: bool,
    /// Effective automatic switch, including inherited switches for hooks.
    pub automatic: bool,
    pub hook: Option<Hook>,
    pub legacy: Option<LegacyAccount>,
}

#[derive(Default)]
pub struct Policy {
    pub discovery_off: bool,
    pub off: HashSet<AccountKey>,
    legacy_off: HashSet<LegacyTag>,
}

impl Policy {
    /// Accept the already decoded old `checkinOff` list. Retain only its tags.
    pub fn set_legacy_off(&mut self, keys: &[String]) {
        self.legacy_off = keys.iter().map(|key| LegacyTag::of_old_key(key)).collect();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Hook,
    Legacy(LegacySite),
}

impl Route {
    fn file(self) -> File {
        match self {
            Self::Hook => File::Plugin,
            Self::Legacy(site) => site.file(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cadence {
    Daily,
    Campaign,
}

#[derive(Clone, PartialEq, Eq)]
struct DisplayAlias {
    tag: LegacyTag,
    heir_key: String,
    heir_exact: LegacyTag,
}

#[derive(Clone)]
pub struct Candidate {
    target: Target,
    route: Route,
    key: String,
    exact: LegacyTag,
    display: Option<DisplayAlias>,
}

impl Candidate {
    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn route(&self) -> Route {
        self.route
    }

    fn cadence(&self) -> Cadence {
        match self.route {
            Route::Legacy(LegacySite::Qoder | LegacySite::QoderCn) => Cadence::Campaign,
            Route::Hook
                if self.target.hook.as_ref().is_some_and(|hook| {
                    matches!(hook.provider.as_str(), "qoder" | "qoder-cn" | "zcode")
                }) =>
            {
                Cadence::Campaign
            }
            _ => Cadence::Daily,
        }
    }

    pub fn by(&self) -> String {
        match self.route {
            Route::Hook => self
                .target
                .hook
                .as_ref()
                .map(|hook| format!("plugin:{}", hook.provider))
                .unwrap_or_default(),
            Route::Legacy(site) => match site.file() {
                File::WorkBuddy => "",
                File::Trae => "trae",
                File::MiniMax => "minimax",
                File::Qoder => "qoder",
                _ => unreachable!("a legacy site has a vendor file"),
            }
            .into(),
        }
    }

    pub fn off(&self, policy: &Policy) -> bool {
        policy.off.contains(&self.target.key)
            || policy.legacy_off.contains(&self.exact)
            || self
                .display
                .as_ref()
                .is_some_and(|alias| policy.legacy_off.contains(&alias.tag))
    }

    pub fn supported(&self) -> bool {
        match self.route {
            Route::Hook => true,
            Route::Legacy(_) => self.target.legacy.as_ref().is_some_and(|old| old.runnable),
        }
    }

    pub fn eligible(&self, policy: &Policy, mode: Mode) -> bool {
        let target = &self.target;
        self.supported()
            && !policy.discovery_off
            && target.on
            && !self.off(policy)
            && (mode == Mode::Manual || target.automatic && target.provider_on)
    }
}

fn slot_key(key: &AccountKey) -> String {
    let mut hash = Sha256::new();
    hash.update(b"moepie checkin slot\n");
    hash.update((key.provider.len() as u64).to_be_bytes());
    hash.update(key.provider.as_bytes());
    hash.update(key.id.as_bytes());
    format!("{:x}", hash.finalize())
}

fn display_aliases(inventory: &[Target]) -> HashMap<LegacyTag, DisplayAlias> {
    let exact: HashSet<_> = inventory
        .iter()
        .filter_map(|target| target.hook.as_ref().map(|hook| &hook.slot))
        .collect();
    let mut aliases = HashMap::new();
    // Go gave the old result to the first active heir, or the first
    // inactive one when all were inactive.
    for on in [true, false] {
        for target in inventory.iter().filter(|target| target.on == on) {
            if let Some(hook) = &target.hook
                && let Some(tag) = hook.display.as_ref().filter(|tag| !exact.contains(*tag))
            {
                aliases.entry(tag.clone()).or_insert_with(|| DisplayAlias {
                    tag: tag.clone(),
                    heir_key: slot_key(&target.key),
                    heir_exact: hook.slot.clone(),
                });
            }
        }
    }
    aliases
}

/// Resolve aliases against the whole inventory before any provider, mode
/// or account-off filter. A hook owns its slot's check-in route.
pub fn resolve(inventory: &[Target]) -> Vec<Candidate> {
    let aliases = display_aliases(inventory);
    inventory
        .iter()
        .filter(|target| !target.key.id.is_empty() && !target.key.provider.is_empty())
        .filter_map(|target| {
            let (route, exact, display) = if let Some(hook) = &target.hook {
                let alias = hook.display.as_ref().and_then(|tag| aliases.get(tag));
                (Route::Hook, hook.slot.clone(), alias.cloned())
            } else {
                let old = target.legacy.as_ref()?;
                (Route::Legacy(old.site), old.tag.clone(), None)
            };
            Some(Candidate {
                target: target.clone(),
                route,
                // A legacy claim belongs to the site and UID even when the
                // login moves. A plugin hook belongs to its stable slot.
                key: match route {
                    Route::Hook => slot_key(&target.key),
                    Route::Legacy(_) => exact.as_hex().to_owned(),
                },
                exact,
                display,
            })
        })
        .collect()
}

/// One visit per stable slot and, for fallback, one per old site and tag.
pub fn eligible<'a>(
    candidates: &'a [Candidate],
    policy: &Policy,
    mode: Mode,
) -> Vec<&'a Candidate> {
    let mut slots = HashSet::new();
    let mut legacy = HashSet::new();
    candidates
        .iter()
        .filter(|candidate| {
            candidate.eligible(policy, mode)
                && slots.insert(&candidate.target.key)
                && match candidate.route {
                    Route::Hook => true,
                    Route::Legacy(site) => legacy.insert((site, &candidate.exact)),
                }
        })
        .collect()
}

impl Hook {
    pub fn for_slot(provider: &str, slot: &str, display: Option<LegacyTag>) -> Self {
        Self {
            provider: provider.to_owned(),
            slot: LegacyTag::of_old_key(&format!("{provider}|{slot}")),
            display,
        }
    }
}

impl Candidate {
    pub fn same_identity(&self, other: &Self) -> bool {
        self.target.key == other.target.key
            && self.route == other.route
            && self.exact == other.exact
            && self.display == other.display
    }
}
