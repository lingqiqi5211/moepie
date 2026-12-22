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
