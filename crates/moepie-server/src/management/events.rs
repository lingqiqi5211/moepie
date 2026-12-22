//! Management streams carry invalidations. Fetch the resource over HTTP to
//! observe the latest state, including after reconnecting to another server.
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum GatewayEvent {
    Reset,
    Changed {
        resource: GatewayResource,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum GatewayResource {
    Gateway,
    Keys,
    Providers,
    Allowances,
    Groups,
    Attempts,
    Usage,
    Settings,
    Modules,
}

#[derive(Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LocalEvent {
    Reset,
    Changed {
        resource: LocalResource,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LocalResource {
    Agents,
    Library,
    Sessions,
    Settings,
    Modules,
}
