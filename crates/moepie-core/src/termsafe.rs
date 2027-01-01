//! Keep outside text printable without interpreting terminal escape sequences.
use regex_lite::Regex;
use std::{
    borrow::Cow,
    fmt,
    io::{self, Write},
    sync::LazyLock,
};

/// Preserve the layout of a report, including its final newline.
pub fn text(s: &str) -> Cow<'_, str> {
    let drop = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    if !s.contains(drop) {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.chars().filter(|&c| !drop(c)).collect())
}

/// A field in a row. Preserve internal spacing in ordinary display names.
pub fn line(s: &str) -> String {
    if !s.contains(char::is_control) {
        return s.trim().to_owned();
    }
    text(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

// regex-lite folds ASCII only. Include long s and Kelvin sign where Go's
// case-insensitive expressions also accept them, including in credentials.
static SECRETS: LazyLock<[Regex; 6]> = LazyLock::new(|| {
    [
        r"(?i)\b((?:bearer|ba[sſ]ic)[ \t\n]+)[a-zA-Z0-9._~+/=ſK-]{8,}",
        r#"(?i)([?&](?:(?:api[_-]?)?[kK]ey|acce[sſ][sſ]_to[kK]en|refre[sſ]h_to[kK]en|(?:id_)?to[kK]en|auth|[sſ]ig(?:nature)?|code)=)[^& \t\n"'<>]+"#,
        r"\b(sk-(?:ant-|proj-)?)[A-Za-z0-9_-]{12,}",
        r"\b(AIza)[0-9A-Za-z_-]{20,}",
        r"\b(gh[opsur]_)[A-Za-z0-9]{20,}",
        r"\b(eyJ)[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
    ]
    .map(|pattern| Regex::new(pattern).expect("service log expression"))
});

const MAX_ENTRY: usize = 256 * 1024;

/// Service stderr can be a journal, a file or a closed pipe. Assemble the
/// entire entry before taking the lock. Logging must never fail the service.
pub fn diagnostic(message: fmt::Arguments<'_>) {
    let raw = format!("{message}\n");
    let mut entry = text(&raw);
    for re in SECRETS.iter() {
        if let Cow::Owned(masked) = re.replace_all(&entry, "${1}…") {
            entry = Cow::Owned(masked);
        }
    }
    // Redact first, even across the cut. Reserve enough space for the notice
    // using the full length as an upper bound on the digit count.
    if entry.len() > MAX_ENTRY {
        let notice = |n: usize| format!("… ({n} more bytes)\n");
        let end = entry.floor_char_boundary(MAX_ENTRY - notice(entry.len()).len());
        let tail = notice(entry.len() - end);
        entry.to_mut().truncate(end);
        entry.to_mut().push_str(&tail);
    }
    let _ = io::stderr().lock().write_all(entry.as_bytes());
}
