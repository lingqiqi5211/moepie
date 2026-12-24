//! models.dev inputs and provider-local facts. The bundle is also the offline
//! fallback. Only the owner of a metadata generation retains its allocations.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Read,
};

use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::value::RawValue;
use thiserror::Error;

use super::{
    Model,
    facts::{Facts, bare},
};

const BUNDLE: &[u8] = include_bytes!("../../../../configs/api.json.gz");
pub(super) const DEV_LIMIT: usize = 64 << 20;

#[derive(Debug, Error)]
pub enum MetadataError {
    #[error("invalid catalog JSON at {0}:{1}")]
    Json(usize, usize),
    #[error("catalog contains no usable models")]
    Empty,
    #[error("catalog exceeds the size limit")]
    TooLarge,
    #[error("cannot decompress the catalog")]
    Compressed,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Vendor {
    #[serde(deserialize_with = "super::null_default")]
    pub name: String,
    #[serde(deserialize_with = "super::null_default")]
    pub api: String,
    #[serde(deserialize_with = "super::null_default")]
    pub models: BTreeMap<String, Record>,
    #[serde(skip)]
    pub levels: std::sync::OnceLock<super::levels::Levels>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Record {
    #[serde(deserialize_with = "super::null_default")]
    pub id: String,
    #[serde(deserialize_with = "super::null_default")]
    pub name: String,
    #[serde(deserialize_with = "super::null_default")]
    pub release_date: String,
    #[serde(deserialize_with = "super::null_default")]
    pub status: String,
    #[serde(deserialize_with = "super::null_default")]
    pub family: String,
    pub temperature: Option<bool>,
    #[serde(deserialize_with = "super::null_default")]
    pub reasoning: bool,
    #[serde(deserialize_with = "super::null_default")]
    reasoning_options: Vec<Reason>,
    #[serde(deserialize_with = "super::null_default")]
    modalities: Modalities,
    pub cost: Option<Box<RawValue>>,
    #[serde(rename = "canonical_model_id")]
    #[serde(deserialize_with = "super::null_default")]
    pub canonical: String,
    provider: Option<Sdk>,
    #[serde(deserialize_with = "super::null_default")]
    limit: Limit,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Sdk {
    #[serde(deserialize_with = "super::null_default")]
    npm: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Reason {
    #[serde(rename = "type")]
    #[serde(deserialize_with = "super::null_default")]
    kind: String,
    #[serde(deserialize_with = "super::null_default")]
    values: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Modalities {
    input: Option<Vec<String>>,
    output: Option<Vec<String>>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Limit {
    #[serde(deserialize_with = "super::null_default")]
    context: i64,
    #[serde(deserialize_with = "super::null_default")]
    input: i64,
    #[serde(deserialize_with = "super::null_default")]
    output: i64,
}

pub fn kinds(values: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for s in values {
        let lower = s.trim().to_lowercase();
        let kind = match lower.split_once('/') {
            Some((ty @ ("text" | "image" | "audio" | "video"), _)) => ty,
            Some(("application", "pdf")) => "pdf",
            _ => &lower,
        };
        if !kind.is_empty() && !out.iter().any(|s| s == kind) {
            out.push(kind.to_string());
        }
    }
    out
}

pub(super) fn window(n: u32) -> u32 {
    if n >= 2048 { n } else { 0 }
}

impl Record {
    pub fn api(&self) -> Option<crate::providers::Protocol> {
        use crate::providers::Protocol;
        match self.provider.as_ref()?.npm.as_str() {
            "@ai-sdk/openai" => Some(Protocol::Responses),
            "@ai-sdk/anthropic" => Some(Protocol::Anthropic),
            "@ai-sdk/google" => Some(Protocol::Gemini),
            _ => None,
        }
    }
    pub fn context(&self) -> u32 {
        [self.limit.input, self.limit.context]
            .into_iter()
            .filter_map(|n| u32::try_from(n).ok())
            .filter(|n| *n >= 2048)
            .min()
            .unwrap_or_default()
    }
    pub fn output(&self) -> u32 {
        self.limit.output.try_into().unwrap_or_default()
    }
    pub fn images(&self) -> bool {
        self.modalities.input.iter().flatten().any(|s| s == "image")
    }
    pub fn efforts(&self) -> &[String] {
        self.reasoning_options
            .iter()
            .rev()
            .find(|o| o.kind == "effort")
            .map_or(&[], |o| &o.values)
    }
    pub fn budgeted(&self) -> bool {
        self.reasoning_options
            .iter()
            .any(|o| o.kind == "budget_tokens")
    }
    fn levels(&self, provider: &str) -> Vec<String> {
        let mut levels = self.efforts().to_vec();
        if matches!(
            provider,
            "deepseek" | "kimi-code-plan-cn" | "kimi-code-plan-global"
        ) && !levels.is_empty()
            && !levels.iter().any(|s| s == "none")
            && self.reasoning_options.iter().any(|o| o.kind == "toggle")
        {
            levels.insert(0, "none".into());
        }
        levels
    }
    fn text(&self) -> bool {
        if let Some(out) = &self.modalities.output
            && !out.is_empty()
            && !out.iter().any(|s| s == "text")
        {
            return false;
        }
        Self::text_id(&self.id)
    }
    pub(super) fn text_id(id: &str) -> bool {
        ![
            "embed",
            "-tts",
            "image",
            "audio",
            "-live",
            "robotics",
            "computer-use",
            "deep-research",
            "transcribe",
            "realtime",
            "moderation",
            "whisper",
            "dall-e",
            "sora",
        ]
        .iter()
        .any(|bad| id.contains(bad))
    }
    pub fn modalities(&self) -> (Option<Vec<String>>, Option<Vec<String>>) {
        (
            self.modalities.input.as_deref().map(kinds),
            self.modalities.output.as_deref().map(kinds),
        )
    }
    fn model(&self, provider: &str, efforts: Vec<String>) -> Model {
        let (inputs, outputs) = self.modalities();
        Model {
            id: self.id.clone(),
            name: self.name.clone(),
            provider: provider.into(),
            released: self.release_date.clone(),
            context: self.context(),
            output: self.output(),
            temperature: self.temperature,
            images: self.images(),
            image_input: inputs.as_ref().map(|v| v.iter().any(|k| k == "image")),
            inputs,
            outputs,
            reasoning: self.reasoning || !efforts.is_empty(),
            efforts,
            cost: self.cost.clone(),
            ..Model::default()
        }
    }
}

impl Vendor {
    pub fn levels(&self, m: &Record, pid: &str) -> Vec<String> {
        if !m.efforts().is_empty() || !m.reasoning || m.family.is_empty() || m.budgeted() {
            return m.levels(pid);
        }
        self.models
            .values()
            .filter(|x| {
                x.family == m.family
                    && x.reasoning
                    && x.id != m.id
                    && !x.efforts().is_empty()
                    && (m.release_date.is_empty() || x.release_date <= m.release_date)
            })
            .max_by_key(|x| (&x.release_date, &x.id))
            .map(|x| x.levels(pid))
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub struct Metadata {
    pub(super) vendors: BTreeMap<String, Vendor>,
    pub(super) labs: HashMap<String, Record>,
    pub(super) facts: HashMap<String, Facts>,
    pub(super) spelling: HashMap<String, String>,
    pub(super) listed: HashSet<String>,
    pub(super) canonical: HashSet<String>,
    pub(super) equivalents: HashMap<String, String>,
}

fn decode<T: serde::de::DeserializeOwned>(b: &[u8]) -> Result<T, MetadataError> {
    if b.len() > DEV_LIMIT {
        return Err(MetadataError::TooLarge);
    }
    serde_json::from_slice(b).map_err(|e| MetadataError::Json(e.line(), e.column()))
}

impl Metadata {
    pub fn bundled() -> Result<Self, MetadataError> {
        Self::with_labs(None)
    }
    pub fn with_labs(labs: Option<&[u8]>) -> Result<Self, MetadataError> {
        let mut buf = Vec::with_capacity(16 << 20);
        GzDecoder::new(BUNDLE)
            .take(DEV_LIMIT as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| MetadataError::Compressed)?;
        Self::parse(&buf, labs)
    }
    pub fn parse(api: &[u8], labs: Option<&[u8]>) -> Result<Self, MetadataError> {
        let mut vendors: BTreeMap<String, Vendor> = decode(api)?;
        if !vendors
            .values()
            .any(|p| p.models.keys().any(|k| !k.trim().is_empty()))
        {
            return Err(MetadataError::Empty);
        }
        for p in vendors.values_mut() {
            for (key, m) in &mut p.models {
                if key.trim().is_empty()
                    || m.cost.as_ref().is_some_and(|c| !c.get().starts_with('{'))
                {
                    return Err(MetadataError::Empty);
                }
                if m.id.is_empty() {
                    m.id.clone_from(key);
                }
            }
        }
        let labs = if let Some(b) = labs {
            Self::parse_labs(b)?
        } else {
            BTreeMap::new()
        };
        let mut meta = Self {
            vendors,
            ..Self::default()
        };
        meta.index(labs);
        Ok(meta)
    }
    pub(super) fn parse_labs(b: &[u8]) -> Result<BTreeMap<String, Record>, MetadataError> {
        let labs: BTreeMap<String, Record> = decode(b)?;
        if labs.is_empty() {
            return Err(MetadataError::Empty);
        }
        Ok(labs)
    }
    pub fn providers(&self) -> impl Iterator<Item = &str> {
        self.vendors.keys().map(String::as_str)
    }
    pub fn ids(&self, pid: &str) -> impl Iterator<Item = &str> {
        self.vendors
            .get(pid)
            .into_iter()
            .flat_map(|p| p.models.keys().map(String::as_str))
    }
    pub fn provider_name(&self, pid: &str) -> Option<&str> {
        self.vendors.get(pid).map(|p| p.name.as_str())
    }
    pub fn at_endpoint(&self, base: &str) -> Vec<&str> {
        let base = base.trim().trim_end_matches('/');
        self.vendors
            .iter()
            .filter(|(_, p)| {
                !base.is_empty()
                    && p.api
                        .trim()
                        .trim_end_matches('/')
                        .eq_ignore_ascii_case(base)
            })
            .map(|(id, _)| id.as_str())
            .collect()
    }
    pub fn deprecated(&self, pid: &str, id: &str) -> bool {
        self.vendors
            .get(pid)
            .and_then(|p| p.models.get(id))
            .is_some_and(|m| m.status == "deprecated")
    }
    pub fn provider(&self, pid: &str) -> Vec<Model> {
        let Some(v) = self.vendors.get(pid) else {
            return Vec::new();
        };
        let mut out: Vec<_> = v
            .models
            .values()
            .filter(|m| m.text())
            .map(|m| m.model(pid, v.levels(m, pid)))
            .collect();
        out.sort_by(|a, b| b.released.cmp(&a.released).then(a.id.cmp(&b.id)));
        out
    }
    pub fn newest_first<'a>(&self, models: &'a [Model]) -> Vec<&'a Model> {
        let mut rows: Vec<_> = models
            .iter()
            .map(|m| {
                let date = if m.released.is_empty() {
                    self.released(&m.id)
                } else {
                    &m.released
                };
                let name = if m.name.is_empty() { &m.id } else { &m.name };
                (date, name.to_lowercase(), m)
            })
            .collect();
        rows.sort_by(|a, b| {
            b.0.cmp(a.0).then_with(|| {
                if a.0.is_empty() {
                    std::cmp::Ordering::Equal
                } else {
                    a.1.cmp(&b.1)
                }
            })
        });
        rows.into_iter().map(|(_, _, m)| m).collect()
    }
    pub fn lists(&self, id: &str) -> bool {
        self.listed.contains(&bare(id))
    }
}
