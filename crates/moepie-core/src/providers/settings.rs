//! The private file format and the boundary shared with routing and management.
//! Only `ProviderView` belongs in a management response. Persistent records
//! contain credentials, proxies, arbitrary headers and request bodies.

use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use thiserror::Error;

/// JSON fields owned by another subsystem, or literal fields of an extra body.
/// Keep number precision and embedded objects across unrelated edits.
pub type JsonFields = BTreeMap<String, Box<RawValue>>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Chat,
    Responses,
    Anthropic,
    Gemini,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Endpoints {
    pub chat: Option<String>,
    pub responses: Option<String>,
    pub anthropic: Option<String>,
    pub gemini: Option<String>,
}

/// The allowlist of non-secret F2 form fields. Keep free-form values out.
#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderOptions {
    pub first_token_seconds: u32,
    pub patience_seconds: i32,
    pub pass_user_agent: bool,
    pub native_compaction: bool,
    pub pin_upstream: bool,
}

pub(super) const MAX_FIRST_TOKEN: u32 = 600;
pub(super) const MAX_PATIENCE: i32 = 240;

/// The closed, non-secret subset that F2 can replace. The schema is also
/// included in the revision so old forms cannot overwrite a changed schema.
pub(super) static FORM: LazyLock<serde_json::Value> = LazyLock::new(|| {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": [],
        "x-moepie-order": ["firstTokenSeconds", "patienceSeconds", "passUserAgent", "nativeCompaction", "pinUpstream"],
        "properties": {
            "firstTokenSeconds": {"title":"provider.firstTokenSeconds", "type":"integer", "minimum":0, "maximum": MAX_FIRST_TOKEN},
            "patienceSeconds": {"title":"provider.patienceSeconds", "type":"integer", "minimum":-1, "maximum": MAX_PATIENCE},
            "passUserAgent": {"title":"provider.passUserAgent", "type":"boolean", "default":false},
            "nativeCompaction": {"title":"provider.nativeCompaction", "type":"boolean", "default":false},
            "pinUpstream": {"title":"provider.pinUpstream", "type":"boolean", "default":false}
        }
    })
});

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOptionsForm<'a> {
    pub revision: String,
    pub schema: &'static serde_json::Value,
    pub values: &'a ProviderOptions,
    pub configured_secrets: &'static [&'static str],
}

impl ProviderSettings {
    pub fn options_form(&self) -> ProviderOptionsForm<'_> {
        ProviderOptionsForm {
            revision: self.revision(),
            schema: &FORM,
            values: &self.options,
            configured_secrets: &[],
        }
    }
}

/// Ordered, private credential settings. A replacement keeps the opaque ID.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderKey {
    pub id: String,
    pub label: Option<String>,
    pub(super) secret: String,
    pub enabled: bool,
    pub off_until: Option<String>,
    pub protocol: Option<Protocol>,
    #[serde(default)]
    pub weight: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub models: Option<Vec<String>>,
    pub proxy: Option<String>,
    pub max_concurrency: Option<u32>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderSettings {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub preset: Option<String>,
    pub endpoints: Endpoints,
    pub models: Vec<String>,
    #[serde(default)]
    pub keys: Vec<ProviderKey>,
    pub decide: Option<String>,
    /// The editor's preferred base can also be a decision API.
    #[serde(rename = "baseAPI")]
    pub base_api: Option<String>,
    #[serde(default)]
    pub account_only: bool,
    pub proxy: Option<String>,
    pub auth_header: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub extra_body: JsonFields,
    #[serde(default)]
    pub options: ProviderOptions,
    #[serde(default)]
    pub discovery: JsonFields,
    #[serde(default)]
    pub routing: JsonFields,
    #[serde(default)]
    pub billing: JsonFields,
    #[serde(default)]
    pub accounts: JsonFields,
    #[serde(default)]
    pub display: JsonFields,
    #[serde(default)]
    pub transport: JsonFields,
    #[serde(default)]
    pub history: JsonFields,
    #[serde(default)]
    pub(super) generation: String,
}

/// An immutable generation for request handling. Keep its Arc across a request.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderSet {
    pub version: u32,
    pub providers: Vec<ProviderSettings>,
}

