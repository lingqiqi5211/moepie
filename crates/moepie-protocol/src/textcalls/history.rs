use super::{
    Names,
    marks::{Prose, tag},
    parse,
};
use crate::{
    ir::{Content, Role, Tool, Turn},
    messages::Fields,
};

fn words(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn remove(text: &str, names: &Names) -> Option<String> {
    let at = Prose::default().find(text)?;
    let block = &text[at..];
    let (call, rest) = if let Some(s) = block.strip_prefix("<tool_call>") {
        parse::tool(s.trim_ascii_start(), names, false)?
    } else {
        let t = tag(block)?;
        if t.kind != "invoke" || t.close {
            return None;
        }
        parse::invoke(t.name?, t.after, names, false)?
    };
    if !block[..block.len() - rest.len()].trim_end().ends_with('>') {
        return None;
    }
    let args: Fields = serde_json::from_str(&call.arguments).ok()?;
    let result = args.get("result")?.get();
    if result == "null" {
        return None;
    }
    let value = serde_json::from_str::<String>(result).unwrap_or_else(|_| result.into());
    let w = words(&value);
    if w.is_empty() || !words(rest).contains(&w) {
        return None;
    }
    Some(
        format!("{}{rest}", &text[..at])
            .trim_ascii_start()
            .to_owned(),
    )
}

/// Only Code Assist's Antigravity history used this in 0.1.17. Ordinary
/// protocol translation must keep the user's original conversation intact.
pub fn drop_pseudo_calls(turns: &mut [Turn], tools: &[Tool]) {
    let names = Names::from_tools(tools);
    if names.is_empty() {
        return;
    }
    for turn in turns {
        if turn.role != Role::Assistant
            || !turn
                .parts
                .iter()
                .any(|p| matches!(&p.content,Content::Text(s) if s.contains('<')))
        {
            continue;
        }
        let mut text = String::new();
        if turn.parts.iter().all(|p| match &p.content {
            Content::Text(s) => {
                text.push_str(s);
                true
            }
            Content::Thinking(_) => true,
            _ => false,
        }) && let Some(kept) = remove(&text, &names)
        {
            turn.parts = vec![Content::Text(kept).into()];
        }
    }
}
