use super::{Row, text};
use crate::migrate::locate::{exists, validate};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path},
};

fn timestamp(value: &Value) -> i64 {
    value
        .as_str()
        .and_then(|s| s.parse::<Timestamp>().ok())
        .map_or(0, |t| {
            if t.as_second() > 0 {
                t.as_millisecond()
            } else {
                0
            }
        })
}

fn oauth(user: &str, access: &str, refresh: &str, expires: i64) -> Value {
    json!({"type":"oauth", "access":access, "refresh":refresh, "expires":expires, "accountId":user})
}

fn fields(body: &mut Value, doc: &Value, names: &[&str]) {
    for name in names {
        body[*name] = json!(text(&doc[*name]));
    }
}

fn pair(row: &Row, doc: &Value) -> Option<Value> {
    let access = text(&doc["accessToken"]);
    (!access.is_empty()).then(|| {
        oauth(
            &row.user,
            access,
            text(&doc["refreshToken"]),
            doc["expiresAt"].as_i64().unwrap_or(0),
        )
    })
}

fn command_code(row: &Row) -> Option<Value> {
    let key = text(&row.auth["apiKey"]).trim();
    let mut metadata = json!({"email":row.user});
    for (name, value) in [
        ("userId", text(&row.auth["userId"])),
        ("keyName", text(&row.auth["keyName"])),
        ("plan", &row.plan),
    ] {
        if !value.is_empty() {
            metadata[name] = json!(value);
        }
    }
    (!key.is_empty()).then(|| json!({"type":"api", "key":key, "metadata":metadata}))
}

fn factory(row: &Row) -> Option<Value> {
    let mut auth = pair(row, &row.auth)?;
    if row.auth["apiKey"] == true {
        let mut metadata = json!({});
        fields(
            &mut metadata,
            &row.auth,
            &["email", "userId", "region", "premBaseHost"],
        );
        return Some(json!({"type":"api", "key":auth["access"], "metadata":metadata}));
    }
    fields(
        &mut auth,
        &row.auth,
        &[
            "email",
            "userId",
            "region",
            "premBaseHost",
            "orgId",
            "activeOrganizationId",
        ],
    );
    Some(auth)
}

fn mimo(row: &Row) -> Option<Value> {
    let id = text(&row.auth["userId"]);
    if id.is_empty()
        || text(&row.auth["passToken"]).is_empty()
        || text(&row.auth["base"]).is_empty()
    {
        return None;
    }
    let mut refresh = json!({});
    fields(
        &mut refresh,
        &row.auth,
        &[
            "userId",
            "cUserId",
            "passToken",
            "deviceId",
            "region",
            "base",
        ],
    );
    let issued = timestamp(&row.auth["issued"]);
    let expires = if issued > 0 { issued + 86_400_000 } else { 0 };
    let access = row.auth["cookies"].as_object().cloned().unwrap_or_default();
    Some(oauth(
        id,
        &Value::Object(access).to_string(),
        &refresh.to_string(),
        expires,
    ))
}

fn qoder(row: &Row) -> Option<Value> {
    let c = &row.auth;
    let (access, uid) = (text(&c["token"]), text(&c["uid"]));
    if access.is_empty() || uid.is_empty() {
        return None;
    }
    let mut auth = oauth(
        &row.user,
        access,
        text(&c["refresh_token"]),
        c["expires_at"].as_i64().unwrap_or(0),
    );
    fields(&mut auth, c, &["uid", "email", "name"]);
    for (target, source) in [
        ("machineId", "machine_id"),
        ("deviceToken", "device_token"),
        ("deviceRefresh", "device_refresh"),
    ] {
        auth[target] = json!(text(&c[source]));
    }
    if c["device_chat"] == true {
        auth["deviceChat"] = json!(true);
    }
    Some(auth)
}

