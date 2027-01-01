use super::{Context, controls, fields, invalid, network, safe};
use crate::failure;
use moepie_core::providers::{
    self, ProviderError, ProviderFile, ProviderSet, ProviderSettings as Provider, ProviderStore,
};
use std::io;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/provider_preview.rs"]
mod preview;

pub(super) fn presets() -> String {
    let mut out = String::from("ID\tNAME\tREGIONS\n");
    for p in &providers::presets().presets {
        let regions = p
            .regions
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let help = if p.id == "google-vertex" {
            "moepie provider add google-vertex project=<project>"
        } else {
            &regions
        };
        out.push_str(&format!("{}\t{}\t{help}\n", p.id, p.name));
    }
    out
}
fn mask(p: &Provider) -> &'static str {
    if p.keys.is_empty() {
        "-"
    } else {
        "••••"
    }
}
pub(super) fn redact(p: &Provider, mut text: String) -> String {
    for key in &p.keys {
        text = text.replace(key.secret(), "••••");
    }
    for field in ["balanceToken", "accessKeyID", "secretAccessKey"] {
        if let Some(value) = fields::get(&p.accounts, field)
            && let Some(secret) = value.as_str().filter(|s| !s.is_empty())
        {
            text = text.replace(secret, "••••");
        }
    }
    text
}
fn credentials(p: &Provider) -> String {
    if !p.enabled {
        return format!("switched off · moepie provider on {}", p.id);
    }
    if !p.is_vertex() {
        return mask(p).into();
    }
    match p.vertex() {
        Ok(Some(v)) if !v.impersonate.is_empty() => {
            format!("Google credentials as {}", safe(&v.impersonate))
        }
        Ok(Some(_)) => "Google credentials".into(),
        _ => "needs a project".into(),
    }
}
pub(super) fn list(ctx: &Context<'_>) -> io::Result<String> {
    let mut text = String::from("ID\tNAME\tSTATE\tKEY\tMODELS\n");
    for p in &ctx.providers()?.providers {
        let state = if p.enabled { "on" } else { "off" };
        text.push_str(&redact(
            p,
            format!(
                "{}\t{}\t{state}\t{}\t{}\n",
                p.id,
                safe(&p.name),
                credentials(p),
                p.models.len()
            ),
        ));
    }
    Ok(text)
}
pub(super) fn show(p: &Provider) -> String {
    let mut out = format!("{} ({})\nKey\t{}\n", safe(&p.name), p.id, credentials(p));
    if let Ok(Some(v)) = p.vertex() {
        let method = if v.credentials.is_empty() {
            "gcloud's Application Default Credentials"
        } else {
            "credentials file"
        };
        out.push_str(&format!(
            "project {}\nlocation {}\nsigns with {method}\n",
            safe(&v.project),
            safe(&v.location)
        ));
    } else if p.is_vertex() {
        out.push_str(&format!(
            "project not set · moepie provider set {} project=<project>\n",
            p.id
        ));
    }
    for (name, base) in [
        ("Chat", &p.endpoints.chat),
        ("Responses", &p.endpoints.responses),
        ("Anthropic", &p.endpoints.anthropic),
        ("Gemini", &p.endpoints.gemini),
        ("Decide", &p.decide),
    ] {
        if let Some(url) = base.as_deref().and_then(|s| url::Url::parse(s).ok()) {
            out.push_str(&format!("{name}\t{}\n", url.origin().ascii_serialization()));
        }
    }
    out.push_str(&format!("Models\t{}\n", safe(&p.models.join(", "))));
    redact(p, out)
}
pub(super) fn details(ctx: &Context<'_>, p: &Provider) -> io::Result<String> {
    let mut out = show(p);
    let frame = ctx.frame()?;
    if let Some(list) = frame.generation.catalog.listing(&p.id) {
        let d = moepie_core::catalog::Discovery::read(p).map_err(|_| invalid())?;
        let why = if d.best_in_family {
            "best in family"
        } else {
            "not picked"
        };
        let exposed = list
            .exposed
            .iter()
            .map(|m| &m.model.id)
            .collect::<std::collections::HashSet<_>>();
        let mut hidden = false;
        for entry in &list.available {
            let id = &entry.model.id;
            if exposed.contains(id) {
                out.push_str(&format!("  ✓ {}\n", safe(id)));
            } else {
                hidden = true;
                out.push_str(&format!("  {} · {why}\n", safe(id)));
            }
        }
        if hidden {
            out.push_str(&format!("moepie provider models {} +<model>\n", p.id));
        }
    }
    Ok(redact(p, out))
}
fn changed(ctx: &Context<'_>, old: &Provider, p: &Provider, args: &[String]) -> io::Result<String> {
    let inputs =
        moepie_core::gateway_settings::Inputs::read(ctx.root, ctx.now).map_err(|_| invalid())?;
    let source = moepie_core::catalog::edit::ModelSource {
        live: inputs.listings.get(&p.id),
        metadata: &inputs.sources.metadata,
        now: ctx.now,
    };
    let exposed = |row| {
        source
            .exposed(row, &inputs.settings.preferences)
            .map_err(|_| invalid())
    };
    let before = exposed(old)?;
    let after = exposed(p)?;
    let removed = before
        .iter()
        .filter(|m| !after.contains(*m))
        .map(|s| safe(s))
        .collect::<Vec<_>>();
    let replace = !p.models.is_empty() && !args.first().is_some_and(|s| s.starts_with(['+', '-']));
    let action = if replace { "replaced" } else { "changed" };
    let mut info = format!(
        "exposed models {action}: {} → {}\n",
        before.len(),
        after.len()
    );
    if !removed.is_empty() {
        info.push_str(&format!("- {}\n", removed.join(", ")));
    }
    if replace && !removed.is_empty() {
        info.push_str(&format!("moepie provider models {} +<model>\n", p.id));
    }
    Ok(info)
}
pub(super) fn lookup<'a>(set: &'a ProviderSet, id: &str) -> io::Result<&'a Provider> {
    set.get(id)
        .or_else(|| {
            set.providers
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(id) || p.name.eq_ignore_ascii_case(id))
        })
        .ok_or_else(|| failure(1, "Provider not found"))
}
pub(super) fn file(ctx: &Context<'_>) -> io::Result<ProviderFile> {
    ProviderFile::open(&ctx.root.join("v2/providers.json")).map_err(error)
}
pub(super) fn error(e: ProviderError) -> io::Error {
    match e {
        ProviderError::Field { problem, .. } => error(*problem),
        other => io::Error::other(other),
    }
}
pub(super) fn save(ctx: &Context<'_>, p: Provider, old: Option<&Provider>) -> io::Result<()> {
    let store = file(ctx)?;
    if let Some(previous) = old {
        store
            .update(&previous.id, &previous.revision(), |row| {
                *row = p;
                Ok(())
            })
            .map_err(error)?;
    } else {
        store.insert(p).map_err(error)?;
    }
    Ok(())
}
pub(super) fn added(p: &Provider) -> String {
    redact(p, format!("✓ added {} ({})\n", safe(&p.name), p.id))
}
fn add(
    ctx: &Context<'_>,
    set: &ProviderSet,
    name: &str,
    mut args: &[String],
) -> io::Result<String> {
    let id = name.to_ascii_lowercase();
    let mut p = if providers::presets().get(&id).is_some() {
        let mut p = Provider::from_preset(&id, None).map_err(error)?;
        if let Some((val, tail)) = args.split_first().filter(|(v, _)| !v.contains('=')) {
            fields::key(&mut p, val)?;
            args = tail;
        }
        p
    } else {
        let mut p = Provider::new("");
        p.name = name.into();
        p
    };
    let icon = fields::apply(&mut p, args)?;
    set.prepare_add(&mut p).map_err(error)?;
    if let Some(value) = icon {
        p.select_icon(&ctx.root.join("v2"), value).map_err(error)?;
    }
    let mut msg = added(&p);
    let id = p.id.clone();
    save(ctx, p, None)?;
    msg.push_str(&announce(ctx, &id));
    Ok(msg)
}
pub(super) fn announce(ctx: &Context<'_>, id: &str) -> String {
    match ctx.providers().ok().and_then(|set| set.get(id).cloned()) {
        Some(p) => {
            let mut text = network::announce(ctx, &p);
            if !moepie_core::catalog::Schedule::initial_only(&p)
                && let Ok(frame) = ctx.frame()
            {
                let n = frame
                    .generation
                    .catalog
                    .listing(id)
                    .map_or(0, |l| l.exposed.len());
                if n == 0 {
                    text.push_str(&format!(
                        "! no models exposed yet · moepie provider models {id} <ids…>\n"
                    ));
                } else {
                    text.push_str(&format!("  {n} models in the catalog · moepie models\n"));
                }
            }
            redact(&p, text)
        }
        None => "! Provider changed after saving\n".into(),
    }
}
fn picks(
    catalog: &moepie_core::catalog::Snapshot,
    p: &mut Provider,
    args: &[String],
) -> io::Result<()> {
    let mode = if args.len() == 1 {
        args[0].as_str()
    } else {
        ""
    };
    let edit = |s: &String| s.len() > 1 && s.starts_with(['+', '-']);
    if matches!(mode, "all" | "-" | "none" | "best") {
        p.models.clear();
    } else if !args.iter().any(edit) {
        p.models = args.to_vec();
    } else {
        if !args.iter().all(edit) {
            return Err(invalid());
        }
        if let Some(list) = catalog.listing(&p.id) {
            for row in &list.exposed {
                if !p.models.contains(&row.model.id) {
                    p.models.push(row.model.id.clone());
                }
            }
        }
        let prefix = format!("{}/", p.id);
        for word in args {
            let id = word[1..].strip_prefix(&prefix).unwrap_or(&word[1..]);
            if word.starts_with('+') {
                if !p.models.iter().any(|s| s == id) {
                    p.models.push(id.into());
                }
            } else {
                let n = p.models.iter().position(|s| s == id).ok_or_else(invalid)?;
                p.models.remove(n);
            }
        }
        if p.models.is_empty() {
            return Err(failure(
                1,
                "Use provider models ID none to remove the last model",
            ));
        }
    }
    fields::put(&mut p.discovery, "noModels", (mode == "none").into())?;
    fields::put(&mut p.discovery, "bestInFamily", (mode == "best").into())
}
fn fallback(ctx: &Context<'_>, p: &mut Provider, args: &[String]) -> io::Result<String> {
    if !args.is_empty() {
        let targets = if args == ["none"] { &[][..] } else { args };
        let f = ctx.frame()?;
        for t in targets {
            let groups = &f.generation.groups;
            if groups.find(t).is_none() && groups.route(t).is_none() {
                return Err(failure(1, "Unknown model or group"));
            }
        }
        fields::put(&mut p.routing, "fallback", serde_json::json!(targets))?;
    }
    let ids: Vec<String> = serde_json::from_value(
        fields::get(&p.routing, "fallback").unwrap_or_else(|| serde_json::json!([])),
    )
    .map_err(|_| invalid())?;
    if ids.is_empty() {
        Ok(format!("{} has no fallback\n", safe(&p.name)))
    } else {
        Ok(format!(
            "✓ {} falls back to {}\n",
            safe(&p.name),
            safe(&ids.join(" → "))
        ))
    }
}

