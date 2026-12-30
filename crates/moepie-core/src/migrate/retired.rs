//! Offline handover of 0.1.x subscription seats to the E1 plugin store.
mod candidates;
mod credentials;
mod publish;

use super::{Error, Result, engine, locate, provider, tree};
use crate::plugins::store;
pub(super) use publish::{Publication, undo};
use serde::{Deserialize, Serialize};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

pub(crate) const PACKAGES: [(&str, &str, &str); 13] = [
    (
        "commandcode-plan",
        "@magpie-community/opencode-commandcode-auth",
        "0.1.41",
    ),
    ("cursor", "@magpie-community/opencode-cursor-auth", "0.2.89"),
    ("devin", "@magpie-community/opencode-devin-auth", "0.1.60"),
    (
        "factory",
        "@magpie-community/opencode-factory-auth",
        "0.1.77",
    ),
    ("grok", "@magpie-community/opencode-grok-auth", "0.2.19"),
    ("kiro", "@magpie-community/opencode-kiro-auth", "0.1.62"),
    ("mimo-app", "@magpie-community/opencode-mimo-auth", "0.1.14"),
    ("qoder", "@magpie-community/opencode-qoder-auth", "0.2.114"),
    (
        "qoder-cn",
        "@magpie-community/opencode-qoder-auth",
        "0.2.114",
    ),
    (
        "workbuddy",
        "@magpie-community/opencode-workbuddy-auth",
        "0.2.92",
    ),
    (
        "workbuddy-ai",
        "@magpie-community/opencode-workbuddy-auth",
        "0.2.92",
    ),
    ("zcode", "@magpie-community/opencode-zcode-auth", "0.1.89"),
    ("zed", "@magpie-community/opencode-zed-auth", "0.1.24"),
];

fn definition(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    PACKAGES.into_iter().find(|p| p.0 == id)
}

pub(crate) fn package(id: &str) -> Option<(&'static str, &'static str)> {
    definition(id).map(|(_, name, version)| (name, version))
}

type Raw = Box<RawValue>;
type Fields = BTreeMap<String, Raw>;
const STATE: &str = "v2/retired-accounts.json";
const GROK_HOME: &str = "v2/retired-grok-";
const LOGINS: &str = "logins.json";
const AUTH: &str = "plugin-auth.json";
const PLUGINS: &str = "plugins.json";
const LIMIT: u64 = 32 << 20;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completed {
    seats: BTreeSet<String>,
}

#[derive(Default, Deserialize)]
struct Moved {
    state: String,
    backup: Option<Vec<Raw>>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Plan {
    pub notes: Vec<String>,
    files: BTreeMap<&'static str, Vec<u8>>,
    previous: BTreeMap<&'static str, Option<String>>,
    grok_homes: BTreeMap<String, Vec<u8>>,
}

fn read_bytes(root: &Path, file: &'static str) -> Result<Option<Vec<u8>>> {
    let path = root.join(file);
    if !locate::exists(&path)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::Config(file));
    }
    Ok(Some(bytes))
}

fn decode<T: serde::de::DeserializeOwned + Default>(
    file: &'static str,
    bytes: Option<&[u8]>,
) -> Result<T> {
    bytes.map_or_else(
        || Ok(T::default()),
        |bytes| serde_json::from_slice(bytes).map_err(|_| Error::Config(file)),
    )
}

fn read<T: serde::de::DeserializeOwned + Default>(root: &Path, file: &'static str) -> Result<T> {
    decode(file, read_bytes(root, file)?.as_deref())
}

fn nullable<T: serde::de::DeserializeOwned + Default>(
    root: &Path,
    file: &'static str,
) -> Result<T> {
    read::<Option<T>>(root, file).map(Option::unwrap_or_default)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains(['/', '@', '#'])
        && !id.contains(char::is_whitespace)
        && !id.contains(char::is_control)
}

fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn hex_hash(s: &str) -> String {
    hash_bytes(s.as_bytes())
}

struct Row {
    agent: &'static str,
    package: &'static str,
    version: &'static str,
    user: String,
    id: String,
    home: String,
    plan: String,
    auth: Value,
    raw: Fields,
}

