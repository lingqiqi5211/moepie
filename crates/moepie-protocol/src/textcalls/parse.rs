//! Read one written call. Keep argument objects as JSON tokens throughout.
use super::{
    Call, Names,
    marks::{self, tag},
};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::HashMap};

#[derive(Default)]
struct Args<'a> {
    indices: HashMap<&'a str, usize>,
    pairs: Vec<(&'a str, String)>,
}
impl<'a> Args<'a> {
    fn add(&mut self, k: &'a str, v: &str, literal: bool) {
        let value = if !literal && serde_json::from_str::<&RawValue>(v.trim()).is_ok() {
            v.trim().to_owned()
        } else {
            serde_json::to_string(v).expect("string")
        };
        let n = self.pairs.len();
        let i = *self.indices.entry(k).or_insert(n);
        if i == n {
            self.pairs.push((k, value));
        } else {
            self.pairs[i].1 = value;
        }
    }
    fn call(self, name: &str) -> Call {
        let mut arguments = String::from("{");
        for (i, (key, value)) in self.pairs.into_iter().enumerate() {
            if i > 0 {
                arguments.push(',');
            }
            arguments.push_str(&serde_json::to_string(key).expect("key"));
            arguments.push(':');
            arguments.push_str(&value);
        }
        arguments.push('}');
        Call {
            name: name.into(),
            arguments,
        }
    }
}

// Raw file writes sometimes contain actual newlines and tabs inside strings.
// Stop scanning at this object's end even if many calls share one delta.
fn object(s: &str) -> Option<(Cow<'_, str>, &str)> {
    if !s.starts_with('{') {
        return None;
    }
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    let (mut start, mut fixed) = (0, String::new());
    for (i, b) in s.bytes().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b'\r' | b'\n' | b'\t' if quoted => {
                fixed.push_str(&s[start..i]);
                fixed.push_str(match b {
                    b'\r' => "\\r",
                    b'\n' => "\\n",
                    _ => "\\t",
                });
                start = i + 1;
            }
            b'{' if !quoted => depth += 1,
            b'}' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    let (raw, rest) = s.split_at(i + 1);
                    if start == 0 {
                        return Some((Cow::Borrowed(raw), rest));
                    }
                    fixed.push_str(&raw[start..]);
                    return Some((Cow::Owned(fixed), rest));
                }
            }
            _ => (),
        }
    }
    None
}

#[derive(Deserialize)]
struct Hermes<'a> {
    name: String,
    #[serde(borrow, default)]
    arguments: Option<&'a RawValue>,
    #[serde(borrow, default)]
    parameters: Option<&'a RawValue>,
    #[serde(borrow, default)]
    input: Option<&'a RawValue>,
}

fn hermes<'a>(s: &'a str, names: &Names, strict: bool) -> Option<(Call, &'a str)> {
    let (raw, rest) = object(s)?;
    let h: Hermes = serde_json::from_str(&raw).ok()?;
    if !names.contains(&h.name) {
        return None;
    }
    let args = h
        .arguments
        .or(h.parameters)
        .or(h.input)
        .map_or("{}", RawValue::get);
    let arguments = if args.starts_with('"') {
        let text: String = serde_json::from_str(args).ok()?;
        let (v, end) = object(text.trim())?;
        if !end.is_empty() {
            return None;
        }
        serde_json::from_str::<&RawValue>(&v).ok()?;
        v.into_owned()
    } else if args.starts_with('{') {
        args.to_owned()
    } else {
        return None;
    };
    let next = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || "}]\"'>".contains(c));
    // Stray punctuation before a later close can mean an unescaped
    // quote ended the command early. Never run just the parsed prefix.
    let debris = &rest[..rest.len() - next.len()];
    let suspect = !debris.trim_ascii().is_empty() || (debris.is_empty() && !next.starts_with('<'));
    let after = if let Some(end) = next.strip_prefix("</tool_call>") {
        end
    } else if strict || (suspect && next.contains("</tool_call>")) {
        return None;
    } else {
        rest
    };
    Some((
        Call {
            name: h.name,
            arguments,
        },
        after,
    ))
}

