//! Read only the bytes approved by the caller. No paths or links are resolved.
use super::{Issue, Provider};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Entry<'a> {
    pub email: &'a str,
    pub account: &'a str,
    pub organization: &'a str,
    pub organization_name: &'a str,
    pub alias: &'a str,
    pub id_token: &'a str,
    pub access: &'a str,
    pub refresh: &'a str,
    pub expires_at: Option<i64>,
    pub scopes: Vec<&'a str>,
    pub subscription: &'a str,
}

pub(super) fn document(content: &str) -> Result<Value, Issue> {
    let input = content.trim_start_matches('\u{feff}').trim();
    if input.is_empty() {
        return Err(Issue::Empty);
    }
    if !input.starts_with(['{', '[']) {
        return Err(Issue::UnsupportedFormat);
    }
    let value: Value = serde_json::from_str(input).map_err(|_| Issue::InvalidJson)?;
    if value.get("swapVersion").is_some() {
        if value["encrypted"] == true {
            return Err(Issue::Encrypted);
        }
        if value["version"].as_u64() != Some(1) {
            return Err(Issue::UnsupportedVersion);
        }
        if !value["accounts"].is_array() {
            return Err(Issue::InvalidEntry);
        }
    }
    if value["type"] == "sub2api-data" {
        if value.get("version").is_some() && value["version"].as_u64() != Some(1) {
            return Err(Issue::UnsupportedVersion);
        }
        if !value["accounts"].is_array() {
            return Err(Issue::InvalidEntry);
        }
    }
    Ok(value)
}

pub(super) fn rows(value: &Value) -> &[Value] {
    value
        .as_array()
        .or_else(|| value["accounts"].as_array())
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
}

pub(super) fn entry(provider: Provider, row: &Value) -> Result<Entry<'_>, Issue> {
    if !row.is_object() {
        return Err(Issue::InvalidEntry);
    }
    if row.get("platform").is_some() {
        return sub2api(provider, row);
    }
    if row.get("credentials").is_some() && row.get("config").is_some() {
        return claude_swap(provider, row);
    }
    direct(provider, row)
}

fn direct(provider: Provider, row: &Value) -> Result<Entry<'_>, Issue> {
    let kind = text(row, &["type"]);
    if has_key(row) || kind.eq_ignore_ascii_case("apikey") || kind.eq_ignore_ascii_case("api_key") {
        return Err(Issue::ApiKey);
    }
    if !kind.is_empty() && !kind.eq_ignore_ascii_case(provider.id()) {
        return Err(Issue::WrongProvider);
    }
    let (ours, other) = match provider {
        Provider::Codex => ("tokens", "claudeAiOauth"),
        Provider::Claude => ("claudeAiOauth", "tokens"),
    };
    if row.get(other).is_some() {
        return Err(Issue::WrongProvider);
    }
    let source = row.get(ours).unwrap_or(row);
    if !source.is_object() {
        return Err(Issue::InvalidEntry);
    }
    let mode = text(row, &["auth_mode"]);
    if provider == Provider::Codex && !matches!(mode, "" | "chatgpt") {
        return Err(Issue::UnsupportedFormat);
    }
    let mut result = tokens(source);
    result.email = text(row, &["email", "emailAddress", "email_address"]);
    result.account = match provider {
        Provider::Codex => text(source, &["account_id", "accountId", "chatgpt_account_id"]),
        Provider::Claude => text(row, &["accountUuid", "account_uuid"]),
    };
    if provider == Provider::Claude {
        result.organization = text(row, &["organizationUuid", "org_uuid"]);
        result.organization_name = text(row, &["organizationName"]);
    }
    Ok(result)
}

