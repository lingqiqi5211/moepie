//! Inspect only the conversation tail, before planning. Route local replies through the codecs.
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol,
    ir::{Content, Part, Request, Role, Turn},
    reply, request,
};
use serde::de::{Deserializer, SeqAccess, Visitor};
use serde_json::{Value, json, value::RawValue};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    fmt,
};

const REPEATS: usize = 8;
const ITEMS: usize = 8 * REPEATS;

pub struct Loop {
    pub turns: usize,
    /// For the client notice only. Never forward arguments to the trace.
    pub called: String,
}

fn enough(source: Protocol, body: &[u8]) -> bool {
    let marks: &[&[u8]] = match source {
        Protocol::Chat => &[b"\"tool_call_id\""],
        Protocol::Responses => &[b"_output\""],
        Protocol::Messages => &[b"\"tool_result\""],
        Protocol::Gemini => &[b"\"functionResponse\"", b"\"function_response\""],
    };
    marks
        .iter()
        .flat_map(|mark| body.windows(mark.len()).filter(move |s| s == mark))
        .take(REPEATS)
        .count()
        == REPEATS
}

struct LastItems;
impl<'de> Visitor<'de> for LastItems {
    type Value = Option<VecDeque<&'de str>>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("conversation items")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = VecDeque::with_capacity(ITEMS);
        let mut trimmed = false;
        while let Some(item) = seq.next_element::<&'de RawValue>()? {
            if items.len() == ITEMS {
                items.pop_front();
                trimmed = true;
            }
            items.push_back(item.get());
        }
        Ok(trimmed.then_some(items))
    }
}
/// Borrow short requests. For long ones, keep at most 64 slices while scanning.
pub fn tail(source: Protocol, body: &[u8]) -> Cow<'_, [u8]> {
    let field = match source {
        Protocol::Chat | Protocol::Messages => "messages",
        Protocol::Responses => "input",
        Protocol::Gemini => "contents",
    };
    let Ok(fields) = serde_json::from_slice::<HashMap<String, &RawValue>>(body) else {
        return Cow::Borrowed(body);
    };
    let Some(list) = fields.get(field).map(|v| v.get()) else {
        return Cow::Borrowed(body);
    };
    let Ok(Some(items)) = serde_json::Deserializer::from_str(list).deserialize_seq(LastItems)
    else {
        return Cow::Borrowed(body);
    };
    let start = list.as_ptr() as usize - body.as_ptr() as usize;
    let size = body.len() - list.len() + items.iter().map(|item| item.len() + 1).sum::<usize>() + 1;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&body[..=start]);
    for (n, item) in items.into_iter().enumerate() {
        if n != 0 {
            out.push(b',');
        }
        out.extend_from_slice(item.as_bytes());
    }
    out.extend_from_slice(&body[start + list.len() - 1..]);
    Cow::Owned(out)
}

// Noise from Codex command output. Keep any other timing labels or progress counters intact.
fn line_noise(line: &str) -> Option<(&str, &str)> {
    if let Some(rest) = line.strip_prefix("Chunk ID: ") {
        let end = rest.find([' ', '\t', '\r', '\x0c']).unwrap_or(rest.len());
        return (end > 0).then(|| ("Chunk ID: ", &rest[end..]));
    }
    for prefix in ["Wall time: ", "Wall time "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let suffix = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
            if suffix.len() < rest.len() && suffix.starts_with(" second") {
                return Some((prefix, suffix));
            }
        }
    }
    None
}
fn durations(mut rest: &str, out: &mut String) {
    const NAME: &str = "\"duration_seconds\"";
    let space = |c| matches!(c, ' ' | '\n' | '\r' | '\t' | '\x0c');
    while let Some((before, after)) = rest.split_once(NAME) {
        out.push_str(before);
        out.push_str(NAME);
        rest = after;
        let Some(value) = after.trim_start_matches(space).strip_prefix(':') else {
            continue;
        };
        let start = value.trim_start_matches(space);
        let end = start.trim_start_matches(|c: char| {
            c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')
        });
        if start.len() != end.len() {
            out.push_str(&after[..after.len() - start.len()]);
            out.push('#');
            rest = end;
        }
    }
    out.push_str(rest);
}
fn steady(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    if text.contains("Wall time") || text.contains("Chunk ID: ") {
        for line in text.split_inclusive('\n') {
            let plain = line.strip_suffix('\n').unwrap_or(line);
            if let Some((prefix, suffix)) = line_noise(plain) {
                out.push_str(prefix);
                out.push('#');
                out.push_str(suffix);
                if line.ends_with('\n') {
                    out.push('\n');
                }
            } else {
                out.push_str(line);
            }
        }
        if !out.contains("\"duration_seconds\"") {
            return out;
        }
        let mut result = String::with_capacity(out.len());
        rest = &out;
        durations(rest, &mut result);
        return result;
    }
    durations(rest, &mut out);
    out
}

