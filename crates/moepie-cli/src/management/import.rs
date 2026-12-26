use super::{Context, providers, safe};
use crate::{failure, output};
use std::io::{self, IsTerminal};

pub(super) fn prompt() -> io::Result<String> {
    if !io::stdin().is_terminal() {
        return Err(failure(
            1,
            "not a terminal: add -y to import without asking",
        ));
    }
    output("Add it? [y/N] ")?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}

pub(super) fn run(
    ctx: &Context<'_>,
    link: &str,
    yes: bool,
    ask: impl FnOnce() -> io::Result<String>,
) -> io::Result<String> {
    let set = ctx.providers()?;
    let p = set
        .parse_import(link)
        .map_err(|_| failure(1, "Invalid provider import link"))?;
    let old = set.get(&p.id);
    let mut preview = providers::show(&p);
    if let Some(previous) = old {
        preview.push_str(&format!(
            "! replaces your {} including its credentials and settings\n",
            providers::redact(previous, safe(&previous.name))
        ));
    }
    output(preview)?;
    if !yes && !matches!(ask()?.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Err(failure(1, "nothing added"));
    }
    let mut text = providers::added(&p);
    if p.keys.is_empty() && !p.ready(ctx.now) {
        text.push_str(&format!(
            "! the link has no key · moepie provider key {} <key>\n",
            p.id
        ));
    }
    let id = p.id.clone();
    providers::save(ctx, p, old)?;
    text.push_str(&providers::announce(ctx, &id));
    Ok(text)
}
