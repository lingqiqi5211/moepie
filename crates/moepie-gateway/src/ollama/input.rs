use super::Mode;
use moepie_protocol::interactions::image_type;
use serde::Deserialize;
use serde_json::{Value, json};

// encoding/json leaves a non-pointer Go field at its zero value on null.
pub(super) fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
fn items<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(nullable::<_, Vec<Option<T>>>(d)?
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect())
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Message {
    #[serde(deserialize_with = "nullable")]
    role: String,
    #[serde(deserialize_with = "nullable")]
    content: String,
    #[serde(deserialize_with = "nullable")]
    thinking: String,
    #[serde(deserialize_with = "items")]
    images: Vec<String>,
    #[serde(deserialize_with = "items")]
    tool_calls: Vec<Tool>,
    #[serde(deserialize_with = "nullable")]
    tool_name: String,
    #[serde(deserialize_with = "nullable")]
    tool_call_id: String,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Tool {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    function: Function,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Function {
    #[serde(deserialize_with = "nullable")]
    name: String,
    arguments: Value,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Request {
    #[serde(deserialize_with = "nullable")]
    pub model: String,
    pub stream: Option<bool>,
    pub think: Value,
    #[serde(deserialize_with = "items")]
    messages: Vec<Message>,
    #[serde(deserialize_with = "nullable")]
    prompt: String,
    #[serde(deserialize_with = "nullable")]
    system: String,
    #[serde(deserialize_with = "items")]
    images: Vec<String>,
    tools: Value,
    format: Value,
    options: Option<serde_json::Map<String, Value>>,
}
fn content(text: String, images: Vec<String>) -> Value {
    if images.is_empty() {
        return Value::String(text);
    }
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(json!({"type":"text","text":text}))
    }
    for img in images {
        let url = if img.starts_with("data:") {
            img
        } else {
            // Sniff only the prefix, preserving the original base64 on the wire.
            let prefix: String = img
                .chars()
                .filter(|c| !matches!(c, '\r' | '\n'))
                .take(64)
                .collect();
            format!("data:{};base64,{img}", image_type(&prefix))
        };
        parts.push(json!({"type":"image_url","image_url":{"url":url}}));
    }
    Value::Array(parts)
}
type Calls = Vec<(String, String)>;
fn assistant(i: usize, m: Message, open: &mut Calls) -> Value {
    let mut out = json!({"role":"assistant","content":m.content});
    if !m.thinking.is_empty() {
        out["reasoning_content"] = Value::String(m.thinking)
    }
    let tools = m.tool_calls;
    if tools.is_empty() {
        return out;
    }
    open.clear();
    let mut calls = vec![];
    for (j, t) in tools.into_iter().enumerate() {
        let id = if t.id.is_empty() {
            format!("call_{i}_{j}")
        } else {
            t.id
        };
        let args = match t.function.arguments {
            Value::Null => "{}".into(),
            Value::String(s) => s,
            v => v.to_string(),
        };
        calls.push(
            json!({"id":id,"type":"function","function":{"name":t.function.name,"arguments":args}}),
        );
        open.push((id, t.function.name));
    }
    out["tool_calls"] = Value::Array(calls);
    if m.content.is_empty() {
        out["content"] = Value::Null
    }
    out
}
fn messages(items: Vec<Message>) -> Result<Vec<Value>, &'static str> {
    let mut open = Calls::new();
    let mut out = vec![];
    for (i, m) in items.into_iter().enumerate() {
        let role = m.role.to_ascii_lowercase();
        match role.as_str() {
            "system" | "developer" => out.push(json!({"role":role,"content":m.content})),
            "user" => out.push(json!({"role":"user","content":content(m.content,m.images)})),
            "assistant" => out.push(assistant(i, m, &mut open)),
            "tool" => {
                let mut id = m.tool_call_id;
                let pick = open
                    .iter()
                    .position(|(key, name)| {
                        if id.is_empty() {
                            !m.tool_name.is_empty() && m.tool_name == *name
                        } else {
                            id == *key
                        }
                    })
                    .or_else(|| (id.is_empty() && !open.is_empty()).then_some(0));
                if let Some(index) = pick {
                    id = open.remove(index).0
                }
                if id.is_empty() {
                    return Err("tool result with no preceding call");
                }
                out.push(json!({"role":"tool","tool_call_id":id,"content":m.content}));
                if !m.images.is_empty() {
                    out.push(json!({"role":"user","content":content(String::new(),m.images)}));
                }
            }
            _ => return Err("unknown message role"),
        }
    }
    Ok(out)
}
impl Request {
    pub fn empty(&self, mode: Mode) -> bool {
        match mode {
            Mode::Generate => self.prompt.is_empty() && self.images.is_empty(),
            Mode::Chat => self.messages.is_empty(),
        }
    }
    pub fn convert(self, mode: Mode) -> Result<Value, &'static str> {
        let stream = self.stream.unwrap_or(true);
        let msgs = match mode {
            Mode::Chat => messages(self.messages)?,
            Mode::Generate => {
                let mut out = vec![];
                if !self.system.is_empty() {
                    out.push(json!({"role":"system","content":self.system}))
                }
                out.push(json!({"role":"user","content":content(self.prompt,self.images)}));
                out
            }
        };
        let mut out = json!({"model":self.model,"stream":stream});
        out["messages"] = Value::Array(msgs);
        if stream {
            out["stream_options"] = json!({"include_usage":true})
        }
        if mode == Mode::Chat && !self.tools.is_null() {
            out["tools"] = self.tools
        }
        match self.format {
            Value::Null => {}
            Value::String(s) if s.is_empty() => {}
            Value::String(s) if s == "json" => {
                out["response_format"] = json!({"type":"json_object"})
            }
            schema @ Value::Object(_) => {
                out["response_format"] =
                    json!({"type":"json_schema","json_schema":{"name":"response","schema":schema}})
            }
            _ => return Err("invalid format"),
        }
        for (k, v) in self.options.unwrap_or_default() {
            match k.as_str() {
                "temperature" | "top_p" | "seed" | "presence_penalty" | "frequency_penalty"
                | "stop"
                    if !v.is_null() =>
                {
                    out[k] = v
                }
                "num_predict" => {
                    if let Some(n) = v.as_f64().filter(|n| *n > 0.) {
                        out["max_tokens"] = json!(n as i64)
                    }
                }
                _ => {}
            }
        }
        match self.think {
            Value::String(s) => {
                if !s.is_empty() {
                    out["reasoning_effort"] = Value::String(s)
                }
            }
            Value::Null | Value::Bool(_) => {}
            _ => return Err("invalid think value"),
        }
        Ok(out)
    }
}