fn parameters<'a>(s: &'a str, names: &Names, strict: bool) -> Option<(Call, &'a str)> {
    let b = s
        .strip_prefix('{')?
        .trim_ascii_start()
        .strip_prefix("\"name\"")?
        .trim_ascii_start()
        .strip_prefix(':')?
        .trim_ascii_start()
        .strip_prefix('"')?;
    let (name, rest) = b.split_once('"')?;
    if !names.contains(name) {
        return None;
    }
    let mut rest = rest.trim_ascii_start();
    rest = rest.strip_prefix('}').unwrap_or(rest).trim_ascii_start();
    rest = rest.strip_prefix('>').unwrap_or(rest).trim_ascii_start();
    let mut args = Args::default();
    while rest.starts_with("<parameter") {
        let p = tag(rest)?;
        if p.kind != "parameter" {
            return None;
        }
        let key = p.name.filter(|k| !k.is_empty())?;
        let end = p
            .after
            .match_indices('<')
            .find(|(i, _)| {
                ["</parameter>", "<parameter", "</tool_call>", "<tool_call>"]
                    .iter()
                    .any(|m| p.after[*i..].starts_with(m))
            })
            .map_or(p.after.len(), |(i, _)| i);
        let (val, tail) = p.after.split_at(end);
        if strict && !tail.starts_with("</parameter>") {
            return None;
        }
        args.add(key, marks::cut(val.trim_matches(['\r', '\n'])), false);
        rest = tail
            .strip_prefix("</parameter>")
            .unwrap_or(tail)
            .trim_ascii_start();
    }
    if args.pairs.is_empty() || (strict && !rest.starts_with("</tool_call>")) {
        return None;
    }
    Some((
        args.call(name),
        rest.strip_prefix("</tool_call>").unwrap_or(rest),
    ))
}

pub(super) fn glm_name(s: &str) -> &str {
    &s[..s
        .find(|c: char| c.is_ascii_whitespace() || "<>{}\"".contains(c))
        .unwrap_or(s.len())]
}
fn glm<'a>(s: &'a str, names: &Names, strict: bool) -> Option<(Call, &'a str)> {
    let name = glm_name(s);
    if !names.contains(name) {
        return None;
    }
    let mut args = Args::default();
    let mut rest = s[name.len()..].trim_ascii_start();
    while let Some(pair) = rest.strip_prefix("<arg_key>") {
        let (key, next) = pair.split_once("</arg_key>")?;
        let (val, end) = next
            .trim_ascii_start()
            .strip_prefix("<arg_value>")?
            .split_once("</arg_value>")?;
        args.add(key.trim(), val, false);
        rest = end.trim_ascii_start();
    }
    if let Some(end) = rest.strip_prefix("</tool_call>") {
        rest = end;
    } else if strict || (!rest.is_empty() && !rest.starts_with("<tool_call>")) {
        return None;
    }
    Some((args.call(name), rest))
}

pub(super) fn tool<'a>(s: &'a str, names: &Names, strict: bool) -> Option<(Call, &'a str)> {
    if s.starts_with('{') {
        parameters(s, names, strict).or_else(|| hermes(s, names, strict))
    } else {
        glm(s, names, strict)
    }
}

pub(super) fn invoke<'a>(
    name: &str,
    s: &'a str,
    names: &Names,
    strict: bool,
) -> Option<(Call, &'a str)> {
    if !names.contains(name) {
        return None;
    }
    let mut args = Args::default();
    let mut param = None;
    let mut rest = None;
    for (i, _) in s.match_indices('<') {
        let Some(t) = tag(&s[i..]) else {
            continue;
        };
        if t.kind == "invoke" {
            if strict && (!t.close || param.is_some()) {
                return None;
            }
            rest = Some(if t.close { t.after } else { &s[i..] });
            break;
        }
        if t.kind == "parameter" {
            if let Some(key) = t.name.filter(|k| !k.is_empty() && !t.close) {
                if strict && param.is_some() {
                    return None;
                }
                param = Some((key, s.len() - t.after.len(), t.literal));
            } else if let Some((key, start, literal)) = param.take() {
                if strict && !t.close {
                    return None;
                }
                args.add(key, &s[start..i], literal);
            } else if strict {
                return None;
            }
        }
    }
    Some((
        args.call(name),
        if strict {
            rest?
        } else {
            rest.unwrap_or_default()
        },
    ))
}
