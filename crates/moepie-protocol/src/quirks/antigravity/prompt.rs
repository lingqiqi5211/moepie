//! Detect the original prompt before rewriting. Account, HTTP status and
//! refusal wording are checked once by core's outage classifier.
use super::phrases::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit {
    Based,
    Identity,
    Created,
    Inside,
    Examples,
    Keywords,
    Billing,
    Sdk,
}
use Edit::*;

// First matching entry wins for the diagnostic, irrespective of text order.
const RULES: &[(&str, Edit, &str)] = &[
    ("you are codex, an agent based on gpt-5", Based, CODEX),
    ("you are codex, a coding agent based on gpt-5", Based, CODEX),
    (
        "you are a coding agent running in the codex cli",
        Identity,
        CODEXCLI,
    ),
    ("you are hermes agent", Identity, HERMES),
    (
        "an intelligent ai assistant created by nous research",
        Created,
        HERMES,
    ),
    ("you are opencode", Identity, OPENCODE),
    ("a coding assistant running inside pi", Inside, PI),
    (
        "codemode scripts and non-llm models such as classifiers and image models",
        Examples,
        PI,
    ),
    (
        "rfc 2119 keywords: must, required, should, recommended, may, optional.",
        Keywords,
        RFC,
    ),
    ("x-anthropic-billing-header:", Billing, TURNEDAWAY),
    ("built on anthropic's claude agent sdk", Sdk, TURNEDAWAY),
];

fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
}

// Match by word, keeping the original byte offsets. A BOM can act both as
// a word separator and as an invisible character inside a word.
fn prefix(mut text: &str, pattern: &str) -> Option<usize> {
    let start = text.len();
    for c in pattern.chars() {
        if c == ' ' {
            let mut space = false;
            text = text.trim_start_matches(|v: char| {
                let white = (v.is_whitespace() && v != '\u{85}') || v == '\u{feff}';
                space |= white;
                white || invisible(v)
            });
            if !space {
                return None;
            }
        } else {
            text = text.trim_start_matches(invisible);
            let got = text.chars().next()?;
            if !got.eq_ignore_ascii_case(&c) {
                return None;
            }
            text = &text[got.len_utf8()..];
        }
    }
    Some(start - text.len())
}

fn matches<'a>(s: &'a str, line: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    let first = line.as_bytes()[0];
    s.match_indices([first as char, first.to_ascii_uppercase() as char])
        .filter_map(move |(i, _)| prefix(&s[i..], line).map(|n| (i, i + n)))
}

/// Pass `hint(original_system).is_some()` as `Options::antigravity_turn`.
pub fn hint(system: &str) -> Option<&'static str> {
    RULES
        .iter()
        .find_map(|&(line, _, hint)| matches(system, line).next().map(|_| hint))
}

fn replace(edit: Edit, source: &str) -> String {
    let clean = source.replace(invisible, "");
    let lower = clean.to_ascii_lowercase();
    let mut out = clean;
    match edit {
        Identity => {
            if let Some(rest) = lower[3..].find("are") {
                out.replace_range(3..rest + 6, "'re");
            }
        }
        Based | Created | Inside => {
            let (from, to) = match edit {
                Based => ("based", "built"),
                Created => ("created", "built"),
                _ => ("inside", "within"),
            };
            if let Some(i) = lower.find(from) {
                out.replace_range(i..i + from.len(), to);
            }
            if edit != Inside {
                let word = if edit == Based { "on" } else { "by" };
                if let Some(i) = out.to_ascii_lowercase().rfind(word) {
                    out.replace_range(i..i + 2, word);
                }
            }
        }
        Examples => {
            if let (Some(i), Some(j)) = (lower.find("such"), lower.find("as")) {
                out.replace_range(i..j + 2, "like");
            }
        }
        Keywords => {
            if let Some(i) = lower.find("keywords") {
                out.insert(i + 3, ' ');
            }
        }
        Sdk => {
            if let Some(i) = lower.find("anthropic's") {
                out.replace_range(i..i + 11, "the");
                out.push_str(" by Anthropic");
            }
        }
        Billing => out.clear(),
    }
    out
}

pub(super) fn rewrite(text: &str, user: bool) -> String {
    let mut edits = Vec::new();
    for &(line, edit, _) in RULES {
        if user && edit != Based {
            continue;
        }
        for (i, mut end) in matches(text, line) {
            if edit == Billing {
                end += text[end..].find('\n').map_or(text.len() - end, |n| n + 1);
            }
            edits.push((i, end, edit));
        }
    }
    edits.sort_unstable_by_key(|e| e.0);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (i, end, edit) in edits {
        if i < at {
            continue;
        }
        out.push_str(&text[at..i]);
        out.push_str(&replace(edit, &text[i..end]));
        at = end;
    }
    out.push_str(&text[at..]);
    if user { out } else { out.replace(PATHS, OPEN) }
}
