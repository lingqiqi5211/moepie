use std::collections::HashSet;

use moepie_server::management::{
    events::{GatewayEvent, GatewayResource, LocalEvent, LocalResource},
    settings::{FormField, FormSchema, FormType, ModuleConfig, SettingsForm, SettingsPatch},
    types::ProviderInput,
};
use serde_json::{Value, json};

fn contract() -> Value {
    serde_json::to_value(moepie_server::openapi()).unwrap()
}

#[test]
fn published_contract_matches_the_server() {
    let published = include_bytes!("../../../docs/contracts/openapi.json");
    assert!(
        published.as_slice() == moepie_server::openapi_json().unwrap(),
        "OpenAPI changed. Run bun run contracts:generate"
    );
}

#[test]
fn every_operation_identifies_its_backend_and_listener() {
    let api = contract();
    let mut names = HashSet::new();
    let mut counts = [0_u32; 3];
    for (path, item) in api["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            let id = op["operationId"].as_str().unwrap();
            assert!(names.insert(id), "duplicate operation {id}");
            assert!(op["responses"]["403"].is_object(), "{method} {path}");
            let (index, listener, scope) = if path.starts_with("/api/v2/local/") {
                (2, "management", "local")
            } else if path.starts_with("/api/v2/gateway/") {
                (1, "management", "gateway")
            } else {
                (0, "gateway", "gateway")
            };
            counts[index] += 1;
            assert_eq!(op["x-moepie-scope"], scope, "{id}");
            assert_eq!(op["x-moepie-listener"], listener, "{id}");
            assert_eq!(op["x-moepie-implemented"], index == 0, "{id}");
            if index != 0 {
                assert_eq!(op["security"], json!([{"webSession":[]}]), "{id}");
                assert_eq!(
                    op["responses"]["401"]["$ref"],
                    "#/components/responses/Unauthorized"
                );
                let mut parameters = op["parameters"].as_array().into_iter().flatten();
                for part in path.split('/').filter(|s| s.starts_with('{')) {
                    let name = part.trim_matches(['{', '}']);
                    assert!(
                        parameters.any(|p| p["name"] == name
                            && p["in"] == "path"
                            && p["required"] == true),
                        "{id}: {name}"
                    );
                }
            }
        }
    }
    assert_eq!(counts, [21, 40, 11]);
    for path in ["/responses", "/v1/responses"] {
        let responses = &api["paths"][path]["get"]["responses"];
        for status in ["101", "400", "403", "405", "503"] {
            assert!(responses[status].is_object(), "{path} {status}");
        }
    }
    let gemini = &api["paths"]["/v1beta/models/{model}:streamGenerateContent"]["post"];
    assert!(gemini["responses"]["200"]["content"]["text/event-stream"].is_object());
    for method in ["generateContent", "countTokens"] {
        let op = &api["paths"][format!("/v1beta/models/{{model}}:{method}")]["post"];
        assert_eq!(op["parameters"][0]["name"], "model");
        assert!(op["responses"]["200"]["content"]["application/json"].is_object());
    }
    assert!(api["paths"]["/v1/messages/count_tokens"]["post"]["responses"]["200"]["content"]["application/json"].is_object());
    assert_eq!(
        api["components"]["securitySchemes"]["webSession"]["in"],
        "cookie"
    );
    for path in [
        "/v1beta/interactions",
        "/v1/chat/completions",
        "/chat/completions",
        "/v1/responses",
        "/responses",
        "/v1/messages",
        "/messages",
    ] {
        let types = &api["paths"][path]["post"]["responses"]["200"]["content"];
        assert!(types["text/event-stream"].is_object());
        assert!(types["application/json"].is_object());
    }
}

