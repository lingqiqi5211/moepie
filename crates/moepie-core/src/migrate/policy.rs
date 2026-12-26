//! Gateway policy is always staged together. Never invoke first-run setup here:
//! it could mirror a port into the public file before publication.
use super::{
    engine,
    locate::{exists, validate},
    provider::{self, Links},
    tree, *,
};
use crate::{
    access::{self, KeyStore},
    gateway_settings::{GatewayFile, GatewaySettings},
    providers::ProviderSet,
    routes::groups::GroupFile,
};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fs};

mod callers;
mod groups;
mod rules;
mod settings;
mod supplement;

pub(super) struct Policy;
pub(super) const FILES: [&str; 4] = [
    "v2/groups.json",
    "v2/gateway.json",
    "v2/gateway-keys.json",
    "v2/oidc-rules.json",
];

pub(super) fn hashes(v2: &Path) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    for name in FILES {
        let path = v2.join(&name[3..]);
        if exists(&path)? {
            hashes.insert(name.into(), tree::hash(&path)?);
        }
    }
    Ok(hashes)
}

#[derive(Default)]
struct Output {
    files: BTreeMap<String, Vec<u8>>,
    notes: Vec<String>,
}
impl Output {
    fn isolate(&mut self, kind: &str, index: usize, raw: &RawValue, reason: &str) {
        let path = format!("disabled/{kind}-{index}.json");
        self.notes.push(format!(
            "{kind} #{index} disabled ({reason}). Private original in {path}."
        ));
        self.files.insert(path, raw.get().as_bytes().to_vec());
    }
    fn build(source: &Path, providers: ProviderSet, links: &Links) -> Result<Self> {
        require_dir(source)?;
        let mut out = Self::default();
        let old = provider::read(source, "settings.json", &mut out.notes)?;
        let settings = settings::project(&old, &mut out.notes)?;
        groups::convert(source, providers, &settings, &mut out)?;
        callers::convert(source, old, links, &mut out)?;
        out.files.insert(
            "gateway.json".into(),
            GatewayFile::import_bytes(settings).map_err(|_| Error::Config)?,
        );
        Ok(out)
    }
    fn estimate(self, notes: &mut Vec<String>) -> u64 {
        for note in self.notes {
            if !note.starts_with("Using ") || !notes.contains(&note) {
                notes.push(note);
            }
        }
        self.files.values().fold(0u64, |size, b| {
            size.saturating_add(b.len() as u64).saturating_add(4096)
        })
    }
    fn write(self, v2: &Path, p: &dyn Progress) -> Result<()> {
        require_dir(v2)?;
        let disabled = v2.join("disabled");
        if self.files.keys().any(|name| name.starts_with("disabled/")) && !exists(&disabled)? {
            tree::directory(&disabled, p)?;
        }
        for (name, bytes) in self.files {
            tree::put(&v2.join(name), &bytes, p)?;
        }
        Ok(())
    }
}
fn require_dir(path: &Path) -> Result<()> {
    validate(path)?;
    if !path.is_dir() {
        return Err(Error::Environment);
    }
    Ok(())
}
fn providers(bytes: &[u8]) -> Result<ProviderSet> {
    ProviderSet::parse(bytes).map_err(|_| Error::Config)
}
fn installed(source: &Path, v2: &Path) -> Result<Output> {
    require_dir(v2)?;
    let file = v2.join("providers.json");
    if !exists(&file)? {
        return Err(Error::Config);
    }
    Output::build(
        source,
        providers(&fs::read(file)?)?,
        &engine::load(&v2.join("key-ids.json"))?,
    )
}
struct Silent;
impl Progress for Silent {
    fn stage(&self, _: Stage) {}
    fn usage(&self, _: u64, _: u64) {}
}
impl Step for Policy {
    fn check(&self, source: &Path) -> Result<u64> {
        self.preview(source, &mut vec![])
    }
    fn preview(&self, source: &Path, notes: &mut Vec<String>) -> Result<u64> {
        require_dir(source)?;
        let config = provider::convert(source)?;
        Ok(Output::build(source, providers(&config.bytes)?, &config.links)?.estimate(notes))
    }
    fn install(&self, source: &Path, v2: &Path) -> Result<()> {
        self.stage(source, v2, &Silent)
    }
    fn stage(&self, source: &Path, v2: &Path, p: &dyn Progress) -> Result<()> {
        installed(source, v2)?.write(v2, p)
    }
    fn verify(&self, v2: &Path) -> Result<()> {
        require_dir(v2)?;
        for name in FILES {
            if !exists(&v2.join(&name[3..]))? {
                return Err(Error::Verify);
            }
        }
        let root = v2.parent().ok_or(Error::Environment)?;
        GatewayFile::open(root).map_err(|_| Error::Verify)?;
        GroupFile::open(&v2.join("groups.json")).map_err(|_| Error::Verify)?;
        KeyStore::new(v2.join(access::FILE_NAME))
            .list()
            .map_err(|_| Error::Verify)?;
        rules::verify(root)
    }
    fn supplement(&self, job: &Migration<'_>, root: &Path, check: bool) -> Result<Option<String>> {
        supplement::complete(job, root, check)
    }
}
