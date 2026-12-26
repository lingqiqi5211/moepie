//! Antigravity-only edits applied around the shared Gemini encoder.
mod phrases;
mod prompt;
mod schema;
use crate::{
    ir::{Content, Request, Role},
    request::encode::plain,
    string, textcalls,
};
pub use prompt::hint;
pub use schema::parameters;
use serde_json::{Value, json};

pub(super) fn prepare(req: &mut Request, prompt_as_written: bool) {
    textcalls::drop_pseudo_calls(&mut req.turns, &req.tools);
    if prompt_as_written {
        return;
    }
    let system = prompt::rewrite(&plain(&req.instructions), false);
    req.instructions = vec![Content::Text(system).into()];
    for part in req
        .turns
        .iter_mut()
        .filter(|t| t.role == Role::User)
        .flat_map(|t| &mut t.parts)
    {
        if let Content::Text(t) = &mut part.content {
            *t = prompt::rewrite(t, true);
        }
    }
}

fn tool(part: &mut Value) {
    for key in ["functionCall", "functionResponse"] {
        let Some(f) = part.get_mut(key) else { continue };
        if let Some(Value::String(id)) = f.get_mut("id") {
            *id = id.replace(
                |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'),
                "_",
            );
        }
        if key == "functionResponse" {
            let response = &mut f["response"];
            let text = response.get("error").unwrap_or(&response["output"]).clone();
            *response = json!({"result":text});
        }
    }
}

// A tool-result turn is already separate from user prose. Its attachments
// follow their own result. Claude requires every result before any image.
fn images(parts: &mut Vec<Value>) {
    let mut iter = std::mem::take(parts).into_iter().peekable();
    let mut after = Vec::new();
    let mut files = Vec::new();
    while let Some(p) = iter.next() {
        let fr = &p["functionResponse"];
        let mut media = Vec::new();
        while let Some(item) = iter.next_if(|v| v["functionResponse"].is_null()) {
            let data = item.get("inlineData").unwrap_or(&item["fileData"]);
            let mime = string(&data["mimeType"]);
            // An image given by URL has no declared type, a file always does.
            if mime.is_empty() || mime.starts_with("image/") {
                media.push(item);
            } else if !mime.starts_with("audio/") {
                files.push(item);
            }
        }
        if !media.is_empty() {
            let label = if media.len() == 1 {
                "Image".into()
            } else {
                format!("{} images", media.len())
            };
            let text = format!(
                "{label} returned by tool {} (call {}):",
                string(&fr["name"]),
                string(&fr["id"])
            );
            after.push(json!({"text":text}));
            after.extend(media);
        }
        parts.push(p);
    }
    parts.extend(after);
    parts.extend(files);
}

pub(super) fn adapt(body: &mut Value, claude: bool) {
    if let Some(decls) = body
        .pointer_mut("/tools/0/functionDeclarations")
        .and_then(Value::as_array_mut)
    {
        for d in decls {
            let raw = d
                .as_object_mut()
                .unwrap()
                .remove("parametersJsonSchema")
                .unwrap();
            d["parameters"] = parameters(&raw);
        }
        let mode = &mut body["toolConfig"]["functionCallingConfig"]["mode"];
        if claude && *mode == "AUTO" {
            *mode = "VALIDATED".into();
        }
    }
    let Some(turns) = body["contents"].as_array_mut() else {
        return;
    };
    let mut result_turn = false;
    for mut turn in std::mem::take(turns) {
        let user = turn["role"] == "user";
        let Some(parts) = turn.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        parts.iter_mut().for_each(tool);
        let results = claude
            && parts
                .first()
                .is_some_and(|p| p["functionResponse"].is_object());
        if results {
            images(parts);
        }
        if result_turn
            && user
            && let Some(previous) = turns.last_mut()
        {
            previous["parts"].as_array_mut().unwrap().append(parts);
        } else {
            result_turn = results;
            turns.push(turn);
        }
    }
}
