//! Version 2 management contract. No handlers are mounted here. Use the
//! operation's scope to select a backend before resolving its path.
pub mod account_switch;
pub mod events;
pub mod login;
mod registry;
pub mod settings;
pub mod types;

use login::{LoginCallback, LoginInput};
use registry::Registry;
use settings::*;
use types::*;
use utoipa::openapi::{HttpMethod::*, OpenApi};

pub(crate) fn describe(doc: &mut OpenApi) {
    let mut gateway = Registry::gateway(doc);
    gateway.get::<GatewayStatus>("gatewayStatus", "/gateway");
    gateway.action::<GatewayStatus>("restartGateway", "/gateway/restart");
    gateway.list::<GatewayKey>("listKeys", "/keys");
    gateway.write::<IssueKey, IssuedKey>(Post, "createKey", "/keys");
    gateway.checked_action::<IssuedKey>("rotateKey", "/keys/{keyId}/rotate");
    gateway.edit::<KeyPolicy, GatewayKey>(Put, "replaceKeyPolicy", "/keys/{keyId}");
    gateway.delete("deleteKey", "/keys/{keyId}");

    gateway.list::<Provider>("listProviders", "/providers");
    gateway.write::<ProviderInput, Provider>(Post, "createProvider", "/providers");
    gateway.get::<Provider>("getProvider", "/providers/{providerId}");
    gateway.edit::<ProviderInput, Provider>(Put, "replaceProvider", "/providers/{providerId}");
    gateway.delete("deleteProvider", "/providers/{providerId}");
    gateway.write::<ProbeInput, ProbeResult>(
        Post,
        "probeProvider",
        "/providers/{providerId}/probe",
    );
    gateway.get::<SettingsForm>("providerOptions", "/providers/{providerId}/options");
    gateway.edit::<CredentialInput, Provider>(
        Post,
        "addCredential",
        "/providers/{providerId}/credentials",
    );
    gateway.delete(
        "deleteCredential",
        "/providers/{providerId}/credentials/{credentialId}",
    );
    gateway.edit::<AccountInput, Account>(Post, "addAccount", "/providers/{providerId}/accounts");
    gateway.edit::<LoginInput, AccountLogin>(
        Post,
        "loginAccount",
        "/providers/{providerId}/accounts/{accountId}/login",
    );
    gateway.get::<AccountLogin>(
        "accountLoginStatus",
        "/providers/{providerId}/accounts/{accountId}/login/{loginId}",
    );
    gateway.edit::<LoginCallback, AccountLogin>(
        Post,
        "submitAccountCallback",
        "/providers/{providerId}/accounts/{accountId}/login/{loginId}/callback",
    );
    gateway.action::<AccountLogin>(
        "cancelAccountLogin",
        "/providers/{providerId}/accounts/{accountId}/login/{loginId}/cancel",
    );
    gateway.delete(
        "deleteAccount",
        "/providers/{providerId}/accounts/{accountId}",
    );
    gateway.edit::<AccountChange, Account>(
        Patch,
        "changeAccount",
        "/providers/{providerId}/accounts/{accountId}",
    );
    gateway.list::<Allowance>("listAllowances", "/allowances");
    gateway.action::<Allowance>(
        "refreshAllowance",
        "/providers/{providerId}/accounts/{accountId}/allowance",
    );

    gateway.list::<RouteGroup>("listGroups", "/groups");
    gateway.write::<GroupInput, RouteGroup>(Post, "createGroup", "/groups");
    gateway.get::<RouteGroup>("getGroup", "/groups/{groupId}");
    gateway.edit::<GroupInput, RouteGroup>(Put, "replaceGroup", "/groups/{groupId}");
    gateway.delete("deleteGroup", "/groups/{groupId}");
    gateway.list::<RouteAttempt>("listAttempts", "/routing/attempts");
    gateway.get::<RouteAttempt>("getAttempt", "/routing/attempts/{attemptId}");
    gateway.usage::<UsageReport>();
    gateway.list::<RequestRow>("listRequests", "/usage/requests");
    gateway.get::<RequestDetail>("getRequest", "/usage/requests/{requestId}");

    gateway.get::<SettingsForm>("gatewaySettings", "/settings");
    gateway.write::<SettingsPatch, SettingsForm>(Patch, "editGatewaySettings", "/settings");
    gateway.get::<ModuleState>("gatewayModules", "/modules");
    gateway.edit::<ModuleConfig, ModuleState>(Put, "setGatewayModules", "/modules");
    gateway.stream::<events::GatewayEvent>("gatewayEvents");

    let mut local = Registry::local(doc);
    local.get::<SettingsForm>("localSettings", "/settings");
    local.write::<SettingsPatch, SettingsForm>(Patch, "editLocalSettings", "/settings");
    local.get::<ModuleState>("localModules", "/modules");
    local.edit::<ModuleConfig, ModuleState>(Put, "setLocalModules", "/modules");
    local.list::<AgentSummary>("listAgents", "/agents");
    local.get::<AgentSummary>("getAgent", "/agents/{agentId}");
    local.list::<LibraryEntry>("listLibrary", "/library");
    local.get::<LibraryEntry>("getLibraryEntry", "/library/{entryId}");
    local.list::<SessionSummary>("listSessions", "/sessions");
    local.list::<SessionMessage>("listMessages", "/sessions/{sessionId}/messages");
    local.stream::<events::LocalEvent>("localEvents");
}