fn workbuddy(row: &Row) -> Option<Value> {
    let c = &row.auth;
    let mut auth = pair(row, c)?;
    if text(&c["uid"]).is_empty() {
        return None;
    }
    fields(&mut auth, c, &["uid", "domain"]);
    if c["refreshExpiresAt"].as_i64().is_some_and(|v| v > 0) {
        auth["refreshExpiresAt"] = c["refreshExpiresAt"].clone();
    }
    if !text(&c["tokenType"]).is_empty() {
        auth["tokenType"] = c["tokenType"].clone();
    }
    Some(auth)
}

fn zed(row: &Row) -> Option<Value> {
    let c = &row.auth;
    let access = text(&c["accessToken"]);
    if access.is_empty() || text(&c["userId"]).is_empty() {
        return None;
    }
    let mut refresh = json!({"org":text(&c["organizationId"])});
    fields(
        &mut refresh,
        c,
        &["userId", "systemId", "plan", "login", "name"],
    );
    if !c["models"].is_null() {
        refresh["models"] = c["models"].clone();
    }
    Some(oauth(&row.user, access, &refresh.to_string(), 0))
}

fn jwt_expiry(token: &str) -> i64 {
    token
        .split('.')
        .nth(1)
        .and_then(|payload| URL_SAFE_NO_PAD.decode(payload).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value["exp"].as_i64())
        .filter(|expiry| *expiry > 0)
        .and_then(|expiry| expiry.checked_mul(1000))
        .unwrap_or(0)
}

fn zcode(source: &Path, row: &Row, identity: &str) -> Option<Value> {
    let c = &row.auth;
    let (key, jwt, base) = (text(&c["apiKey"]), text(&c["jwt"]), text(&c["base"]));
    let team = ["token", "org", "project"]
        .into_iter()
        .all(|key| !text(&c[key]).is_empty());
    if (key.is_empty() && jwt.is_empty() && !team) || base.is_empty() {
        return None;
    }
    let url = url::Url::parse(base).ok()?;
    let site = if moepie_protocol::vendor::zcode_bigmodel(url.host_str()?) {
        "bigmodel"
    } else {
        "zai"
    };
    let device = source.join("zcode-device-mid");
    let recorded = exists(&device)
        .ok()
        .filter(|exists| *exists)
        .and_then(|_| fs::read_to_string(device).ok())
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| {
            id.len() == 36
                && id.split('-').map(str::len).eq([8, 4, 4, 4, 12])
                && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        });
    let device = recorded.unwrap_or_else(|| device_id(identity));
    let mut refresh = json!({"site":site, "device":device, "base":base});
    for (name, value) in [("key", key), ("jwt", jwt), ("plan", &row.plan)] {
        if !value.is_empty() {
            refresh[name] = json!(value);
        }
    }
    for field in ["token", "org", "project"] {
        if !text(&c[field]).is_empty() {
            refresh[field] = c[field].clone();
        }
    }
    let expiry = if key.is_empty() && !team {
        jwt_expiry(jwt)
    } else {
        0
    };
    Some(oauth(
        &row.user,
        if key.is_empty() { jwt } else { key },
        &refresh.to_string(),
        expiry,
    ))
}

pub(super) fn device_id(identity: &str) -> String {
    format!(
        "{}-{}-4{}-8{}-{}",
        &identity[..8],
        &identity[8..12],
        &identity[13..16],
        &identity[17..20],
        &identity[20..32]
    )
}

fn managed_file(source: &Path, live: &Path, row: &Row, leaf: &str) -> Option<Vec<u8>> {
    let raw = Path::new(&row.home);
    let relative = if raw.is_absolute() {
        raw.strip_prefix(live).ok()?
    } else {
        raw
    };
    let mut parts = relative.components();
    if parts.next() != Some(Component::Normal(row.agent.as_ref()))
        || !matches!(parts.next(), Some(Component::Normal(_)))
        || parts.next().is_some()
    {
        return None;
    }
    let path = source.join(relative).join(leaf);
    validate(path.parent()?).ok()?;
    if !exists(&path).ok()? || fs::metadata(&path).ok()?.len() > 1 << 20 {
        return None;
    }
    fs::read(path).ok()
}