impl Row {
    fn parse(raw: &RawValue) -> Option<Self> {
        let data: Value = serde_json::from_str(raw.get()).ok()?;
        let (agent, package, version) = definition(text(&data["agent"]))?;
        let user = text(&data["user"]);
        let id = text(&data["id"]);
        let id = if id.is_empty() {
            hex_hash(&format!(
                "magpie login\n{agent}\n{}",
                user.trim().to_lowercase()
            ))[..16]
                .into()
        } else {
            id.into()
        };
        let auth = text(&data["auth"]);
        let auth = if auth.is_empty() {
            data["auth"].clone()
        } else {
            serde_json::from_str(auth).unwrap_or_default()
        };
        Some(Self {
            agent,
            package,
            version,
            user: user.into(),
            id,
            auth,
            home: text(&data["home"]).into(),
            plan: text(&data["plan"]).into(),
            raw: serde_json::from_str(raw.get()).ok()?,
        })
    }

    fn key(&self) -> String {
        hex_hash(&format!("{}\n{}", self.agent, self.id.to_lowercase()))
    }

    fn set_flag(&mut self, name: &str, value: bool) -> Result<()> {
        self.raw.insert(
            name.into(),
            to_raw_value(&value).map_err(|_| Error::Storage)?,
        );
        Ok(())
    }

    fn flag(&self, name: &str) -> bool {
        self.raw
            .get(name)
            .is_some_and(|value| value.get() == "true")
    }

    fn has(&self, name: &str) -> bool {
        self.raw
            .get(name)
            .is_some_and(|raw| !matches!(raw.get(), "null" | "\"\""))
    }

    fn seat(mut self, slot: &str) -> Result<Raw> {
        // Credentials and original paths stay in the original row. E1 sees
        // only the login state and account references on its new row.
        self.raw.remove("auth");
        for (field, value) in [
            ("agent", format!("plugin:{}", self.agent)),
            ("home", slot.into()),
            ("id", self.id),
        ] {
            self.raw.insert(
                field.into(),
                to_raw_value(&value).map_err(|_| Error::Storage)?,
            );
        }
        to_raw_value(&self.raw).map_err(|_| Error::Storage)
    }
}

type Moves = BTreeMap<String, Moved>;

fn candidate_rejection(row: &Row, moved: &Moves) -> Option<&'static str> {
    if moved
        .get(row.agent)
        .is_some_and(|m| matches!(m.state.as_str(), "removed" | "plugin"))
    {
        return Some(
            "legacy move already completed or plugin removed; review the existing plugin in Plugins",
        );
    }
    if !valid_id(&row.id) || row.user.trim().is_empty() || row.user.contains(char::is_control) {
        return Some("no valid saved account identity; sign in to the community plugin");
    }
    None
}

fn selected_plugin(list: &store::List, row: &Row) -> std::result::Result<String, &'static str> {
    let spec = match list
        .plugins
        .iter()
        .find(|p| store::package(&p.spec) == row.package)
    {
        Some(entry) if entry.off => return Err("community plugin is off; enable it to retry"),
        Some(entry) => entry.spec.clone(),
        None => format!("{}@{}", row.package, row.version),
    };
    if list
        .prefer
        .get(row.agent)
        .is_some_and(|choice| choice != &spec)
    {
        return Err("a different plugin is preferred; select the community plugin to retry");
    }
    Ok(spec)
}