fn arguments(raw: &str) -> String {
    serde_json::from_str::<Value>(raw).map_or_else(|_| raw.into(), |v| v.to_string())
}
// Keep field boundaries even for embedded NULs. Ignore IDs after matching each result to its call.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Piece<'a> {
    Text(Cow<'a, str>),
    Image(&'a str, &'a str),
    File(&'a str, &'a str, &'a str),
    Thinking(&'a str),
    Redacted(&'a str),
    Call(&'a str, &'a str),
}
fn piece(part: &Part, result: bool) -> Piece<'_> {
    match &part.content {
        Content::Text(s) if result => Piece::Text(Cow::Owned(steady(s))),
        Content::Text(s) => Piece::Text(Cow::Borrowed(s)),
        Content::Image { url, .. } => Piece::Image(&part.media_type, url),
        Content::File {
            media_type,
            data,
            file_id,
        } => Piece::File(media_type, data, file_id),
        Content::Thinking(s) => Piece::Thinking(s),
        Content::Redacted(data) => Piece::Redacted(&data.data),
        Content::Call {
            name, arguments, ..
        } => Piece::Call(name, arguments),
        Content::Result { .. } => unreachable!("nested tool result"),
    }
}
type Outputs<'a> = Vec<(bool, Vec<Piece<'a>>)>;
#[derive(PartialEq, Eq)]
struct Exchange<'a> {
    calls: Vec<(&'a str, String, Outputs<'a>)>,
    rest: Vec<Piece<'a>>,
}
fn parts(turns: &[Turn]) -> impl Iterator<Item = &Part> {
    turns.iter().flat_map(|turn| &turn.parts)
}
fn exchange<'a>(asked: &'a [Turn], said: &'a [Turn]) -> Option<Exchange<'a>> {
    let mut outputs: HashMap<&str, Outputs<'a>> = HashMap::new();
    let mut rest = vec![];
    for part in parts(said) {
        if let Content::Result {
            call_id,
            parts,
            failed,
        } = &part.content
        {
            outputs
                .entry(call_id)
                .or_default()
                .push((*failed, parts.iter().map(|p| piece(p, true)).collect()));
        } else {
            rest.push(piece(part, false));
        }
    }
    if outputs.is_empty() {
        return None;
    }
    let mut calls = vec![];
    for part in parts(asked) {
        if let Content::Call {
            id,
            name,
            arguments: raw,
        } = &part.content
        {
            calls.push((
                name.as_str(),
                arguments(raw),
                outputs.remove(id.as_str()).unwrap_or_default(),
            ));
        }
    }
    if calls.is_empty() {
        return None;
    }
    calls.extend(
        outputs
            .into_values()
            .map(|values| ("", String::new(), values)),
    );
    calls.sort_unstable();
    Some(Exchange { calls, rest })
}
fn called(asked: &[Turn]) -> String {
    parts(asked)
        .filter_map(|part| {
            let Content::Call {
                name,
                arguments: raw,
                ..
            } = &part.content
            else {
                return None;
            };
            let mut args = arguments(raw);
            if let Some((end, _)) = args.char_indices().nth(120) {
                args.truncate(end);
                args.push('…');
            }
            Some(format!("{name} {args}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

// A native history can contain handles which cannot be translated. Only
// adapt the inspection copy. Keep distinct file IDs as distinct results.
fn preserve_handles(items: &mut [Value]) {
    for item in items {
        for field in ["content", "output"] {
            let Some(parts) = item.get_mut(field).and_then(Value::as_array_mut) else {
                continue;
            };
            for part in parts {
                if part["type"] == "input_image"
                    && part["image_url"].as_str().is_none_or(str::is_empty)
                    && let Some(id) = part["file_id"].as_str()
                {
                    *part = json!({"type":"file", "file":{"file_id":id}});
                }
            }
        }
    }
}

fn conversation(source: Protocol, body: &[u8]) -> Option<Request> {
    use request::InputError;
    let field = match request::parse(source, body) {
        Ok(req) => return Some(req),
        Err(InputError::PreviousResponse(_) | InputError::ImageHandle) => "input",
        Err(InputError::NoCallableTools) => "contents",
        Err(InputError::Invalid) => return None,
    };
    // The previous response and the allowlist govern the next call. Only
    // the visible exchanges count. Preserve raw tool arguments when possible.
    let fields: HashMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
    let history = fields.get(field)?;
    let bytes = if source == Protocol::Responses {
        let mut items: Vec<Value> = serde_json::from_str(history.get()).ok()?;
        preserve_handles(&mut items);
        serde_json::to_vec(&HashMap::from([(field, items)])).ok()?
    } else {
        serde_json::to_vec(&HashMap::from([(field, history)])).ok()?
    };
    request::parse(source, &bytes).ok()
}

pub fn detect(source: Protocol, body: &[u8], enabled: bool) -> Option<Loop> {
    if !enabled || !enough(source, body) {
        return None;
    }
    let req = conversation(source, &tail(source, body))?;
    let mut runs = req.turns.chunk_by(|a, b| a.role == b.role).rev();
    let mut last = None;
    let mut turns = 0;
    while let (Some(said), Some(asked)) = (runs.next(), runs.next()) {
        if said[0].role != Role::User {
            break;
        }
        let Some(current) = exchange(asked, said) else {
            break;
        };
        if let Some((previous, _)) = &last {
            if *previous != current {
                break;
            }
        } else {
            last = Some((current, asked));
        }
        turns += 1;
    }
    if turns < REPEATS {
        return None;
    }
    Some(Loop {
        turns,
        called: called(last?.1),
    })
}
impl Loop {
    pub fn answer(
        &self,
        protocol: Protocol,
        model: &str,
        stream: bool,
        created: u64,
    ) -> Result<Vec<u8>, reply::Error> {
        let notice = format!(
            "magpie stopped this turn before it reached the model: the agent ran the same tool call {} times in a row and got the same result every time ({}). The model is stuck repeating it, and each further turn would spend your quota with no progress, so this turn was sent nowhere. Tell the agent how to go on and the conversation continues; Settings › Models › Replies › Stop looping replies turns this check off.",
            self.turns, self.called
        );
        let id = format!("msg_magpie_{created}");
        let local = json!({"id":id,"object":"chat.completion","model":model,"created":created,
            "choices":[{"index":0,"message":{"role":"assistant","content":notice},"finish_reason":"stop"}]});
        reply::Translation::new(
            protocol,
            Protocol::Chat,
            ReplyMeta::new(model, &id, created),
            stream,
        )
        .whole(local.to_string().as_bytes())
    }
}
