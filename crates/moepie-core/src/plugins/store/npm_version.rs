//! npm update precedence follows 0.1.17's update.Newer. Bun releases and Git
//! revisions have separate rules. Never order a failed parse below a version.
use std::cmp::Ordering;

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Identifier<'a> {
    Number(u64),
    Text(&'a str),
}

fn identifier(part: &str) -> Identifier<'_> {
    match part.parse() {
        Ok(n) => Identifier::Number(n),
        Err(_) => Identifier::Text(part),
    }
}

fn identifiers(s: &str) -> bool {
    s.split('.').all(|part| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn parse(s: &str) -> Option<([i64; 3], Option<&str>)> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let s = match s.split_once('+') {
        Some((base, build)) if identifiers(build) => base,
        Some(_) => return None,
        None => s,
    };
    let (core, pre) = match s.split_once('-') {
        Some((core, pre)) if identifiers(pre) => (core, Some(pre)),
        Some(_) => return None,
        None => (s, None),
    };
    let mut parts = core.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        *n = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some((numbers, pre))
}

// Recognize legacy installed labels for comparison only. A registry result
// or a saved Waiting is passed verbatim to `bun add name@version`.
pub(super) fn candidate(s: &str) -> bool {
    s == s.trim() && !s.starts_with('v') && parse(s).is_some()
}

pub(super) fn newer(a: &str, b: &str) -> bool {
    let (Some((x, left)), Some((y, right))) = (parse(a), parse(b)) else {
        return false;
    };
    match x.cmp(&y) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (left, right) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => a
                .split('.')
                .map(identifier)
                .cmp(b.split('.').map(identifier))
                .is_gt(),
            _ => false,
        },
    }
}
