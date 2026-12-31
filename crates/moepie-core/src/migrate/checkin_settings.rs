use super::provider::Object;
use crate::{
    fs_store,
    quotas::checkins::{LegacySite, Policy, Route},
};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, MapAccess, Visitor},
};
use std::{collections::BTreeMap, fmt, io, path::Path};

#[derive(Default)]
pub struct CheckinSettings {
    pub policy: Policy,
    plugin: Switches,
    workbuddy: bool,
    trae: bool,
    minimax: bool,
    qoder: bool,
}

impl CheckinSettings {
    pub fn read(root: &Path) -> io::Result<Self> {
        let Some(bytes) = fs_store::read(&root.join("settings.json"))? else {
            return Ok(Self::default());
        };
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let doc: Object = serde_json::from_slice(bytes)?;
        let mut policy = Policy::default();
        policy.discovery_off = doc.get("noAccountDiscovery")?.unwrap_or_default();
        let off: Option<Vec<String>> = doc.get("checkinOff")?;
        policy.set_legacy_off(off.as_deref().unwrap_or_default());
        Ok(Self {
            policy,
            plugin: doc.get("pluginCheckins")?.unwrap_or_default(),
            workbuddy: doc.get("workbuddyCheckin")?.unwrap_or_default(),
            trae: doc.get("traeCheckin")?.unwrap_or_default(),
            minimax: doc.get("minimaxCheckin")?.unwrap_or_default(),
            qoder: doc.get("qoderCheckin")?.unwrap_or_default(),
        })
    }

    pub fn automatic(&self, raw: &str, route: Route) -> bool {
        let site = match route {
            Route::Legacy(site) => site,
            Route::Hook => {
                if let Some(on) = self.plugin.0.get(raw) {
                    return *on;
                }
                let Some(site) = LegacySite::from_id(raw) else {
                    return false;
                };
                site
            }
        };
        match site {
            LegacySite::WorkBuddy => self.workbuddy,
            LegacySite::TraeCn => self.trae,
            LegacySite::MiniMaxCode | LegacySite::MiniMaxCodeGlobal => self.minimax,
            LegacySite::Qoder | LegacySite::QoderCn => self.qoder,
        }
    }
}

#[derive(Default)]
struct Switches(BTreeMap<String, bool>);

impl<'de> Deserialize<'de> for Switches {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Exact;

        impl<'de> Visitor<'de> for Exact {
            type Value = Switches;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an exact provider-to-check-in-switch map")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Switches, M::Error> {
                let mut values = BTreeMap::new();
                while let Some((provider, on)) = map.next_entry::<String, bool>()? {
                    if values.insert(provider, on).is_some() {
                        return Err(M::Error::custom("duplicate check-in provider"));
                    }
                }
                Ok(Switches(values))
            }
        }

        de.deserialize_map(Exact)
    }
}
