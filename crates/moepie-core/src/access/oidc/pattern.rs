//! Translate the claim globs accepted by Go path.Match. Separators are
//! special to * and ? but can be consumed by an explicit character class.
use regex::Regex;
use std::{iter::Peekable, str::Chars};

type Input<'a> = Peekable<Chars<'a>>;
fn literal(out: &mut String, ch: char) {
    out.push_str(&format!("\\x{{{:x}}}", ch as u32));
}
fn member(it: &mut Input<'_>) -> Option<char> {
    match it.next()? {
        '\\' => it.next(),
        ']' | '-' => None,
        c => Some(c),
    }
}
fn class(it: &mut Input<'_>, out: &mut String) -> Option<()> {
    out.push('[');
    if it.next_if_eq(&'^').is_some() {
        out.push('^');
    }
    loop {
        literal(out, member(it)?);
        if it.next_if_eq(&'-').is_some() {
            out.push('-');
            literal(out, member(it)?);
        }
        if it.next_if_eq(&']').is_some() {
            out.push(']');
            return Some(());
        }
    }
}
pub(super) fn compile(raw: &str) -> Option<Regex> {
    let mut it = raw.chars().peekable();
    let mut out = String::from(r"\A");
    while let Some(c) = it.next() {
        match c {
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '[' => class(&mut it, &mut out)?,
            '\\' => literal(&mut out, it.next()?),
            c => literal(&mut out, c),
        }
    }
    out.push_str(r"\z");
    Regex::new(&out).ok()
}
