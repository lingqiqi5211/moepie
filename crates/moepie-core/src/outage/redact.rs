//! Redact upstream text before clipping it. A cutoff must not expose the
//! beginning of a credential or the local part of an email address.
use super::body::clip;
use regex::{Captures, Regex};
use std::sync::LazyLock;

static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
    super::words::compile(concat!(
 r#"(?i)\b(?:x-[a-z0-9-]+|[a-z0-9]+-(?:type|length|encoding|language|agent|control|id|token|key|secret|policy|version|signature|location|authorization|request-id|request-key)|sec-[a-z0-9-]+|accept-[a-z0-9-]+|host|origin|referer|accept|headers?|authorization|cookie|connection|forwarded|trailer|via|proxy-authorization)["']*\s*[:=](?u-i:[^\r\n])*"#,
 r#"|(?P<field>\b(?:unrecognized|unexpected|unknown) key:\s*["'][a-z_]{1,32}["'])"#,
 r#"|(?P<label>(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|password|secret|token|key)[\s"']*[:=]\s*["']?)(?:bearer\s+)?(?u-i:[^[:space:]"'&,}])+"#,
 r#"|\b(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|token|key)\s+(?:is\s+)?bearer\s+(?u-i:[^[:space:]])+"#,
 r#"|(?P<noun>\b(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|secret|password|token|key)\s+(?:is\s+)?)(?P<word>[a-z0-9_.-]{6,})"#,
 r#"|\bbearer\s+(?u-i:[^[:space:]])+|\b(?:sk-|gh[pousr]_|github_pat_|AIza|eyJ)[a-z0-9_.-]+"#,
 r#"|https?://(?u-i:[^[:space:]"'])*[?@](?u-i:[^[:space:]"'])*|[a-z0-9_.%+-]+@[a-z0-9.-]+|(?P<run>[a-z0-9_+=-]{40,})"#,
 r#"|(?:^|(?u-i:[^a-zA-Z]))[a-z]:[\\/](?u-i:[^\r\n"'])*|\\\\(?u-i:[^\r\n"'])*|(?P<path>(?:^|[\s"'(=:])(?:~/|/(?u-i:[^/[:space:]])+/)(?u-i:[^[:space:]"'])*)"#,
)).unwrap()
});
/// Words and metric names carry no digits. Generated credentials do, or are long.
fn opaque(s: &str, long: usize) -> bool {
    s.len() >= long || s.contains(|c: char| c.is_ascii_digit())
}
fn api_path(s: &str) -> bool {
    let s = s.trim_start_matches([' ', '\t', '\n', '\r', '"', '\'', '(', ':', '=']);
    let version = |v: &str| v.starts_with(|c: char| c.is_ascii_digit());
    (s.starts_with("/api/") || s.strip_prefix("/v").is_some_and(version))
        && !s.contains(['?', '=', '@', '%'])
        && !s
            .split('/')
            .any(|p| PRIVATE.is_match(p) || p.len() >= 20 && opaque(p, 40) && !p.contains('.'))
}
fn shown(s: &str) -> String {
    PRIVATE.replace_all(s, mask).into_owned()
}
fn tag(s: &str) -> bool {
    s.split('<')
        .skip(1)
        .any(|t| t.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c)))
}
fn mask(m: &Captures<'_>) -> String {
    const HIDDEN: &str = "[redacted]";
    let raw = &m[0];
    if m.name("field").is_some() {
        return raw.into();
    }
    if let Some(label) = m.name("label") {
        return format!("{}{HIDDEN}", label.as_str());
    }
    if let (Some(noun), Some(word)) = (m.name("noun"), m.name("word")) {
        if !opaque(word.as_str(), 20) {
            return format!("{}{}", noun.as_str(), shown(word.as_str()));
        }
        return format!("{}{HIDDEN}", noun.as_str());
    }
    if let Some(run) = m.name("run")
        && !opaque(run.as_str(), 100)
        && !run.as_str().contains(|c: char| c.is_ascii_uppercase())
    {
        return raw.into();
    }
    if m.name("path").is_some_and(|p| api_path(p.as_str())) {
        return raw.into();
    }
    if raw.starts_with(char::is_whitespace) {
        format!(" {HIDDEN}")
    } else {
        HIDDEN.into()
    }
}

pub(super) fn safe(s: &str) -> String {
    clean(s, 300)
}
pub(super) fn clean(s: &str, max: usize) -> String {
    let s = super::wire::prefix(s).trim();
    if s.contains('\0') || tag(s) || s.contains("&#") {
        return "Upstream request failed".into();
    }
    clip(&shown(s).replace(['\r', '\n'], " "), max)
}
