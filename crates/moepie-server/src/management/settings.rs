//! Wire formats for settings, provider options and built-in switches.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{
    ToSchema,
    openapi::{Object, ObjectBuilder, Type},
};

/// One edit form. Values never include write-only properties. `revision`
/// changes when either the schema or the stored values change.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingsForm {
    pub revision: String,
    pub schema: FormSchema,
    pub values: BTreeMap<String, Value>,
    pub configured_secrets: Vec<String>,
}

/// A flat, closed subset of JSON Schema 2020-12. Property order is explicit
/// because JSON object iteration order is not part of the wire contract.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FormSchema {
    #[serde(rename = "type")]
    pub kind: FormType,
    pub properties: BTreeMap<String, FormField>,
    pub required: Vec<String>,
    /// Always false. Reject keys outside properties.
    #[schema(schema_with = closed_object)]
    pub additional_properties: bool,
    #[serde(rename = "x-moepie-order")]
    pub order: Vec<String>,
}

fn closed_object() -> Object {
    ObjectBuilder::new()
        .schema_type(Type::Boolean)
        .enum_values(Some([false]))
        .build()
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum FormType {
    Object,
}

/// The title is a translation key. Never accept markup,
/// script, external references or URLs as rendering instructions.
#[derive(Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FormField {
    Boolean {
        title: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        default: Option<bool>,
    },
    String {
        title: String,
        #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
        choices: Option<Vec<String>>,
        #[serde(rename = "writeOnly", skip_serializing_if = "Option::is_none")]
        write_only: Option<bool>,
        #[serde(rename = "maxLength", skip_serializing_if = "Option::is_none")]
        max_length: Option<u32>,
    },
    Integer {
        title: String,
        minimum: i64,
        maximum: i64,
    },
    Number {
        title: String,
        minimum: f64,
        maximum: f64,
    },
}

/// Optimistic partial edit. Omitted keys are untouched. Clearing a secret
/// requires its explicit inclusion in `clear`.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    pub revision: String,
    pub set: BTreeMap<String, Value>,
    pub clear: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ModulePreset {
    All,
    Essentials,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleConfig {
    pub preset: ModulePreset,
    pub overrides: ModuleOverrides,
}

/// Absent or null inherits the preset. An explicit false is a preference,
/// even when active dependencies force the running module to stay enabled.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleOverrides {
    pub budget: Option<bool>,
    pub gateway: Option<bool>,
    pub groups: Option<bool>,
    pub library: Option<bool>,
    pub middleware: Option<bool>,
    pub otel: Option<bool>,
    pub redact: Option<bool>,
    pub rotation: Option<bool>,
    pub routing: Option<bool>,
    pub search: Option<bool>,
    pub sessions: Option<bool>,
    pub tools: Option<bool>,
    pub usage: Option<bool>,
    pub warmups: Option<bool>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModuleState {
    pub revision: String,
    pub config: ModuleConfig,
    /// IDs whose requested off state is deferred until no longer in use.
    pub held_on: Vec<String>,
}
