//! The published contract of everything this server mounts.
use crate::management;

/// The model listener is the only one mounted today. Scope names the backend
/// a client should address, independently of which port serves the operation.
pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut api = moepie_gateway::openapi();
    api.info.title = "moepie".into();
    for item in api.paths.paths.values_mut() {
        for operation in item.get.iter_mut().chain(&mut item.post) {
            let extensions = operation.extensions.get_or_insert_default();
            extensions.insert("x-moepie-scope".into(), serde_json::json!("gateway"));
            extensions.insert("x-moepie-listener".into(), serde_json::json!("gateway"));
            extensions.insert("x-moepie-implemented".into(), serde_json::json!(true));
        }
    }
    management::describe(&mut api);
    api
}

/// Keep the checked-in contract byte-stable even when extension maps iterate
/// in a different order in the next process.
pub fn openapi_json() -> serde_json::Result<Vec<u8>> {
    let mut document = serde_json::to_value(openapi())?;
    document.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&document)?;
    bytes.push(b'\n');
    Ok(bytes)
}
