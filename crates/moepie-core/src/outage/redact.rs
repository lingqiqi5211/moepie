//! Redact upstream text before clipping it. A cutoff must not expose the
//! beginning of a credential or the local part of an email address.
use super::body::clip;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use regex::{Captures, Regex};
use std::sync::LazyLock;

static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
    super::words::compile(concat!(
 r#"(?i)\b(?:x-[a-z0-9-]+|[a-z0-9]+-(?:type|length|encoding|language|agent|control|id|token|key|secret|policy|version|signature|location|authorization|request-id|request-key)|sec-[a-z0-9-]+|accept-[a-z0-9-]+|host|origin|referer|accept|headers?|authorization|cookie|connection|forwarded|trailer|via|proxy-authorization)["']*\s*[:=](?u-i:[^\r\n])*"#,
 r#"|(?P<field>\b(?:unrecognized|unexpected|unknown) key:\s*["'][a-z_]{1,32}["'])"#,
 r#"|(?P<label>(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|password|secret|token|key)[\s\\"']*[:=]\s*(?:\\*["'])?)(?:bearer\s+)?(?u-i:[^[:space:]"'&,}])+"#,
 r#"|\b(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|token|key)\s+(?:is\s+)?bearer\s+(?u-i:[^[:space:]])+"#,
 r#"|(?P<noun>\b(?:(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|secret|password|token|key)\s+(?:is\s+)?|(?P<basic>basic\s+))(?:\\*["'])?)(?P<word>(?:[!#-&(-9;-\[\]-~]|:[!#-&(-.0-\[\]-~]){2,})"#,
 r#"|\bbearer\s+(?u-i:[^[:space:]])+|\b(?:sk-|gh[pousr]_|github_pat_|AIza|eyJ)[a-z0-9_.-]+"#,
 r#"|https?://(?u-i:[^[:space:]"'])*[?@](?u-i:[^[:space:]"'])*|[a-z0-9_.%+-]+@[a-z0-9.-]+|(?P<run>[a-z0-9_+=-]{40,})"#,
 r#"|(?:^|(?u-i:[^a-zA-Z]))[a-z]:[\\/](?u-i:[^\r\n"'])*|\\\\(?u-i:[^\r\n"'])*|(?P<path>(?:^|[\s"'(=:])(?:~/|/(?u-i:[^/[:space:]])+/)(?u-i:[^[:space:]"'])*)"#,
)).unwrap()
});
// Inspect intact tokens before PRIVATE can mask a suffix as an email or a
// long run. A replacement marker must never join unrelated words together.
static SLASHED: LazyLock<Regex> = LazyLock::new(|| {
    super::words::compile(r#"(?i)https?://(?u-i:[^[:space:]"'])*|(?P<token>[a-z0-9_+/-]{38,}={0,2})(?:[a-z0-9_.%+-]*@[a-z0-9.-]+)?"#).unwrap()
});
fn has(s: &str, kind: fn(&char) -> bool) -> bool {
    s.chars().any(|c| kind(&c))
}
fn encoded(token: &str) -> bool {
    // A slash is a base64 character too. Look across short segments, but
    // leave ordinary paths made of lower case or title case words readable.
    // Up to two trailing padding bytes count towards the threshold. An
    // assignment before the token belongs to the diagnostic, not the value.
    token.len() >= 40
        && token.split('/').any(|s| {
            has(s, char::is_ascii_lowercase)
                && (s.chars().skip(1).any(|c| c.is_ascii_uppercase())
                    || has(s, char::is_ascii_uppercase) && has(s, char::is_ascii_digit))
        })
}
/// After a word such as "password", mixed case or a symbol inside the next
/// word gives a credential away. A first capital or a full stop does not.
fn credential(word: &str, basic: bool) -> bool {
    let inner = word.trim_end_matches(|c: char| c.is_ascii_punctuation());
    if basic
        && (word.chars().skip(1).any(|c| c.is_ascii_uppercase())
            || word.contains('/')
            || STANDARD_NO_PAD
                .decode(word)
                .is_ok_and(|bytes| bytes.contains(&b':')))
    {
        return true;
    }
    opaque(word, 20)
        || inner.contains(':')
        || word.contains(['+', '='])
        || inner.chars().skip(1).any(|c| c.is_ascii_uppercase())
            && has(inner, char::is_ascii_lowercase)
        || inner.contains(['$', '!', '#', '%', '^', '&', '*', '~', ')', ']', '}'])
}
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
    let s = SLASHED.replace_all(s, |m: &Captures<'_>| {
        if m.name("token")
            .is_some_and(|t| encoded(t.as_str()) && !api_path(t.as_str()))
        {
            HIDDEN.to_owned()
        } else {
            m[0].to_owned()
        }
    });
    PRIVATE.replace_all(&s, mask).into_owned()
}
fn tag(s: &str) -> bool {
    s.split('<')
        .skip(1)
        .any(|t| t.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c)))
}
const HIDDEN: &str = "[redacted]";
fn mask(m: &Captures<'_>) -> String {
    let raw = &m[0];
    if m.name("field").is_some() {
        return raw.into();
    }
    if let Some(label) = m.name("label") {
        let escapes = &raw[raw.trim_end_matches('\\').len()..];
        return format!("{}{HIDDEN}{escapes}", label.as_str());
    }
    if let (Some(noun), Some(word)) = (m.name("noun"), m.name("word")) {
        if !credential(word.as_str(), m.name("basic").is_some()) {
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