#[test]
fn references_resolve_and_page_rows_keep_their_actual_type() {
    let api = contract();
    let mut stack = vec![&api];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(reference) = node["$ref"].as_str() {
                    let pointer = reference.strip_prefix('#').expect("only local references");
                    assert!(api.pointer(pointer).is_some(), "missing {reference}");
                }
                stack.extend(map.values());
            }
            Value::Array(items) => stack.extend(items),
            _ => (),
        }
    }
    let schemas = &api["components"]["schemas"];
    for (name, page) in schemas.as_object().unwrap() {
        if let Some(row) = name.strip_prefix("Page_") {
            assert_eq!(
                page["properties"]["items"]["items"]["$ref"],
                format!("#/components/schemas/{row}")
            );
        }
    }
    for (path, expected) in [
        ("providers", "Provider"),
        ("keys", "GatewayKey"),
        ("usage/requests", "RequestRow"),
    ] {
        let list = &api["paths"][format!("/api/v2/gateway/{path}")]["get"];
        assert_eq!(
            list["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            format!("#/components/schemas/Page_{expected}")
        );
        let limit = list["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "limit")
            .unwrap();
        assert_eq!(limit["schema"]["maximum"], 200);
    }
}

#[test]
fn keys_and_recorded_content_stay_out_of_summaries() {
    let api = contract();
    let schemas = &api["components"]["schemas"];
    for name in [
        "Account",
        "Provider",
        "GatewayKey",
        "KeyPolicy",
        "RequestRow",
        "RouteAttempt",
    ] {
        let props = schemas[name]["properties"].as_object().unwrap();
        for forbidden in ["keys", "secret", "request", "response", "headers", "token"] {
            assert!(!props.contains_key(forbidden), "{name}.{forbidden}");
        }
    }
    assert_eq!(
        schemas["ProviderInput"]["properties"]["keys"]["writeOnly"],
        true
    );
    let issue = &api["paths"]["/api/v2/gateway/keys"]["post"]["responses"]["200"];
    assert_eq!(
        issue["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/IssuedKey"
    );
    let mut provider = json!({"name":"local","enabled":true,"models":["m1"],"endpoints":{}});
    assert!(
        serde_json::from_value::<ProviderInput>(provider.clone())
            .unwrap()
            .keys
            .is_none()
    );
    provider["keys"] = json!([]);
    assert_eq!(
        serde_json::from_value::<ProviderInput>(provider)
            .unwrap()
            .keys,
        Some(vec![])
    );
}

#[test]
fn event_data_is_scoped_and_contains_only_invalidation_information() {
    let api = contract();
    for (scope, event) in [("gateway", "GatewayEvent"), ("local", "LocalEvent")] {
        let stream = &api["paths"][format!("/api/v2/{scope}/events")]["get"];
        assert_eq!(stream["parameters"][0]["name"], "Last-Event-ID");
        let mime = &stream["responses"]["200"]["content"];
        assert_eq!(
            mime["text/event-stream"]["schema"]["$ref"],
            format!("#/components/schemas/{event}")
        );
    }
    let update = GatewayEvent::Changed {
        resource: GatewayResource::Allowances,
        id: Some("p1".into()),
    };
    assert_eq!(
        json!(update),
        json!({"type":"changed","resource":"allowances","id":"p1"})
    );
    let local = LocalEvent::Changed {
        resource: LocalResource::Sessions,
        id: None,
    };
    assert_eq!(
        json!(local),
        json!({"type":"changed","resource":"sessions"})
    );
    assert_eq!(json!(GatewayEvent::Reset), json!({"type":"reset"}));
    assert_eq!(json!(LocalEvent::Reset), json!({"type":"reset"}));
}

#[test]
fn forms_use_json_schema_keywords_and_patches_are_closed() {
    let field = FormField::String {
        title: "proxy.token".into(),
        choices: None,
        write_only: Some(true),
        max_length: Some(256),
    };
    let schema = FormSchema {
        kind: FormType::Object,
        properties: [("token".into(), field)].into(),
        required: vec![],
        additional_properties: false,
        order: vec!["token".into()],
    };
    let form = SettingsForm {
        revision: "r1".into(),
        schema,
        values: Default::default(),
        configured_secrets: vec!["token".into()],
    };
    assert_eq!(
        json!(form),
        json!({"revision":"r1","configuredSecrets":["token"],"values":{},"schema":{
            "type":"object","required":[],"additionalProperties":false,"x-moepie-order":["token"],
            "properties":{"token":{"type":"string","title":"proxy.token","writeOnly":true,"maxLength":256}}
        }})
    );
    let patch = json!({"revision":"r1","set":{},"clear":["token"]});
    assert_eq!(
        serde_json::from_value::<SettingsPatch>(patch)
            .unwrap()
            .clear,
        ["token"]
    );
    assert!(serde_json::from_value::<SettingsPatch>(json!({"set":{},"clear":[]})).is_err());
}

#[test]
fn module_switches_preserve_false_and_distinguish_inheritance() {
    let config = json!({"preset":"essentials","overrides":{"gateway":false,"sessions":true}});
    let parsed: ModuleConfig = serde_json::from_value(config).unwrap();
    assert_eq!(parsed.overrides.gateway, Some(false));
    assert_eq!(parsed.overrides.sessions, Some(true));
    assert_eq!(parsed.overrides.usage, None);
    let mut all = json!({"preset":"all","overrides":{}});
    for name in [
        "budget",
        "gateway",
        "groups",
        "library",
        "middleware",
        "otel",
        "redact",
        "rotation",
        "routing",
        "search",
        "sessions",
        "tools",
        "usage",
        "warmups",
    ] {
        all["overrides"][name] = json!(true);
    }
    assert_eq!(
        json!(serde_json::from_value::<ModuleConfig>(all.clone()).unwrap()),
        all
    );
    all["overrides"]["typo"] = json!(false);
    assert!(serde_json::from_value::<ModuleConfig>(all).is_err());
    assert!(
        serde_json::from_value::<ModuleConfig>(json!({"preset":"other","overrides":{}})).is_err()
    );
}
