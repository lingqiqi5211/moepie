//! Redact upstream text before clipping it. A cutoff must not expose the
//! beginning of a credential or the local part of an email address.
use super::body::clip;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

const HIDDEN: &str = "[redacted]";
macro_rules! rules {
    ($($name:ident = $pattern:literal;)*) => {$(
        static $name: LazyLock<Regex> = LazyLock::new(|| super::words::compile($pattern).expect(stringify!($name)));
    )*};
}
rules! {
    HEADER = r#"(?i)\b(?:x-[a-z0-9-]+|[a-z0-9]+-(?:type|length|encoding|language|agent|control|id|token|key|secret|policy|version|signature|location|authorization|request-id|request-key)|sec-[a-z0-9-]+|accept-[a-z0-9-]+|host|origin|referer|accept|headers?|authorization|cookie|connection|forwarded|trailer|via|proxy-authorization)["']*\s*[:=](?u-i:[^\r\n])*"#;
    EMAIL = r"(?i)[a-z0-9_.%+-]+@[a-z0-9.-]+";
    KEY = r"(?i)\b(?:sk-|gh[pousr]_|github_pat_|AIza|eyJ)[a-z0-9_.-]+";
    URL = r#"(?i)https?://(?u-i:[^[:space:]"'])*"#;
    PATH = r#"(?i)[a-z]:[\\/]|\\\\|~/|(?:^|[\s"'(=:,;\[]|[a-z0-9]/)/(?u-i:[^/[:space:]"',;()\[\]])+/"#;
    LONG = r"(?i)[a-z0-9_+=-]{40,}";
    RUN = r#"(?i)https?://(?u-i:[^[:space:]"'])*|[a-z0-9_.+/-]{38,}={0,2}"#;
    LABEL = r#"(?i)\b(?:unrecognized|unexpected|unknown) key:\s*\\*["'][a-z_]{1,32}\\*["']|(password|secret|token|key)([\s\\"']*[:=]\s*|\s+is\s+|\s+)(?:\\*["'])?"#;
    BASIC = r#"(?i)\bbasic\s+(?:\\*["'])?([a-z0-9_+/-]+=*)"#;
    BEARER = r#"(?i)\bbearer\s+(?:\\*["'])?(?u-i:[^[:space:]"'])+"#;
}

