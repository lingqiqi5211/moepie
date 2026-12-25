//! Reduce HTML and markup errors to a short, safe explanation.
use super::body::{clip, safe};
use regex_lite::Regex;
use std::sync::LazyLock;

static PAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^<(!doctype\s+html|html[\s>]|head[\s>]|body[\s>]|title[\s>]|meta[\s>])")
        .unwrap()
});
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<script[^>]*>.*?</script\s*>|<style[^>]*>.*?</style\s*>|<!--.*?-->|<\?.*?\?>|<!doctype[^>]*>").unwrap()
});
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#(?:[xX][0-9a-fA-F]+|[0-9]+)|[a-zA-Z]+);").unwrap());

fn decode(entity: &str) -> Option<char> {
    Some(match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let digits = entity.strip_prefix('#')?;
            let n = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                digits.parse().ok()?
            };
            char::from_u32(n)?
        }
    })
}
fn visible(s: &str) -> String {
    let shown = HIDDEN.replace_all(s, " ");
    let text = TAG.replace_all(&shown, " ");
    let decoded = ENTITY.replace_all(&text, |m: &regex_lite::Captures<'_>| {
        decode(&m[1]).map_or_else(|| m[0].to_string(), |c| c.to_string())
    });
    safe(&decoded.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(super) fn markup(s: &str, blocked: bool) -> Option<String> {
    let s = s.trim().trim_start_matches('\u{feff}');
    if !s.starts_with('<') {
        return None;
    }
    if !PAGE.is_match(s) {
        return (!blocked).then(|| visible(s));
    }
    let line = TITLE
        .captures(s)
        .map(|m| visible(&m[1]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| visible(s));
    let mut note = String::from("a web page, not an API reply");
    if !line.is_empty() {
        note += &format!(": “{}”", clip(&line, 120));
    }
    Some(note)
}
