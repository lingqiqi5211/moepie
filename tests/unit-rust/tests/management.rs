use serde_json::{Value, json};

fn contract() -> Value {
    serde_json::to_value(moepie_server::openapi()).unwrap()
}

#[test]
fn mutable_resources_require_the_version_the_client_read() {
    let doc = contract();
    let schemas = &doc["components"]["schemas"];
    for name in ["GatewayKey", "Provider", "RouteGroup", "ModuleState"] {
        assert!(
            schemas[name]["required"]
                .as_array()
                .unwrap()
                .contains(&json!("revision")),
            "{name}"
        );
    }
    let provider = &schemas["Provider"]["properties"];
    for name in [
        "name",
        "enabled",
        "models",
        "endpoints",
        "preset",
        "options",
    ] {
        assert_eq!(
            provider[name], schemas["ProviderInput"]["properties"][name],
            "{name}"
        );
    }
    assert!(provider["credentials"].is_object());
    assert_eq!(
        schemas["CredentialInput"]["properties"]["secret"]["writeOnly"],
        true
    );
    assert!(schemas["CredentialRef"]["properties"]["secret"].is_null());
    for (path, method) in [
        ("providers/{providerId}", "put"),
        ("providers/{providerId}", "delete"),
        ("providers/{providerId}/credentials", "post"),
        (
            "providers/{providerId}/credentials/{credentialId}",
            "delete",
        ),
        ("providers/{providerId}/accounts", "post"),
        ("providers/{providerId}/accounts/{accountId}/login", "post"),
        (
            "providers/{providerId}/accounts/{accountId}/login/{loginId}/callback",
            "post",
        ),
        ("providers/{providerId}/accounts/{accountId}", "delete"),
        ("providers/{providerId}/accounts/{accountId}", "patch"),
        ("groups/{groupId}", "put"),
        ("groups/{groupId}", "delete"),
        ("keys/{keyId}", "put"),
        ("keys/{keyId}", "delete"),
        ("keys/{keyId}/rotate", "post"),
        ("modules", "put"),
    ] {
        let op = &doc["paths"][format!("/api/v2/gateway/{path}")][method];
        assert!(
            op["parameters"].as_array().is_some_and(|params| params
                .iter()
                .any(|p| p["name"] == "If-Match" && p["in"] == "header" && p["required"] == true)),
            "{method} {path}"
        );
        assert!(op["responses"]["412"].is_object());
    }
    let rotate = &doc["paths"]["/api/v2/gateway/keys/{keyId}/rotate"]["post"];
    assert_eq!(
        rotate["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/IssuedKey"
    );
}

#[test]
fn a_remote_client_can_finish_or_cancel_its_own_login() {
    let doc = contract();
    let paths = &doc["paths"];
    let start = "/api/v2/gateway/providers/{providerId}/accounts/{accountId}/login";
    let flow = format!("{start}/{{loginId}}");
    for (path, method, id, input) in [
        (start.to_owned(), "post", "loginAccount", Some("LoginInput")),
        (flow.clone(), "get", "accountLoginStatus", None),
        (
            format!("{flow}/callback"),
            "post",
            "submitAccountCallback",
            Some("LoginCallback"),
        ),
        (format!("{flow}/cancel"), "post", "cancelAccountLogin", None),
    ] {
        let op = &paths[&path][method];
        assert_eq!(op["operationId"], id);
        assert_eq!(
            op["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/AccountLogin"
        );
        if let Some(name) = input {
            assert_eq!(op["requestBody"]["required"], true);
            assert_eq!(
                op["requestBody"]["content"]["application/json"]["schema"]["$ref"],
                format!("#/components/schemas/{name}")
            );
            assert!(op["responses"]["412"].is_object());
        } else {
            assert!(op["requestBody"].is_null());
            assert!(op["responses"]["412"].is_null());
        }
    }
    let schemas = &doc["components"]["schemas"];
    assert_eq!(schemas["LoginMethod"]["enum"], json!(["browser", "device"]));
    assert_eq!(schemas["LoginInput"]["required"], json!(["method"]));
    assert_eq!(
        schemas["CallbackBlocked"]["enum"],
        json!(["busy", "reserved"])
    );
    assert_eq!(
        schemas["LoginCallback"]["properties"]["callbackUrl"]["writeOnly"],
        true
    );
    let proxies = schemas["LoginProxy"]["oneOf"].as_array().unwrap();
    assert_eq!(proxies.len(), 5);
    assert!(
        proxies
            .iter()
            .any(|v| v["properties"]["url"]["writeOnly"] == true)
    );
    assert!(
        schemas["LoginState"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("canceled"))
    );
    let login = &schemas["AccountLogin"]["properties"];
    for field in [
        "loginId",
        "method",
        "deviceCode",
        "signInUrl",
        "expiresAt",
        "pasteCallback",
        "callbackBlocked",
        "callbackPort",
        "linkOnly",
        "proxyLabel",
    ] {
        assert!(login[field].is_object(), "{field}");
        assert!(schemas["Account"]["properties"][field].is_null(), "{field}");
    }
    for field in [
        "callbackUrl",
        "proxy",
        "token",
        "accessToken",
        "refreshToken",
    ] {
        assert!(login[field].is_null(), "{field}");
    }
}

#[test]
fn login_input_keeps_proxy_sources_and_callback_data_separate() {
    use moepie_server::management::login::{LoginCallback, LoginInput};

    for proxy in [
        json!({"source":"global"}),
        json!({"source":"direct"}),
        json!({"source":"provider"}),
        json!({"source":"account", "accountId":"workspace-b"}),
        json!({"source":"custom", "url":"http://127.0.0.1:3100"}),
    ] {
        let input = json!({"method":"device", "proxy":proxy});
        assert!(serde_json::from_value::<LoginInput>(input).is_ok());
    }
    for invalid in [
        json!({}),
        json!({"method":"other"}),
        json!({"method":"browser", "proxy":{"source":"account"}}),
        json!({"method":"device", "proxy":{"source":"direct", "url":"unexpected"}}),
        json!({"method":"browser", "callbackUrl":"unexpected"}),
    ] {
        assert!(serde_json::from_value::<LoginInput>(invalid).is_err());
    }
    let pasted = json!({"callbackUrl":"http://localhost:1455/auth/callback?state=test"});
    assert!(serde_json::from_value::<LoginCallback>(pasted).is_ok());
    assert!(serde_json::from_value::<LoginCallback>(json!({"code":"123"})).is_err());
}

#[test]
fn groups_keys_and_ledger_keep_the_reference_controls() {
    let doc = contract();
    let schemas = &doc["components"]["schemas"];
    assert_eq!(
        schemas["GroupStrategy"]["enum"],
        json!([
            "smart", "order", "rotate", "usage", "pace", "weight", "free", "fast", "cheap",
            "drain", "manual"
        ])
    );
    for (name, fields) in [
        (
            "GroupInput",
            &[
                "strategy",
                "rules",
                "stays",
                "sink",
                "firstTokenSeconds",
                "patienceSeconds",
                "pick",
            ][..],
        ),
        ("KeyPolicy", &["accounts", "readOnly", "expiresAt"]),
        (
            "UsageTotals",
            &[
                "cacheRead",
                "cacheWrite",
                "cacheWrite1h",
                "cacheUnknown",
                "cacheUnknownCalls",
            ],
        ),
        (
            "RequestRow",
            &[
                "accountId",
                "app",
                "agent",
                "keyId",
                "cacheUnknown",
                "ttftMs",
            ],
        ),
    ] {
        for field in fields {
            assert!(
                schemas[name]["properties"][field].is_object(),
                "{name}.{field}"
            );
        }
    }
    for path in ["usage", "usage/requests"] {
        let params = doc["paths"][format!("/api/v2/gateway/{path}")]["get"]["parameters"]
            .as_array()
            .unwrap();
        for name in [
            "from",
            "to",
            "app",
            "agent",
            "accountId",
            "keyId",
            "providerId",
            "model",
        ] {
            assert!(
                params
                    .iter()
                    .any(|p| p["name"] == name && p["in"] == "query"),
                "{path}: {name}"
            );
        }
        assert_eq!(
            params.iter().any(|p| p["name"] == "groupBy"),
            path == "usage"
        );
    }
    assert_eq!(
        schemas["UsageDimension"]["enum"],
        json!(["app", "agent", "accountId", "keyId", "providerId", "model"])
    );
}