fn unused_slot(
    row: &Row,
    key: &str,
    body: &Value,
    auth: &Fields,
    logins: &[Raw],
) -> std::result::Result<String, &'static str> {
    let provider = row.agent;
    let prefix = format!("{provider}#");
    for old in auth
        .iter()
        .filter(|(slot, _)| slot.as_str() == provider || slot.starts_with(&prefix))
        .filter_map(|(_, raw)| serde_json::from_str::<Value>(raw.get()).ok())
        .filter(usable)
    {
        if same_identity(&old, body, &row.user) {
            return Err("existing plugin seat uses this identity; review the existing plugin seat");
        }
        if same_secret(provider, &old, body) {
            return Err(
                "matching plugin credential already exists; review the existing plugin seat",
            );
        }
    }
    let mut homes = BTreeSet::new();
    for saved in logins
        .iter()
        .filter_map(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .filter(|saved| text(&saved["agent"]).strip_prefix("plugin:") == Some(provider))
    {
        if text(&saved["id"]).eq_ignore_ascii_case(&row.id)
            || text(&saved["user"])
                .trim()
                .eq_ignore_ascii_case(row.user.trim())
        {
            return Err("existing plugin seat uses this identity; review the existing plugin seat");
        }
        // Sign-out can leave the login row behind. Projection matches home
        // before it checks whether that row is hidden.
        homes.insert(text(&saved["home"]).to_owned());
    }
    let occupied = |slot: &str| auth.contains_key(slot) || homes.contains(slot);
    if !occupied(provider) {
        return Ok(provider.into());
    }
    let slot = format!("{provider}#{}", &key[..16]);
    if occupied(&slot) {
        return Err("credential slot already occupied; review existing plugin seats");
    }
    Ok(slot)
}

fn usable(value: &Value) -> bool {
    matches!(text(&value["type"]), "api" | "oauth")
}

fn identities(body: &Value) -> impl Iterator<Item = &str> {
    [
        &body["accountId"],
        &body["email"],
        &body["metadata"]["email"],
        &body["uid"],
        &body["userId"],
        &body["metadata"]["userId"],
    ]
    .into_iter()
    .map(|value| text(value).trim())
    .filter(|name| !name.is_empty())
}

fn same_identity(old: &Value, body: &Value, legacy_user: &str) -> bool {
    let legacy_user = legacy_user.trim().to_lowercase();
    identities(old).any(|name| {
        let name = name.to_lowercase();
        name == legacy_user || identities(body).any(|other| name == other.to_lowercase())
    })
}

fn same_secret(provider: &str, a: &Value, b: &Value) -> bool {
    ["key", "access", "refresh"].into_iter().any(|k| {
        // MiMo's access field contains cookies, which can be absent in
        // every seat. The refresh credential carries the account's token.
        !(provider == "mimo-app" && k == "access") && !text(&a[k]).is_empty() && a[k] == b[k]
    })
}

type SideHome = (String, Vec<u8>);

fn checked_credentials(
    source: &Path,
    live: &Path,
    row: &Row,
    key: &str,
) -> Result<std::result::Result<(Value, Option<SideHome>), &'static str>> {
    let unavailable = "verifiable sign-in unavailable inside the data directory; sign in to the community plugin or restore the matching saved sign-in and retry";
    if row.agent == "cursor" {
        return Ok(Err(
            "saved row cannot attest to the current CLI identity; use the community plugin’s Cursor CLI sign-in after verifying the account",
        ));
    }
    if row.agent == "grok" {
        let home = format!("{GROK_HOME}{key}");
        if locate::exists(&source.join(&home))? {
            return Ok(Err(
                "private plugin home already exists; review the existing plugin seat",
            ));
        }
        return Ok(credentials::grok(source, live, row, Path::new(&home))
            .map(|(body, bytes)| (body, Some((home, bytes))))
            .ok_or(unavailable));
    }
    Ok(credentials::convert(source, live, row, key)
        .map(|body| (body, None))
        .ok_or(unavailable))
}

impl Plan {
    pub(super) fn read(source: &Path, live: &Path) -> Result<Self> {
        let mut result = Self {
            notes: Vec::new(),
            files: BTreeMap::new(),
            previous: BTreeMap::new(),
            grok_homes: BTreeMap::new(),
        };
        match result.convert(source, live) {
            // A damaged primary stays byte-for-byte, including its backup.
            // The user can restore the last good generation and run again.
            Err(Error::Config(file)) => {
                result.notes.push(format!("Retired subscriptions skipped. Repair {file} using its last good copy and rerun import-legacy."));
                Ok(result)
            }
            Err(err) => Err(err),
            Ok(()) => Ok(result),
        }
    }

    fn read_target<T: serde::de::DeserializeOwned + Default>(
        &mut self,
        source: &Path,
        file: &'static str,
    ) -> Result<T> {
        let bytes = read_bytes(source, file)?;
        self.previous.insert(file, bytes.as_deref().map(hash_bytes));
        decode(file, bytes.as_deref())
    }

