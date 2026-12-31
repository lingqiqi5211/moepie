//! Only declared facts cross the host boundary. Loader output is private to Bun.
use super::*;
use moepie_protocol::Protocol;

pub fn model_protocol(provider: &str, npm: &str, api_id: &str) -> Protocol {
    match npm {
        "@ai-sdk/anthropic" | "@ai-sdk/google-vertex/anthropic" => Protocol::Messages,
        "@ai-sdk/openai" | "@ai-sdk/azure" => Protocol::Responses,
        "@ai-sdk/google" => Protocol::Gemini,
        _ if npm == "@ai-sdk/github-copilot" || provider.starts_with("github-copilot") => {
            let generation = api_id
                .strip_prefix("gpt-")
                .and_then(|tail| tail.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|s| s.parse::<u64>().ok());
            if generation.is_some_and(|n| n >= 5) && !api_id.starts_with("gpt-5-mini") {
                Protocol::Responses
            } else {
                Protocol::Chat
            }
        }
        _ => Protocol::Chat,
    }
}

impl Model {
    pub fn native_id(&self) -> &str {
        if self.api_id.is_empty() {
            &self.id
        } else {
            &self.api_id
        }
    }

    pub fn protocol(&self, provider: &str) -> Protocol {
        model_protocol(provider, &self.npm, self.native_id())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub spec: String,
    pub name: String,
    pub npm: String,
    pub api: String,
    pub single: bool,
    pub icon: String,
    pub max_concurrency: u32,
    pub max_accounts: u32,
    pub accounts: Vec<Account>,
    pub methods: Vec<Method>,
    pub options: Vec<Switch>,
    pub models: Vec<Model>,
    pub usage: bool,
    pub checkin: bool,
    pub fell_back: bool,
    pub decide: bool,
    pub searches: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Account {
    pub key: String,
    pub binding: String,
    /// Public reference derived in Bun. Legacy credentials omit it.
    #[serde(default)]
    pub seat: String,
    /// This generation minted a keyless credential in memory, with discovery off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public: bool,
    pub account_id: String,
    /// From the live private host only. Never serialized to the listing cache.
    #[serde(default, skip_serializing)]
    pub checkin_binding: Option<CheckinBinding>,
    #[serde(rename = "type")]
    pub kind: String,
    pub models: Option<Vec<String>>,
    pub fell_back: bool,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CheckinBinding {
    Hook { tag: String },
    Legacy { tag: String, runnable: bool },
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Method {
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub placeholder: String,
    pub keyless: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Switch {
    pub key: String,
    pub label: String,
    pub description: String,
    pub confirm: String,
    pub labels: BTreeMap<String, String>,
    pub descriptions: BTreeMap<String, String>,
    pub confirms: BTreeMap<String, String>,
    pub default: bool,
    pub filters_models: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cost {
    pub input: f64,
    pub output: f64,
    pub cache: Cache,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cache {
    pub read: f64,
    pub write: f64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub npm: String,
    pub url: String,
    pub api_id: String,
    pub context: u32,
    pub input: u32,
    pub output: u32,
    pub reasoning: bool,
    pub image: Option<bool>,
    pub inputs: Option<Vec<String>>,
    pub outputs: Option<Vec<String>>,
    pub temperature: Option<bool>,
    pub released: String,
    pub cost: Option<Cost>,
    pub variants: Vec<String>,
    pub free: bool,
    pub rate: f64,
    pub rate_was: f64,
    pub fast: bool,
    pub service_tiers: Vec<String>,
    pub decides: bool,
    pub searches: bool,
}
