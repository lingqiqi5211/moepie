//! Gemini can print a call as ordinary text, including across SSE records.
//! Emit normal Gemini parts so IDs, arguments and stop reasons have one owner.
use serde_json::{Value, json, value::RawValue};
const MARK: &str = "call:default_api:";
const QUOTE: &str = "<ctrl46>";
const MAX_HELD: usize = 256 << 10;

fn ident(s: &str) -> usize {
    s.bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || b"_-.".contains(b))
        .count()
}

fn next_key(s: &str) -> usize {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                let rest = s[i + 1..].trim_start_matches(' ');
                if ident(rest) > 0 && rest[ident(rest)..].starts_with(':') {
                    return i;
                }
            }
            _ => (),
        }
    }
    s.len()
}

fn valid(s: &str) -> bool {
    serde_json::from_str::<&RawValue>(s).is_ok()
}

fn arguments(mut s: &str) -> Option<String> {
    s = s.trim();
    let obj = format!("{{{s}}}");
    if valid(&obj) {
        return Some(obj);
    }
    let mut fields = Vec::new();
    while !s.is_empty() {
        let n = ident(s);
        if n == 0 {
            return None;
        }
        let key = &s[..n];
        s = s[n..].strip_prefix(':')?;
        let value = if let Some(rest) = s.strip_prefix(QUOTE) {
            let (quoted, tail) = rest.split_once(QUOTE)?;
            s = tail.trim_start_matches(' ');
            json!(quoted).to_string()
        } else {
            let (v, tail) = s.split_at(next_key(s));
            s = tail;
            let v = v.trim();
            if valid(v) {
                v.into()
            } else {
                json!(v).to_string()
            }
        };
        fields.push(format!("\"{key}\":{value}"));
        if !s.is_empty() {
            s = s.strip_prefix(',')?.trim_start_matches(' ');
        }
    }
    Some(format!("{{{}}}", fields.join(",")))
}

// None means incomplete, Err means ordinary prose.
fn call(s: &str) -> Option<Result<(Value, &str), ()>> {
    let (name, rest) = s.split_at(ident(s));
    if rest.is_empty() {
        return None;
    }
    if name.is_empty() || !rest.starts_with('{') {
        return Some(Err(()));
    }
    let mut depth = 1;
    let mut quoted = false;
    for (i, c) in rest.char_indices().skip(1) {
        if rest[i..].starts_with(QUOTE) {
            quoted = !quoted;
        }
        if quoted {
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => (),
        }
        if depth == 0 {
            let args = arguments(&rest[1..i]).ok_or(());
            return Some(args.map(|a| {
                (
                    json!({"functionCall":{"name":name,"args":a}}),
                    &rest[i + 1..],
                )
            }));
        }
    }
    None
}

#[derive(Default)]
pub(super) struct Written {
    held: String,
    pub tools: bool,
}
impl Written {
    pub fn take_tail(&mut self) -> Option<String> {
        (!self.held.is_empty()).then(|| std::mem::take(&mut self.held))
    }
    pub fn flush(&mut self, out: &mut Vec<Value>) {
        if let Some(text) = self.take_tail() {
            out.push(json!({"text":text}));
        }
    }
    pub fn finish(&mut self, message: &str, out: &mut Vec<Value>) {
        if !self.tools
            && let Some((_, s)) = message.split_once(MARK)
            && let Some(Ok((part, _))) = call(s)
        {
            self.tools = true;
            out.push(part);
        }
    }
    pub fn text(&mut self, text: &str, out: &mut Vec<Value>) {
        let mut held = std::mem::take(&mut self.held);
        held.push_str(text);
        let mut s = held.as_str();
        while let Some((before, after)) = s.split_once(MARK) {
            if !before.is_empty() {
                out.push(json!({"text":before}));
            }
            match call(after) {
                Some(Ok((part, tail))) => {
                    self.tools = true;
                    out.push(part);
                    s = tail;
                }
                None if after.len() + MARK.len() < MAX_HELD => {
                    self.held.push_str(MARK);
                    self.held.push_str(after);
                    return;
                }
                _ => {
                    out.push(json!({"text":MARK}));
                    s = after;
                }
            }
        }
        let n = (1..MARK.len())
            .rev()
            .find(|&i| s.ends_with(&MARK[..i]))
            .unwrap_or(0);
        let (text, prefix) = s.split_at(s.len() - n);
        if !text.is_empty() {
            out.push(json!({"text":text}));
        }
        self.held.push_str(prefix);
    }
}