    fn convert(&mut self, source: &Path, live: &Path) -> Result<()> {
        if super::account_discovery_off(source)? {
            self.notes.push("Retired subscriptions skipped because account discovery is off. Enable account discovery and rerun import-legacy when ready.".into());
            return Ok(());
        }
        let mut logins: Vec<Raw> = self
            .read_target::<Option<_>>(source, LOGINS)?
            .unwrap_or_default();
        let moved: Moves = nullable(source, "migrations.json")?;
        let rows = candidates::read_rows(source, live, &logins, &moved, &mut self.notes)?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut completed: Completed = self.read_target(source, STATE)?;
        let mut auth: Fields = self
            .read_target::<Option<_>>(source, AUTH)?
            .unwrap_or_default();
        let mut plugins: store::List = self
            .read_target::<Option<_>>(source, PLUGINS)?
            .unwrap_or_default();
        let original_count = logins.len();
        let mut diagnostics: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for row in rows {
            let provider = row.agent;
            let skip = |notes: &mut BTreeMap<_, _>, reason| {
                *notes.entry((provider, reason)).or_insert(0) += 1
            };
            let key = row.key();
            if completed.seats.contains(&key) {
                continue;
            }
            if let Some(reason) = candidate_rejection(&row, &moved) {
                skip(&mut diagnostics, reason);
                continue;
            }
            let spec = match selected_plugin(&plugins, &row) {
                Ok(spec) => spec,
                Err(reason) => {
                    skip(&mut diagnostics, reason);
                    continue;
                }
            };
            let (mut body, side_home) = match checked_credentials(source, live, &row, &key)? {
                Ok(ready) => ready,
                Err(reason) => {
                    skip(&mut diagnostics, reason);
                    continue;
                }
            };
            let slot = match unused_slot(&row, &key, &body, &auth, &logins) {
                Ok(slot) => slot,
                Err(reason) => {
                    skip(&mut diagnostics, reason);
                    continue;
                }
            };
            body["__moepiePackage"] = json!(row.package);
            let body = to_raw_value(&body).map_err(|_| Error::Storage)?;
            logins.push(row.seat(&slot)?);
            auth.insert(slot, body);
            if let Some((home, bytes)) = side_home {
                self.grok_homes.insert(home, bytes);
            }
            if !plugins.plugins.iter().any(|e| e.spec == spec) {
                plugins.plugins.push(store::Entry {
                    spec: spec.clone(),
                    ..Default::default()
                });
            }
            plugins.prefer.entry(provider.into()).or_insert(spec);
            completed.seats.insert(key);
        }
        let count = logins.len() - original_count;
        for ((id, reason), count) in diagnostics {
            self.notes
                .push(format!("Retired {id}: {count} skipped. {reason}."));
        }
        if count != 0 {
            #[cfg(windows)]
            if let Some(file) = publish::protected_file(source)? {
                self.notes.push(format!("Retired subscriptions skipped. {file} is read-only. Keep it protected or make it writable and rerun import-legacy."));
                self.grok_homes.clear();
                return Ok(());
            }
            self.notes.push(format!("Retired subscriptions: {count} accounts converted to their community plugins. Install missing packages from Plugins. Original records retained."));
            self.files.insert(PLUGINS, engine::json(&plugins)?);
            self.files.insert(LOGINS, engine::json(&logins)?);
            self.files.insert(AUTH, engine::json(&auth)?);
            self.files.insert(STATE, engine::json(&completed)?);
        }
        Ok(())
    }

    pub(super) fn staging_space(&self, root: &Path) -> Result<u64> {
        let mut bytes: u64 = self.grok_homes.values().map(|b| b.len() as u64).sum();
        for (name, next) in &self.files {
            let old = root.join(name);
            if locate::exists(&old)? {
                bytes = bytes.saturating_add(fs::metadata(old)?.len());
            }
            // One staged generation, plus an atomic replacement beside the target.
            bytes = bytes.saturating_add((next.len() as u64).saturating_mul(2));
        }
        Ok(bytes)
    }
}

fn proof(root: &Path, relative: &str) -> Result<Option<String>> {
    let path = root.join(relative);
    locate::exists(&path)?
        .then(|| tree::hash(&path))
        .transpose()
}
