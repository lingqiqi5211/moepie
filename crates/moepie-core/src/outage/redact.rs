//! Redact upstream text before clipping it. A cutoff must not expose the
//! beginning of a credential or the local part of an email address.
use super::body::clip;
use regex_lite::{Captures, Regex};
use std::sync::LazyLock;

static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
 r#"(?i)\b(?:x-[a-z0-9-]+|[a-z0-9]+-(?:type|length|encoding|language|agent|control|id|token|key|secret|policy|version|signature|location|authorization|request-id|request-key)|sec-[a-z0-9-]+|accept-[a-z0-9-]+|host|origin|referer|accept|headers?|authorization|cookie|connection|forwarded|range|trailer|via|proxy-authorization)["']*\s*[:=][^\r\n]*"#,
 r#"|(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|password|secret|token|key)[\s"']*[:=]\s*["']?[^\s"'&,}]+|\bbearer\s+\S+"#,
 r#"|\b(?:sk-|gh[pousr]_|github_pat_|AIza|eyJ)[a-z0-9_.-]+|\b(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|secret|password|token|key)\s+(?:is\s+)?[a-z0-9_.-]{6,}"#,
 r#"|https?://[^\s"']*[?@][^\s"']*|[a-z0-9_.%+-]+@[a-z0-9.-]+|[a-z0-9_+=-]{40,}"#,
 r#"|(?:^|[^a-z])[a-z]:[\\/][^\r\n"']*|\\\\[^\r\n"']*|(?:^|[\s"'(=:])(?:~/|/[^/\s]+/)[^\s"']*"#,
)).unwrap()
});

pub(super) fn safe(s: &str) -> String {
    let s = super::wire::prefix(s).trim();
    if s.contains(['\0', '<']) || s.contains("&#") {
        return "Upstream request failed".into();
    }
    let clean = PRIVATE.replace_all(s, |m: &Captures<'_>| {
        let raw = &m[0];
        let tail = raw.trim_start_matches([' ', '\t', '\n', '\r', '"', '\'', '(', ':', '=']);
        if matches!(
            tail.trim_end_matches(['.', ',', ':', ')']),
            "/v1/responses"
                | "/v1/chat/completions"
                | "/v1/messages"
                | "/v1/models"
                | "/v1/completions"
                | "generate_content_requests_per_minute_per_project_per_base_model"
        ) {
            raw.to_string()
        } else if raw.starts_with(char::is_whitespace) {
            " [redacted]".into()
        } else {
            "[redacted]".into()
        }
    });
    clip(&clean.replace(['\r', '\n'], " "), 300)
}
