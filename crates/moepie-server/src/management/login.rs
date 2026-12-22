//! One short-lived sign-in attempt on the selected gateway. Only the web
//! session that started it may see the challenge or act on its login ID.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LoginMethod {
    Browser,
    Device,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LoginInput {
    pub method: LoginMethod,
    /// Omit to inherit the target account, provider and global proxy in order.
    pub proxy: Option<LoginProxy>,
}

/// A saved proxy is selected by reference. Never send its credentials back.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "source", rename_all = "lowercase", deny_unknown_fields)]
pub enum LoginProxy {
    Global {},
    Direct {},
    Provider {},
    Account {
        /// Source of the proxy, within this provider. The path selects the login target.
        #[serde(rename = "accountId")]
        #[schema(min_length = 1)]
        account_id: String,
    },
    Custom {
        #[schema(write_only, min_length = 1)]
        url: String,
    },
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LoginCallback {
    /// Parse as a callback for this flow. Never fetch the submitted URL.
    #[schema(write_only, min_length = 1)]
    pub callback_url: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountLogin {
    /// Opaque ID for status, callback and cancellation. A restart gets a new ID.
    pub login_id: String,
    /// Stable account ID of the saved workspace once connected.
    pub account_id: String,
    pub method: LoginMethod,
    pub state: LoginState,
    /// Vendor page for this pending attempt. Never publish in lists or events.
    pub sign_in_url: Option<String>,
    /// User-facing code to enter on the device page. The polling secret stays on the server.
    pub device_code: Option<String>,
    #[schema(format = DateTime)]
    pub expires_at: Option<String>,
    pub link_only: bool,
    pub paste_callback: bool,
    pub callback_port: Option<u16>,
    pub callback_blocked: Option<CallbackBlocked>,
    /// Display name only, without user information or credentials.
    pub proxy_label: String,
    /// Safe explanation for a failed attempt, without tokens or callback data.
    pub failure: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CallbackBlocked {
    Busy,
    Reserved,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LoginState {
    Pending,
    Connected,
    Failed,
    Expired,
    Canceled,
}