/// The managed part of an edit. `None` keeps existing keys, `Some(vec![])`
/// explicitly removes all of them. Private fields never come from this form.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderInput {
    pub name: String,
    pub enabled: bool,
    pub models: Vec<String>,
    pub endpoints: Endpoints,
    pub preset: Option<String>,
    pub options: Option<ProviderOptions>,
    pub keys: Option<Vec<String>>,
}

/// A write-only F2 request. `parse` deliberately hides serde diagnostics.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialInput {
    pub label: Option<String>,
    pub secret: String,
}

impl CredentialInput {
    pub fn parse(bytes: &[u8]) -> Result<Self, ProviderError> {
        let input: Self = form(bytes)?;
        if input.secret.trim().is_empty() {
            return Err(ProviderError::Key.at("secret"));
        }
        Ok(input)
    }
}

impl ProviderInput {
    pub fn parse(bytes: &[u8]) -> Result<Self, ProviderError> {
        form(bytes)
    }
}

fn form<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, ProviderError> {
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(ProviderError::Invalid);
    }
    super::diagnostics::decode(bytes)
}

#[derive(Serialize)]
pub struct CredentialRef {
    pub id: String,
    pub label: Option<String>,
}

/// Required F2 account fields. Filled by the account service when present.
#[derive(Serialize)]
pub struct ProviderAccountRef {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub active: bool,
}

/// The provider library supplies an empty subscription list.
#[derive(Serialize)]
pub struct ProviderView {
    pub id: String,
    pub revision: String,
    pub name: String,
    pub enabled: bool,
    pub ready: bool,
    pub endpoints: Endpoints,
    pub models: Vec<String>,
    pub preset: Option<String>,
    pub options: ProviderOptions,
    pub credentials: Vec<CredentialRef>,
    pub accounts: Vec<ProviderAccountRef>,
}

/// Deliberately carries neither serde errors nor input values.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProviderError {
    #[error("cannot access the provider file")]
    Io,
    #[error("provider file is missing")]
    Missing,
    #[error("provider file already exists")]
    Exists,
    #[error("provider file is busy")]
    Busy,
    #[error("cannot preserve the provider file")]
    Backup,
    #[error("cannot allocate a credential or revision id")]
    Random,
    #[error("{problem} at {path}")]
    Field {
        path: String,
        problem: Box<ProviderError>,
    },
    #[error("invalid provider configuration")]
    Invalid,
    #[error("provider file was written by a newer version")]
    NewerVersion,
    #[error("unsupported provider configuration version")]
    Version,
    #[error("invalid or duplicate provider id")]
    Id,
    #[error("invalid provider endpoint")]
    Endpoint,
    #[error("invalid or duplicate model")]
    Models,
    #[error("invalid proxy")]
    Proxy,
    #[error("invalid request header")]
    Header,
    #[error("invalid extra body")]
    ExtraBody,
    #[error("invalid provider option")]
    Options,
    #[error("invalid or duplicate credential")]
    Key,
    #[error("keep at least one credential enabled")]
    LastKey,
    #[error("unknown preset, region or plan")]
    Preset,
    #[error("provider or credential not found")]
    NotFound,
    #[error("provider revision has changed")]
    Conflict,
}

/// Blocking file operations except for `snapshot`. Compare the parent revision
/// and apply a local edit under one file lock, including credential changes.
/// An edit must be short, do no IO and never enter the store recursively.
pub trait ProviderStore: Send + Sync {
    fn snapshot(&self) -> Arc<ProviderSet>;
    fn reload(&self) -> Result<Arc<ProviderSet>, ProviderError>;
    fn insert(&self, provider: ProviderSettings) -> Result<Arc<ProviderSet>, ProviderError>;
    fn update(
        &self,
        id: &str,
        revision: &str,
        edit: impl FnOnce(&mut ProviderSettings) -> Result<(), ProviderError>,
    ) -> Result<Arc<ProviderSet>, ProviderError>;
    fn delete(&self, id: &str, revision: &str) -> Result<Arc<ProviderSet>, ProviderError>;
}