fn validate_command(verb: &str, rest: &[String]) -> io::Result<()> {
    if verb == "set"
        && rest.iter().skip(1).any(|s| {
            s.split_once('=')
                .is_some_and(|(k, _)| k.eq_ignore_ascii_case("id"))
        })
    {
        return Err(failure(
            1,
            "This version cannot rename a provider ID yet. Add a new provider, then remove the old one.",
        ));
    }
    if matches!(
        verb,
        "pool" | "account-weight" | "account-weights" | "account-cap" | "account-caps"
    ) {
        return Err(super::pool::subscription());
    }
    Ok(())
}

pub(super) fn run(ctx: &Context<'_>, words: &[String]) -> io::Result<String> {
    let (verb, rest) = words.split_first().ok_or_else(invalid)?;
    validate_command(verb, rest)?;
    let set = ctx.providers()?;
    if verb == "test" {
        return network::test(ctx, &set, rest);
    }
    let Some((id, args)) = rest.split_first() else {
        return details(ctx, lookup(&set, verb)?);
    };
    if verb == "add" {
        return add(ctx, &set, id, args);
    }
    let old = lookup(&set, id)?;
    let mut p = old.clone();
    let verb = verb.as_str();
    let msg = match (verb, args) {
        ("rm" | "remove" | "delete", []) => {
            file(ctx)?.delete(&p.id, &p.revision()).map_err(error)?;
            moepie_core::catalog::LiveCache::new(&ctx.root.join("v2"), &p.id)
                .discard()
                .map_err(|_| {
                    failure(
                        1,
                        "Provider removed, but its model cache could not be cleared",
                    )
                })?;
            return Ok(redact(&p, format!("✓ removed {}\n", safe(&p.name))));
        }
        ("models" | "refresh" | "fetch", []) => return network::refresh(ctx, old),
        ("models", _) => {
            let frame = ctx.frame()?;
            let catalog = &frame.generation.catalog;
            picks(catalog, &mut p, args)?;
            catalog.save_picks(old, &mut p).map_err(error)?;
            changed(ctx, old, &p, args)? + &show(&p)
        }
        ("fallback", _) => fallback(ctx, &mut p, args)?,
        ("set", [_, ..]) => {
            let icon = fields::apply(&mut p, args)?;
            if args.iter().any(|s| {
                s.split_once('=')
                    .is_some_and(|(k, _)| k.eq_ignore_ascii_case("models"))
            }) {
                p.discovery.remove("noModels");
                p.discovery.remove("bestInFamily");
                ctx.frame()?
                    .generation
                    .catalog
                    .save_picks(old, &mut p)
                    .map_err(error)?;
            }
            if let Some(value) = icon {
                p.select_icon(&ctx.root.join("v2"), value).map_err(error)?;
            }
            let mut msg = format!("✓ saved {} ({})\n", safe(&p.name), p.id);
            if p.models != old.models {
                msg.push_str(&changed(ctx, old, &p, &[])?);
            }
            msg
        }
        ("key", [value]) => {
            fields::key(&mut p, value)?;
            format!("✓ {} key {}\n", safe(&p.name), mask(&p))
        }
        ("icon", [icon]) if p.preset.is_none() && !p.account_only => {
            p.select_icon(
                &ctx.root.join("v2"),
                if icon.is_empty() { "generic" } else { icon },
            )
            .map_err(error)?;
            format!("✓ {} icon updated\n", safe(&p.name))
        }
        ("on" | "off", []) => {
            p.enabled = verb == "on";
            format!("✓ {} is switched {verb}\n", safe(&p.name))
        }
        ("listed", [value]) if matches!(value.as_str(), "yes" | "no") => {
            fields::put(&mut p.discovery, "unlisted", (value == "no").into())?;
            format!("✓ {} listed {value}\n", safe(&p.name))
        }
        ("account-model" | "account-models" | "account-concurrency" | "account-limit", _) => {
            super::pool::run(&mut p, verb, args)?
        }
        _ => controls::run(ctx, &mut p, verb, args)?,
    };
    let msg = redact(old, redact(&p, msg));
    if p.revision() != old.revision() {
        save(ctx, p, Some(old))?;
    }
    Ok(msg)
}
