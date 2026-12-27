//! Only declared facts cross the host boundary. Loader output is private to Bun.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub spec: String,
    pub name: String,
    pub npm: String,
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

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Account {
    pub key: String,
    pub binding: String,
    pub account_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub models: Option<Vec<String>>,
    pub fell_back: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Method {
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub placeholder: String,
    pub keyless: bool,
}

#[derive(Serialize, Deserialize)]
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

#[derive(Clone, Serialize, Deserialize)]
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