fn sub2api(provider: Provider, row: &Value) -> Result<Entry<'_>, Issue> {
    let platform = text(row, &["platform"]);
    let expected = match provider {
        Provider::Codex => platform.eq_ignore_ascii_case("openai"),
        Provider::Claude => ["anthropic", "claude"]
            .iter()
            .any(|s| platform.eq_ignore_ascii_case(s)),
    };
    if !expected {
        return Err(Issue::WrongProvider);
    }
    let kind = text(row, &["type"]);
    let credentials = &row["credentials"];
    if kind.eq_ignore_ascii_case("apikey")
        || kind.eq_ignore_ascii_case("api_key")
        || has_key(credentials)
    {
        return Err(Issue::ApiKey);
    }
    if !kind.eq_ignore_ascii_case("oauth") || !credentials.is_object() {
        return Err(Issue::InvalidEntry);
    }
    let extra = &row["extra"];
    let name = text(row, &["name"]);
    let mut result = tokens(credentials);
    result.email = consistent(
        text(credentials, &["email", "email_address"]),
        text(extra, &["email_address", "email"]),
    )?;
    if result.email.is_empty() && name.contains('@') {
        result.email = name;
    }
    match provider {
        Provider::Codex => {
            result.account = consistent(
                text(credentials, &["chatgpt_account_id"]),
                text(credentials, &["account_id"]),
            )?;
        }
        Provider::Claude => {
            result.account = consistent(
                text(credentials, &["account_uuid"]),
                text(extra, &["account_uuid"]),
            )?;
            result.organization =
                consistent(text(credentials, &["org_uuid"]), text(extra, &["org_uuid"]))?;
            result.expires_at = result.expires_at.or_else(|| {
                credentials["expires_at"]
                    .as_i64()
                    .filter(|value| *value > 0)?
                    .checked_mul(1000)
            });
        }
    }
    Ok(result)
}

fn claude_swap(provider: Provider, row: &Value) -> Result<Entry<'_>, Issue> {
    if provider != Provider::Claude {
        return Err(Issue::WrongProvider);
    }
    let credentials = &row["credentials"];
    if text(row, &["kind"]).eq_ignore_ascii_case("api_key") || credentials.is_string() {
        return Err(Issue::ApiKey);
    }
    let auth = credentials.get("claudeAiOauth").unwrap_or(credentials);
    if !auth.is_object() {
        return Err(Issue::InvalidEntry);
    }
    let profile = &row["config"]["oauthAccount"];
    let mut result = tokens(auth);
    result.email = consistent(text(profile, &["emailAddress"]), text(row, &["email"]))?;
    result.account = consistent(text(profile, &["accountUuid"]), text(row, &["uuid"]))?;
    result.organization = consistent(
        text(profile, &["organizationUuid"]),
        text(row, &["organizationUuid"]),
    )?;
    result.organization_name = first(
        text(profile, &["organizationName"]),
        text(row, &["organizationName"]),
    );
    result.alias = text(row, &["alias"]);
    Ok(result)
}

fn tokens(source: &Value) -> Entry<'_> {
    let scopes = source.get("scopes").or_else(|| source.get("scope"));
    Entry {
        id_token: text(source, &["id_token", "idToken"]),
        access: text(source, &["access_token", "accessToken"]),
        refresh: text(source, &["refresh_token", "refreshToken"]),
        expires_at: source["expiresAt"].as_i64().filter(|value| *value > 0),
        scopes: match scopes {
            Some(Value::String(list)) => list.split_whitespace().collect(),
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        },
        subscription: text(source, &["subscriptionType"]),
        ..Entry::default()
    }
}

pub(super) fn text<'a>(row: &'a Value, names: &[&str]) -> &'a str {
    names
        .iter()
        .find_map(|name| row[*name].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or_default()
}

fn first<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

fn consistent<'a>(a: &'a str, b: &'a str) -> Result<&'a str, Issue> {
    if !a.is_empty() && !b.is_empty() && !a.eq_ignore_ascii_case(b) {
        return Err(Issue::IdentityConflict);
    }
    Ok(first(a, b))
}

fn has_key(row: &Value) -> bool {
    !text(row, &["OPENAI_API_KEY", "api_key", "apiKey"]).is_empty()
}
