//! Stateless Interactions. Reuse the Gemini route for every provider. Only
//! the envelope, turn format and downstream event vocabulary are different.
mod input;
mod options;
mod reply;
#[doc(hidden)]
pub use input::image_type;
pub use reply::Reply;

use crate::{array, string};
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};

pub struct Request {
    /// Echo the supplied spelling even when `models/` is removed for routing.
    pub model: String,
    pub stream: bool,
    pub summaries: bool,
    pub body: Vec<u8>,
}

impl Request {
    pub fn target(&self) -> &str {
        let model = self.model.trim();
        model.strip_prefix("models/").unwrap_or(model)
    }
}

#[derive(Serialize)]
struct Generate {
    contents: Vec<input::Turn>,
    #[serde(flatten)]
    options: Value,
}

pub fn request(data: &[u8]) -> Result<Request, String> {
    let root: &RawValue = serde_json::from_slice(data).map_err(|e| invalid(syntax_at(data, &e)))?;
    let mut v: Value = serde_json::from_str(root.get()).map_err(|e| invalid(syntax(&e)))?;
    if !v.is_object() && !v.is_null() {
        return Err(invalid(format!(
            "json: cannot unmarshal {} into Go value of type gateway.ixRequest",
            kind(&v)
        )));
    }
    options::validate(&v).map_err(invalid)?;
    for key in ["previous_interaction_id", "continuation_token"] {
        if !string(&v[key]).is_empty() {
            return Err(format!(
                "{key} is not supported: magpie keeps no interactions. Send the whole conversation in input, with store false"
            ));
        }
    }
    if !v["agent"].is_null() && v["agent"] != "" {
        return Err("agent is not supported: magpie serves models, not Google's agents".into());
    }
    if v["background"] == true {
        return Err("background is not supported: magpie answers while the request is open".into());
    }
    let mut req = Request {
        model: string(&v["model"]).into(),
        stream: v["stream"] == true,
        summaries: string(&v["generation_config"]["thinking_summaries"])
            .eq_ignore_ascii_case("auto"),
        body: Vec::new(),
    };
    if req.target().is_empty() {
        return Err(invalid("model is required"));
    }
    // Keep the original slices for function arguments and results.
    let fields: crate::messages::Fields =
        serde_json::from_str(root.get()).map_err(|e| invalid(e.to_string()))?;
    let contents =
        input::turns(v["input"].take(), fields.get("input").copied()).map_err(invalid)?;
    let options = options::generate(&v).map_err(invalid)?;
    req.body = serde_json::to_vec(&Generate { contents, options }).expect("valid Google request");
    Ok(req)
}

fn invalid(detail: impl std::fmt::Display) -> String {
    format!("invalid request: {detail}")
}

fn syntax(e: &serde_json::Error) -> String {
    if e.is_eof() {
        "unexpected end of JSON input".into()
    } else {
        e.to_string()
    }
}

// The response envelope exposes the JSON scanner's error. Use the byte at
// serde's reported position, including for a stringified arguments object.
fn syntax_at(bytes: &[u8], e: &serde_json::Error) -> String {
    let line = bytes.split(|b| *b == b'\n').nth(e.line().saturating_sub(1));
    let col = e.column().saturating_sub(1);
    let Some((line, ch)) = line.and_then(|s| Some((s, char::from(*s.get(col)?)))) else {
        return syntax(e);
    };
    let msg = e.to_string();
    let detail = msg.split(" at line ").next().unwrap_or_default();
    let context = match detail {
        "expected ident" => {
            for literal in ["null", "true", "false"] {
                for len in 1..literal.len() {
                    if line[..col].ends_with(&literal.as_bytes()[..len]) {
                        let expected = char::from(literal.as_bytes()[len]);
                        return format!(
                            "invalid character {ch:?} in literal {literal} (expecting {expected:?})"
                        );
                    }
                }
            }
            return syntax(e);
        }
        "key must be a string" => "looking for beginning of object key string",
        "expected value" => "looking for beginning of value",
        "expected `:`" => "after object key",
        "expected `,` or `}`" => "after object key:value pair",
        "expected `,` or `]`" => "after array element",
        "trailing characters" => "after top-level value",
        "trailing comma" if ch == '}' => "looking for beginning of object key string",
        "trailing comma" => "looking for beginning of value",
        "invalid escape" => "in string escape code",
        _ => return syntax(e),
    };
    format!("invalid character {ch:?} {context}")
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::String(_) => "string",
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
    }
}

fn blocks<'a>(label: &str, v: &'a Value) -> Result<&'a [Value], String> {
    let items = if v.is_object() {
        std::slice::from_ref(v)
    } else if v.is_array() {
        array(v)
    } else {
        return Err(format!(
            "{label}: json: cannot unmarshal {} into Go value of type []map[string]interface {{}}",
            kind(v)
        ));
    };
    if let Some(b) = items.iter().find(|b| !b.is_object() && !b.is_null()) {
        return Err(format!(
            "{label}: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
            kind(b)
        ));
    }
    Ok(items)
}

fn nonempty(v: &Value) -> Option<&str> {
    v.as_str().filter(|x| !x.is_empty())
}
fn copy_text(from: &Value, to: &mut Value, keys: &[(&str, &str)]) {
    for &(src, dst) in keys {
        if let Some(t) = nonempty(&from[src]) {
            to[dst] = json!(t);
        }
    }
}