fn devin(source: &Path, live: &Path, row: &Row) -> Option<Value> {
    let content = managed_file(source, live, row, "devin/credentials.toml")?;
    let doc: toml::Value = toml::from_str(std::str::from_utf8(&content).ok()?).ok()?;
    let key = doc
        .get("windsurf_api_key")
        .and_then(toml::Value::as_str)
        .filter(|key| !key.is_empty())?;
    let mut meta = json!({"email":row.user});
    if !row.plan.is_empty() {
        meta["plan"] = json!(row.plan);
    }
    if let Some(server) = doc
        .get("api_server_url")
        .and_then(toml::Value::as_str)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty() && *s != moepie_protocol::vendor::DEVIN_API)
    {
        meta["server"] = json!(server);
    }
    Some(json!({"type":"api", "key":key, "metadata":meta}))
}

pub(super) fn grok(source: &Path, live: &Path, row: &Row, home: &Path) -> Option<(Value, Vec<u8>)> {
    let content = managed_file(source, live, row, "auth.json")?;
    let all: serde_json::Map<String, Value> = serde_json::from_slice(&content).ok()?;
    let (scope, c) = all.iter().next()?;
    if scope.to_ascii_lowercase().starts_with("cursor::") || text(&c["key"]).is_empty() {
        return None;
    }
    let name = text(&c["email"]);
    if name.is_empty() || !name.eq_ignore_ascii_case(&row.user) || all.len() != 1 {
        return None;
    }
    Some((
        oauth(
            &row.user,
            text(&c["key"]),
            live.join(home).to_str()?,
            timestamp(&c["expires_at"]),
        ),
        content,
    ))
}

fn kiro(source: &Path, live: &Path, row: &Row) -> Option<Value> {
    if row.user == "Kiro API key" && !text(&row.auth["key"]).is_empty() {
        return Some(json!({"type":"api", "key":row.auth["key"], "accountId":row.user}));
    }
    let content = managed_file(source, live, row, "kiro-auth-token.json")?;
    let c: Value = serde_json::from_slice(&content).ok()?;
    let access = text(&c["accessToken"]);
    if access.is_empty() {
        return None;
    }
    let mut auth = oauth(
        &row.user,
        access,
        text(&c["refreshToken"]),
        timestamp(&c["expiresAt"]),
    );
    let client_id = text(&c["clientId"]);
    let idc = text(&c["authMethod"]).eq_ignore_ascii_case("idc")
        || ["BuilderId", "Enterprise"]
            .iter()
            .any(|p| text(&c["provider"]).eq_ignore_ascii_case(p));
    if idc && (client_id.is_empty() || text(&c["clientSecret"]).is_empty()) {
        return None;
    }
    let method = if idc { "idc" } else { "social" };
    let region = text(&c["region"]);
    auth["method"] = json!(method);
    auth["region"] = json!(if region.is_empty() {
        "us-east-1"
    } else {
        region
    });
    auth["loginProvider"] = json!(text(&c["provider"]));
    auth["profileArn"] = json!(text(&c["profileArn"]));
    if !client_id.is_empty() {
        fields(&mut auth, &c, &["clientId", "clientSecret"]);
    }
    if !row.plan.is_empty() {
        auth["plan"] = json!(row.plan);
    }
    Some(auth)
}

pub(super) fn convert(source: &Path, live: &Path, row: &Row, key: &str) -> Option<Value> {
    match row.agent {
        "commandcode-plan" => command_code(row),
        "devin" => devin(source, live, row),
        "factory" => factory(row),
        "kiro" => kiro(source, live, row),
        "mimo-app" => mimo(row),
        "qoder" | "qoder-cn" => qoder(row),
        "workbuddy" | "workbuddy-ai" => workbuddy(row),
        "zed" => zed(row),
        "zcode" => zcode(source, row, key),
        _ => None,
    }
}