fn api_path(path: &str) -> bool {
    let s = path.trim_start_matches('/');
    let route = s.split_once('/').map_or("", |(prefix, _)| prefix);
    (route == "api"
        || route
            .strip_prefix('v')
            .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())))
        && !s.contains(['?', '=', '@', '%'])
        && !s
            .split('/')
            .any(|p| p.len() >= 20 && !p.contains('.') && (p.len() >= 40 || digit(p)))
}
fn digit(s: &str) -> bool {
    s.contains(|c: char| c.is_ascii_digit())
}
fn capitals(s: &str) -> bool {
    s.chars().skip(1).any(|c| c.is_ascii_uppercase())
}
// A URL or API route can still contain an opaque segment. Check individual
// runs independently of the detector for Base64 split across slashes.
fn long_secret(run: &str) -> bool {
    run.len() >= 100
        || run
            .bytes()
            .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || run.bytes().all(|b| b.is_ascii_hexdigit())
}
fn random_run(token: &str) -> bool {
    if token.contains("://") || api_path(token) {
        return false;
    }
    token
        .split('.')
        .filter(|r| r.len() >= 40 && r.contains('/'))
        .any(|run| {
            run.split('/').any(|p| {
                p.bytes().any(|b| b.is_ascii_lowercase())
                    && (capitals(p) || digit(p) && p.starts_with(|c: char| c.is_ascii_uppercase()))
            })
        })
}
fn basic(word: &str) -> bool {
    STANDARD_NO_PAD
        .decode(word.trim_end_matches('='))
        .is_ok_and(|bytes| {
            bytes.contains(&b':')
                && std::str::from_utf8(&bytes).is_ok_and(|s| !s.contains(char::is_control))
        })
        || word.len() >= 8 && (capitals(word) || word.contains(['/', '+', '=']))
}
fn credential(word: &str, link: &str) -> bool {
    if link.contains([':', '=']) {
        return true;
    }
    if !link.trim().is_empty() {
        let status = word.trim_end_matches(['.', ',', ':', ';', '!', '?', ')', ']']);
        return !matches!(
            status.to_ascii_lowercase().as_str(),
            "expired"
                | "invalid"
                | "missing"
                | "for"
                | "not"
                | "no"
                | "already"
                | "revoked"
                | "disabled"
                | "required"
                | "unavailable"
                | "inactive"
                | "valid"
                | "rejected"
                | "malformed"
                | "unauthorized"
                | "incorrect"
                | "blocked"
        );
    }
    let inner = word.trim_end_matches(|c: char| c.is_ascii_punctuation());
    !word.contains("://")
        && inner.is_ascii()
        && (inner.len() >= 20
            || digit(inner) && (inner.len() >= 6 || !inner.bytes().all(|b| b.is_ascii_digit()))
            || capitals(inner) && inner.contains(|c: char| c.is_ascii_lowercase())
            || inner.contains([
                ':', '+', '=', '$', '!', '#', '%', '^', '&', '*', '~', ')', ']', '}',
            ]))
}
// Match prefixes only: a password label can start inside another value.
fn labels(s: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut end = 0;
    LABEL.captures_iter(s).filter_map(move |c| {
        let link = c.get(2)?.as_str();
        let start = c.get(0)?.end();
        if start < end {
            return None;
        }
        let tail = &s[start..];
        // Stop at the first delimiter, even in a dense list of /key=a, fields.
        let field = link.contains('=') && s[..c.get(1)?.start()].ends_with('/');
        let mut word = tail
            .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'') || field && c == ',')
            .next()?;
        if tail[word.len()..].starts_with(['"', '\'']) {
            word = word.trim_end_matches('\\');
        }
        if word.is_empty() || !credential(word, link) {
            return None;
        }
        end = start + word.len();
        Some(start..end)
    })
}
// An escaped opening quote in raw JSON must pair with an escaped closing
// quote, not the end of the surrounding JSON string.
fn quoted_path<'a>(before: &str, tail: &'a str) -> Option<&'a str> {
    let quote = before.chars().next_back()?;
    if !matches!(quote, '"' | '\'') {
        return None;
    }
    let path = tail.split_once(quote)?.0;
    if path.contains(['\r', '\n']) {
        return None;
    }
    if before.strip_suffix(quote)?.ends_with('\\') {
        path.strip_suffix('\\')
    } else {
        Some(path)
    }
}
fn paths(s: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut end = 0;
    PATH.find_iter(s).filter_map(move |m| {
        let root = m.as_str();
        let drive = root.len() == 3 && root.as_bytes()[1] == b':';
        let windows = drive || root.starts_with('\\');
        // A Unix match includes the delimiter before /dir/. Leave it visible.
        let start = if windows || root == "~/" {
            m.start()
        } else {
            m.start() + root.strip_suffix('/')?.rfind('/')?
        };
        let before = &s[..start];
        if start < end || drive && before.ends_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        let tail = &s[start..];
        // Only inspect the route itself. A neighbouring path gets its own match.
        if tail.starts_with("/api/") || tail.starts_with("/v") {
            let route = tail
                .split(|c: char| c.is_whitespace() || "\"',;()[]".contains(c))
                .next()?;
            if api_path(route) {
                return None;
            }
        }
        let part = windows
            .then(|| quoted_path(before, tail))
            .flatten()
            .unwrap_or_else(|| {
                tail.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
                    .next()
                    .unwrap_or_default()
            });
        // Advance past the entire match even if trimming leaves only escapes.
        end = start + part.len();
        let path = part.trim_end_matches([')', ']', ',', ';', '\\']);
        let masked = if drive {
            path.len().max(root.len())
        } else {
            path.len()
        };
        Some(start..start + masked)
    })
}
// A padded Base64 value in a URL can span several path components. Keep
// the scheme, authority and ordinary route names outside the mask.
fn urls(s: &str, spans: &mut Vec<Range<usize>>) {
    for m in URL.find_iter(s) {
        let url = m.as_str();
        if url.contains(['?', '@']) {
            spans.push(m.range());
        } else if let Some(path) = url.splitn(4, '/').nth(3).filter(|p| p.contains('=')) {
            let mut start = m.end() - path.len();
            let mut offset = start;
            for part in path.split('/') {
                let end = offset + part.len();
                if let Some((value, rest)) = part.split_once('=') {
                    let padded = offset + value.len() + 1 + usize::from(rest.starts_with('='));
                    if random_run(&s[start..padded]) {
                        spans.push(start..padded);
                    }
                    start = end + 1;
                } else if part.len() < 8 || !capitals(part) {
                    start = end + 1;
                }
                offset = end + 1;
            }
        }
    }
}
fn shown(s: &str) -> String {
    // Every rule sees the original text. Exceptions suppress only their own range.
    let mut spans = Vec::new();
    for rule in [&HEADER, &EMAIL, &KEY] {
        spans.extend(rule.find_iter(s).map(|m| m.range()));
    }
    urls(s, &mut spans);
    spans.extend(BASIC.captures_iter(s).filter_map(|c| {
        let m = c.get(1)?;
        basic(m.as_str()).then(|| m.range())
    }));
    spans.extend(BEARER.find_iter(s).map(|m| {
        if let Some(i) = m.as_str().find(['"', '\'']) {
            let value = m.as_str().trim_end_matches('\\');
            return m.start() + i + 1..m.start() + value.len();
        }
        m.range()
    }));
    for m in LONG.find_iter(s).filter(|m| long_secret(m.as_str())) {
        spans.push(m.range());
    }
    if s.contains('/') {
        for m in RUN.find_iter(s).filter(|m| random_run(m.as_str())) {
            spans.push(m.range());
        }
    }
    spans.extend(paths(s));
    spans.extend(labels(s));
    spans.sort_unstable_by_key(|r| r.start);
    let mut out = String::new();
    let mut end = 0;
    for r in spans.into_iter().filter(|r| !r.is_empty()) {
        if r.start > end || out.is_empty() {
            out.push_str(&s[end..r.start]);
            out.push_str(HIDDEN);
        }
        end = end.max(r.end);
    }
    out.push_str(&s[end..]);
    out
}
fn tag(s: &str) -> bool {
    s.split('<')
        .skip(1)
        .any(|t| t.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c)))
}

pub(super) fn safe(s: &str) -> String {
    clean(s, 300)
}
/// Drop the word a cut fell in. Its remains may be the start of a secret that
/// no pattern recognizes any more.
pub(super) fn whole_words(cut: &str) -> &str {
    cut.char_indices()
        .rfind(|(_, c)| !c.is_ascii_graphic() || matches!(c, '"' | '\''))
        .map_or(HIDDEN, |(i, c)| &cut[..i + c.len_utf8()])
}
pub(super) fn clean(s: &str, max: usize) -> String {
    let cut = super::wire::prefix(s);
    let s = if cut.len() < s.len() {
        whole_words(cut)
    } else {
        cut
    }
    .trim();
    if s.contains('\0') || tag(s) || s.contains("&#") {
        return "Upstream request failed".into();
    }
    clip(&shown(s).replace(['\r', '\n'], " "), max)
}
