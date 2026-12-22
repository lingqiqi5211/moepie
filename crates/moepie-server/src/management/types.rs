//! Data transferred over the management listener. Credentials only enter on
//! writes. List rows omit raw request data and the contents of local files.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiProblem {
    pub code: ProblemCode,
    pub message: String,
    pub field: Option<String>,
    pub request_id: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    InvalidInput,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    RateLimited,
    Unavailable,
    Internal,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GatewayStatus {
    pub version: String,
    pub address: String,
    pub running: bool,
    pub active_requests: u32,
}

#[derive(Serialize, ToSchema)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub ready: bool,
    pub models: Vec<String>,
    pub accounts: Vec<Account>,
}

#[derive(Serialize, ToSchema)]
pub struct Account {
    /// Stable provider account ID. Labels are for display only.
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub active: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderInput {
    pub name: String,
    pub enabled: bool,
    pub models: Vec<String>,
    pub endpoints: Endpoints,
    /// Omit to keep the stored credentials. An explicit empty array removes them.
    #[schema(schema_with = credential_list)]
    pub keys: Option<Vec<String>>,
    pub preset: Option<String>,
    pub options: Option<BTreeMap<String, Value>>,
}

// utoipa 5 puts #[schema(write_only)] on the array's items. The entire
// property is write-only. Array has no setter for that JSON Schema keyword.
fn credential_list() -> utoipa::openapi::schema::Array {
    use utoipa::openapi::schema::{ArrayBuilder, Object, SchemaType, Type};

    ArrayBuilder::new()
        .schema_type(SchemaType::from_iter([Type::Array, Type::Null]))
        .items(Object::with_type(Type::String))
        .description(Some(
            "Omit to keep the stored credentials. An explicit empty array removes them.",
        ))
        .extensions(Some([("writeOnly", true)].into_iter().collect()))
        .build()
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Endpoints {
    pub chat: Option<String>,
    pub responses: Option<String>,
    pub anthropic: Option<String>,
    pub gemini: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProbeInput {
    pub model: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub available: bool,
    pub latency_ms: u32,
    pub status: Option<u16>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountChange {
    pub enabled: Option<bool>,
    pub activate: Option<bool>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Allowance {
    pub provider_id: String,
    pub account_id: String,
    pub windows: Vec<QuotaWindow>,
    pub observed_at: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub name: String,
    pub remaining: Option<f64>,
    pub capacity: Option<f64>,
    pub unit: String,
    pub resets_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GatewayKey {
    pub id: String,
    pub policy: KeyPolicy,
}

#[derive(Serialize, ToSchema)]
pub struct IssuedKey {
    pub key: GatewayKey,
    /// Only returned by creation. Never available on list, update or events.
    pub secret: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeyPolicy {
    pub label: String,
    pub enabled: bool,
    pub models: Vec<String>,
    pub daily_usd: Option<f64>,
    pub requests_per_minute: Option<u32>,
}

#[derive(Serialize, ToSchema)]
pub struct RouteGroup {
    pub id: String,
    pub config: GroupInput,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupInput {
    pub name: String,
    pub members: Vec<GroupMember>,
    pub fallback: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupMember {
    /// A qualified model name or group ID.
    pub target: String,
    #[schema(minimum = 1)]
    pub weight: u32,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RouteAttempt {
    pub id: String,
    pub request_id: String,
    pub provider_id: String,
    pub model: String,
    pub started_at: String,
    pub status: Option<u16>,
    pub elapsed_ms: u32,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestRow {
    pub id: String,
    pub started_at: String,
    pub model: String,
    pub provider_id: String,
    pub status: u16,
    pub usage: UsageTotals,
}

#[derive(Serialize, ToSchema)]
pub struct RequestDetail {
    pub summary: RequestRow,
    pub attempts: Vec<RouteAttempt>,
    /// Available only if recording and access were both explicitly enabled.
    pub request: Option<String>,
    pub response: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct AgentSummary {
    pub id: String,
    pub name: String,
    pub detected: bool,
    pub connected: bool,
}

#[derive(Serialize, ToSchema)]
pub struct LibraryEntry {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub agent_id: String,
    pub updated_at: String,
    pub title: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct SessionMessage {
    pub role: String,
    pub text: String,
}
