//! Model overrides are prepared against read-only snapshots. The gateway and
//! provider stores independently compare revisions under their writer locks.
use super::{Context, failure, invalid, providers, safe, tokens};
use moepie_core::{
    catalog::{
        Discovery, LiveCache, MetadataCache, Preferences,
        edit::{ModelSource, Offering, Reasoning, SpecChange},
    },
    fs_store,
    gateway_settings::{Document, GatewayFile},
    providers::ProviderSettings,
    usage::{Aliases, UsageNames},
};
use std::{collections::BTreeSet, io};

#[path = "model_prices.rs"]
mod prices;

const AGENT: &str = "Agent-specific model settings will be available with Agent integration (T4).";
fn problem(message: &'static str) -> io::Error {
    failure(1, message)
}
fn reset(rest: &[String]) -> bool {
    matches!(rest,[s] if matches!(s.as_str(),"--reset"|"-r"|"--default"|"default"|"reset"))
}
fn document(ctx: &Context<'_>) -> io::Result<Document> {
    let bad = || problem("Cannot read gateway settings");
    let bytes = fs_store::read(&GatewayFile::path(ctx.root))?.ok_or_else(bad)?;
    Document::parse(&bytes).map_err(|_| bad())
}
fn commit(ctx: &Context<'_>, doc: Document, revision: &str) -> io::Result<()> {
    commit_fields(ctx, doc, revision, &[])
}
fn saved_fields(fields: &[&str]) -> String {
    fields
        .iter()
        .copied()
        .filter(|&name| name != "context")
        .collect::<Vec<_>>()
        .join(", ")
}
fn mirror_error(fields: &[&str]) -> io::Error {
    let saved = saved_fields(fields);
    let saved = if saved.is_empty() {
        "gateway settings"
    } else {
        &saved
    };
    let pending = if fields.contains(&"context") {
        " The provider context was not saved."
    } else {
        ""
    };
    failure(
        1,
        format!("Saved {saved}. Could not publish the gateway port to settings.json.{pending}"),
    )
}
fn commit_fields(
    ctx: &Context<'_>,
    doc: Document,
    revision: &str,
    fields: &[&str],
) -> io::Result<()> {
    if revision == doc.revision() {
        return Ok(());
    }
    GatewayFile::open(ctx.root)
        .and_then(|store| store.replace(revision, doc.settings))
        .map_err(|e| match e {
            moepie_core::gateway_settings::Error::Discovery => mirror_error(fields),
            _ => problem("Cannot save gateway settings. Check for concurrent changes and retry."),
        })?;
    Ok(())
}
fn size(s: &str) -> io::Result<u32> {
    u32::try_from(tokens(s.trim())?)
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(invalid)
}
fn auto_size(s: &str) -> io::Result<u32> {
    if s.trim().eq_ignore_ascii_case("auto") {
        Ok(0)
    } else {
        size(s)
    }
}
fn spec(args: &[String]) -> io::Result<SpecChange> {
    let mut c = SpecChange::default();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let (flag, v) = match word.split_once('=') {
            Some(pair) => pair,
            None => (
                word.as_str(),
                words
                    .next()
                    .filter(|v| !v.starts_with('-'))
                    .ok_or_else(invalid)?
                    .as_str(),
            ),
        };
        match flag {
            "--context" | "--ctx" | "--window" => c.context = Some(auto_size(v)?),
            "--output" | "--max-output" => c.output = Some(auto_size(v)?),
            "--vision" | "--images" | "--multimodal" => {
                c.vision = Some(match v.trim().to_ascii_lowercase().as_str() {
                    "on" | "yes" | "true" | "1" => Some(true),
                    "off" | "no" | "false" | "0" => Some(false),
                    "auto" | "default" | "reset" => None,
                    _ => return Err(invalid()),
                })
            }
            "--reasoning" | "--efforts" | "--effort" | "--levels" => {
                c.reasoning = Some(match v.trim().to_ascii_lowercase().as_str() {
                    "off" | "no" | "false" => Reasoning::Off,
                    "auto" | "default" | "reset" => Reasoning::Automatic,
                    _ => Reasoning::Range(v.into()),
                })
            }
            _ => return Err(invalid()),
        }
    }
    Ok(c)
}
fn change(verb: &str, rest: &[String]) -> io::Result<SpecChange> {
    let mut c = SpecChange::default();
    match verb {
        "spec" | "specs-of" => return spec(rest),
        "efforts" | "effort" | "levels" => {
            c.reasoning = Some(if reset(rest) {
                Reasoning::Automatic
            } else if matches!(rest,[s] if s=="off"||s=="--off") {
                Reasoning::Off
            } else {
                Reasoning::Levels(rest.join(","))
            })
        }
        "context" | "ctx" | "output" | "max-output" if rest.len() == 1 => {
            let n = if reset(rest) { 0 } else { size(&rest[0])? };
            if matches!(verb, "context" | "ctx") {
                c.context = Some(n)
            } else {
                c.output = Some(n)
            }
        }
        _ => return Err(invalid()),
    }
    Ok(c)
}
fn offering(
    ctx: &Context<'_>,
    p: &ProviderSettings,
    m: &str,
    prefs: &Preferences,
) -> io::Result<Offering> {
    let dir = ctx.root.join("v2");
    let bad = |_| problem("Cannot load model metadata");
    let live = LiveCache::new(&dir, &p.id).load().map_err(bad)?;
    let sources = MetadataCache::new(&dir).load().map_err(bad)?;
    Offering::read(
        p,
        m,
        prefs,
        ModelSource {
            live: live.as_ref().map(|l| l.value.as_ref()),
            metadata: &sources.metadata,
            now: ctx.now,
        },
    )
    .map_err(problem)
}
fn describe(
    p: &ProviderSettings,
    m: &str,
    prefs: &Preferences,
    offered: &Offering,
) -> io::Result<String> {
    let key = format!("{}/{m}", p.id);
    if m == "*" {
        let d = Discovery::read(p).map_err(|_| invalid())?;
        return Ok(format!(
            "{key} · context {} · output {}\n",
            d.contexts.get(m).unwrap_or(&0),
            prefs.model_outputs.get(&key).unwrap_or(&0)
        ));
    }
    let Some(e) = &offered.entry else {
        return Ok(format!("{} · not currently listed\n", safe(&key)));
    };
    let levels = if e.reasonless {
        "off".into()
    } else if e.model.efforts.is_empty() {
        "auto".into()
    } else {
        e.model.efforts.join(",")
    };
    Ok(format!(
        "{} · {} · context {} · output {} · vision {} · reasoning {} · upstream {}\n",
        safe(&key),
        safe(&e.model.name),
        e.model.context,
        e.published_output(),
        if e.images { "on" } else { "off" },
        safe(&levels),
        safe(&e.upstream)
    ))
}
fn query_id(prefs: &Preferences, pid: &str, m: &str) -> String {
    let key = format!("{pid}/{m}");
    if let Some(own) = prefs.model_ids.get(&key) {
        return format!("{} · {pid} is asked for {}\n", safe(&key), safe(own));
    }
    if let Some((local, _)) = prefs
        .model_ids
        .iter()
        .find(|(k, v)| k.starts_with(&format!("{pid}/")) && v.as_str() == m)
    {
        return format!("{} · {pid} is asked for {}\n", safe(local), safe(m));
    }
    format!("{} · listed by its own id\n", safe(&key))
}
fn reset_missing(prefs: &mut Preferences, verb: &str, raw: &str) -> io::Result<Vec<&'static str>> {
    let (pid, model) = raw.split_once('/').ok_or_else(invalid)?;
    match verb {
        "spec" | "specs-of" => prefs
            .reset_spec(&mut ProviderSettings::new(pid), model)
            .map_err(|_| invalid()),
        "wire" | "upstream" if prefs.model_wires.remove(raw).is_some() => Ok(vec!["wire"]),
        "output" | "max-output" if prefs.model_outputs.remove(raw).is_some() => Ok(vec!["output"]),
        _ => Ok(vec![]),
    }
}
fn single(ctx: &Context<'_>, mut doc: Document, verb: &str, args: &[String]) -> io::Result<String> {
    let (id, rest) = args.split_first().ok_or_else(invalid)?;
    let raw = id.trim().strip_prefix("magpie/").unwrap_or(id.trim());
    let price = matches!(verb, "price" | "cost");
    let qualified;
    let raw = if price && !raw.contains('/') {
        qualified = format!("*/{raw}");
        &qualified
    } else {
        raw
    };
    let (pid, m) = raw
        .split_once('/')
        .filter(|(p, m)| !p.is_empty() && !m.is_empty())
        .ok_or_else(invalid)?;
    let rev = doc.revision();
    let prefs = &mut doc.settings.preferences;
    let set = ctx.providers()?;
    let provider = providers::lookup(&set, pid);
    if price {
        let out = prices::edit(ctx, prefs, provider.ok(), raw, rest)?;
        commit(ctx, doc, &rev)?;
        return Ok(out);
    }
    // Exact stored IDs take precedence over another provider's display name.
    if reset(rest) && (set.get(pid).is_none() || !matches!(verb, "spec" | "specs-of")) {
        let cleared = reset_missing(prefs, verb, raw)?;
        if !cleared.is_empty() {
            commit_fields(ctx, doc, &rev, &cleared)?;
            return Ok(format!("✓ reset {verb}\n"));
        }
    }
    let p = provider?;
    if verb == "id" {
        return Ok(query_id(prefs, &p.id, m));
    }
    let key = format!("{}/{m}", p.id);
    let offered = offering(ctx, p, m, prefs)?;
    if rest.is_empty() {
        if matches!(verb, "wire" | "upstream") {
            return Ok(format!(
                "{} · upstream {}\n",
                safe(&key),
                safe(&prefs.upstream(&p.id, m))
            ));
        }
        return describe(p, m, prefs, &offered);
    }
    let mut next = p.clone();
    let value = if reset(rest) {
        String::new()
    } else {
        rest.join(" ")
    };
    let fields = match verb {
        "name" | "rename" => {
            prefs
                .set_model_name(&offered, &key, &value)
                .map_err(problem)?;
            vec!["name"]
        }
        "wire" | "upstream" => {
            prefs
                .set_model_wire(&offered, &key, &value)
                .map_err(problem)?;
            vec!["upstream"]
        }
        "spec" | "specs-of" if reset(rest) => {
            let fields = prefs.reset_spec(&mut next, m).map_err(|_| invalid())?;
            if fields.is_empty() {
                return Err(problem("No spec to reset"));
            }
            fields
        }
        _ => change(verb, rest)?
            .apply(&offered, prefs, &mut next, m)
            .map_err(problem)?,
    };
    if fields.is_empty()
        && reset(rest)
        && matches!(verb, "ctx" | "context" | "output" | "max-output")
    {
        return Err(problem("No limit of its own to reset"));
    }
    let result = describe(&next, m, prefs, &offering(ctx, &next, m, prefs)?)?;
    commit_fields(ctx, doc, &rev, &fields)?;
    if fields.contains(&"context") && providers::save(ctx, next, Some(p)).is_err() {
        let saved = saved_fields(&fields);
        let saved = if saved.is_empty() {
            String::new()
        } else {
            format!("Saved {saved}. ")
        };
        return Err(failure(
            1,
            format!("{saved}Could not save context. Check the provider and retry."),
        ));
    }
    Ok(providers::redact(p, format!("✓ {result}")))
}
fn alias(p: &mut Preferences, args: &[String]) -> io::Result<String> {
    let (name, rest) = args.split_first().ok_or_else(invalid)?;
    match rest {
        [] => (),
        [value] => p
            .set_usage_alias(name, (!reset(rest)).then_some(value.as_str()))
            .map_err(problem)?,
        _ => return Err(invalid()),
    }
    let index = Aliases::new(&p.usage_aliases);
    let Some((from, to)) = index.checked_mapping(name).map_err(problem)? else {
        return Ok(format!("{} · counted under its own name\n", safe(name)));
    };
    let target = index.alias(from);
    let chain = if target == to {
        String::new()
    } else {
        format!(" → {}", safe(target))
    };
    Ok(format!("{} · counted as {}{chain}\n", safe(from), safe(to)))
}
fn style(p: &mut Preferences, verb: &str, args: &[String]) -> io::Result<String> {
    if matches!(verb, "suffix" | "suffixes") {
        if args.len() > 1 {
            return Err(problem(AGENT));
        }
        if let Some(v) = args.first() {
            p.set_suffix(match v.to_ascii_lowercase().as_str() {
                "on" | "yes" | "true" => "on",
                "off" | "no" | "false" => "off",
                "mine" | "own" => "own",
                "id" | "ids" => "id",
                "first" => "first",
                _ => return Err(problem(AGENT)),
            });
        }
        return Ok(format!("provider suffix {}\n", p.suffix()));
    }
    if args.len() > 1 {
        return Err(invalid());
    }
    const DEFAULT: u32 = 272_000;
    if let Some(v) = args.first() {
        match v.to_ascii_lowercase().as_str() {
            "on" | "yes" | "true" => p.full_context = false,
            "off" | "no" | "false" | "full" => p.full_context = true,
            _ => {
                let n = size(v)?;
                p.compact_at = if n == DEFAULT { 0 } else { n };
                p.full_context = false;
            }
        }
    }
    Ok(if p.full_context {
        "full context\n".into()
    } else {
        format!(
            "compact at {} tokens\n",
            if p.compact_at == 0 {
                DEFAULT
            } else {
                p.compact_at
            }
        )
    })
}
fn overrides(ctx: &Context<'_>, p: &Preferences, verb: &str) -> io::Result<String> {
    let mut out = String::new();
    let mut row = |k: &str, v: &str| out.push_str(&format!("{}\t{}\n", safe(k), safe(v)));
    if matches!(verb, "names" | "list" | "ls" | "specs") {
        if verb != "specs" {
            for (id, name) in &p.model_names {
                row(id, name);
            }
        }
        for (id, levels) in &p.model_efforts {
            row(id, &format!("reasoning {}", levels.join(",")));
        }
        for (id, off) in &p.model_reasonless {
            if *off {
                row(id, "reasoning off");
            }
        }
        if verb == "specs" {
            for provider in ctx.providers()?.providers {
                for (m, n) in Discovery::read(&provider).map_err(|_| invalid())?.contexts {
                    row(&format!("{}/{m}", provider.id), &format!("context {n}"));
                }
            }
            for (id, n) in &p.model_outputs {
                row(id, &format!("output {n}"));
            }
            for (id, on) in &p.model_images {
                row(id, if *on { "vision on" } else { "vision off" });
            }
        }
    } else if verb == "prices" {
        for (id, price) in &p.model_prices {
            row(id, &prices::display(price.get())?);
        }
    } else {
        let map = match verb {
            "wires" => &p.model_wires,
            "aliases" => &p.usage_aliases,
            "ids" => &p.model_ids,
            _ => return Err(invalid()),
        };
        for (id, value) in map {
            row(id, value);
        }
    }
    if out.is_empty() {
        out.push_str("No model overrides here yet.\n");
    }
    Ok(out)
}
pub(super) fn run(ctx: &Context<'_>, args: &[String]) -> io::Result<String> {
    let (verb, args) = args.split_first().ok_or_else(invalid)?;
    if verb == "id" && args.len() > 1 {
        return Err(problem(
            "Renaming requires updating provider selections, key model scopes, routing groups and settings together. This release cannot rename or reset model IDs.",
        ));
    }
    let mut doc = document(ctx)?;
    let rev = doc.revision();
    let p = &mut doc.settings.preferences;
    let result = match verb.as_str() {
        "alias" => alias(p, args)?,
        "suffix" | "suffixes" | "compact" | "full-context" => style(p, verb, args)?,
        "enable" | "disable" | "disabled" | "list-disabled" => {
            if matches!(verb.as_str(), "enable" | "disable") {
                if args.is_empty() {
                    return Err(invalid());
                }
                p.disabled_patterns(args, verb == "disable");
            }
            format!("disabled models: {}\n", safe(&p.disabled_models.join(", ")))
        }
        "name" | "rename" | "efforts" | "effort" | "levels" | "context" | "ctx" | "output"
        | "max-output" | "spec" | "specs-of" | "wire" | "upstream" | "price" | "cost" | "id" => {
            return single(ctx, doc, verb, args);
        }
        _ if args.is_empty() => return overrides(ctx, p, verb),
        _ => return Err(invalid()),
    };
    commit(ctx, doc, &rev)?;
    Ok(result)
}
pub(super) fn visible(ctx: &Context<'_>, args: &[String]) -> io::Result<String> {
    if !args.is_empty() {
        return Err(problem(AGENT));
    }
    let p = document(ctx)?.settings.preferences;
    let mut out = String::new();
    for id in p
        .visible
        .keys()
        .chain(p.picked_models.keys())
        .collect::<BTreeSet<_>>()
    {
        let names = p
            .visible
            .get(id)
            .map(|v| v.join(", "))
            .unwrap_or_else(|| "all".into());
        let picked = p
            .picked_models
            .get(id)
            .map(|v| format!(" · only picked: {}", safe(&v.join(", "))))
            .unwrap_or_default();
        out.push_str(&format!("{}\t{}{picked}\n", safe(id), safe(&names)));
    }
    if out.is_empty() {
        out.push_str("every agent is shown every model\n");
    }
    Ok(out)
}
pub(super) fn list(ctx: &Context<'_>, agent: Option<String>) -> io::Result<String> {
    if agent.is_some() {
        return Err(problem(AGENT));
    }
    let frame = ctx.frame()?;
    let g = &frame.generation;
    let mut out = String::new();
    for e in g.catalog.models() {
        out.push_str(&format!("{}\t{}\n", safe(&e.id), safe(&e.model.name)));
    }
    for group in g.groups.groups().iter().filter(|g| !g.hidden) {
        out.push_str(&format!(
            "group/{}\t{}\n",
            safe(&group.id),
            safe(&group.name)
        ));
    }
    for p in &g.providers.providers {
        if let Some(list) = g.catalog.listing(&p.id)
            && list.available.len() > list.exposed.len()
        {
            out.push_str(&format!(
                "{} models not exposed · moepie provider models {} all\n",
                list.available.len() - list.exposed.len(),
                p.id
            ));
        }
        out = providers::redact(p, out);
    }
    Ok(out)
}
