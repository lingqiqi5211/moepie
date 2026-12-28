use super::{
    Context, invalid,
    providers::{self, error},
    safe,
};
use crate::{failure, output};
use moepie_core::{
    accounts::claude,
    catalog::{Fetcher, LiveCache, MetadataCache, RefreshInput},
    providers::{
        ProviderSet, ProviderSettings as Provider, ProviderStore, client_shapes,
        probe::{Probe, ResultRow},
    },
};
use std::{io, sync::Arc, time::Duration};

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}
fn unavailable() -> io::Error {
    failure(1, "Could not refresh the provider's model list")
}
fn pull(ctx: &Context<'_>, p: &Provider, secs: u64) -> io::Result<String> {
    let frame = ctx.frame()?;
    let row = frame
        .generation
        .providers
        .get(&p.id)
        .filter(|row| row.revision() == p.revision())
        .ok_or_else(unavailable)?;
    let dir = ctx.root.join("v2");
    let cache = LiveCache::new(&dir, &p.id);
    let db = MetadataCache::new(&dir)
        .load()
        .map_err(|_| unavailable())?
        .metadata;
    let previous = cache.baseline().map_err(|_| unavailable())?;
    let fetcher = Fetcher::new(frame.connections.clients.as_ref());
    let result = runtime()?
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(secs),
                fetcher.fetch(row, &db, previous.as_ref(), ctx.now),
            )
            .await
        })
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    let file = providers::file(ctx)?;
    if file
        .snapshot()
        .get(&p.id)
        .is_none_or(|v| v.revision() != p.revision())
    {
        return Err(failure(1, "Provider changed while fetching models"));
    }
    // The next attempt needs the old listing to recompute suspended picks
    // and additions if the provider revision or its backup fails.
    cache
        .if_current(previous.as_ref(), || {
            result.apply(
                &file,
                RefreshInput {
                    source: p,
                    old: previous.as_ref(),
                    prefs: &frame.generation.settings.preferences,
                    db: &db,
                },
            )
        })
        .map_err(|e| match e {
            moepie_core::catalog::FetchError::Conflict => {
                failure(1, "Model list changed while fetching models")
            }
            _ => unavailable(),
        })?
        .map_err(error)?;
    cache.store(result.live.clone()).map_err(|_| {
        failure(
            1,
            "Could not save the model list cache. Provider changes were kept.",
        )
    })?;
    let host = [
        &p.endpoints.chat,
        &p.endpoints.responses,
        &p.endpoints.anthropic,
        &p.endpoints.gemini,
        &p.decide,
    ]
    .into_iter()
    .flatten()
    .find_map(|s| url::Url::parse(s).ok()?.host_str().map(str::to_owned))
    .unwrap_or_else(|| p.id.clone());
    Ok(format!(
        "✓ {} models from {host}\n",
        result.live.models.len()
    ))
}
pub(super) fn sync(ctx: &Context<'_>) -> io::Result<String> {
    let frame = ctx.frame()?;
    let fetcher = Fetcher::new(frame.connections.clients.as_ref());
    let root = ctx.root.join("v2");
    let db = MetadataCache::new(&root);
    let bad = || failure(1, "Could not sync model metadata");
    runtime()?.block_on(async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let sources =
            tokio::time::timeout_at(deadline, db.refresh(&fetcher, MetadataCache::API, ctx.now))
                .await
                .map_err(|_| bad())?
                .map_err(|_| bad())?;
        let mut out = format!(
            "✓ synced {} providers\n",
            sources.metadata.providers().count()
        );
        for p in &frame.generation.providers.providers {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            if !p.ready(ctx.now) {
                continue;
            }
            let cache = LiveCache::new(&root, &p.id);
            let end = deadline.min(tokio::time::Instant::now() + Duration::from_secs(8));
            if let Ok(Ok(result)) =
                tokio::time::timeout_at(end, cache.refresh(&fetcher, p, &sources.metadata, ctx.now))
                    .await
            {
                out.push_str(&format!("{} ({})\n", p.id, result.live.models.len()));
            }
        }
        Ok(out)
    })
}
pub(super) fn announce(ctx: &Context<'_>, p: &Provider) -> String {
    match pull(ctx, p, 15) {
        Ok(text) => text,
        Err(_) => "! Provider saved. Could not fetch the model list.\n".into(),
    }
}
pub(super) fn refresh(ctx: &Context<'_>, p: &Provider) -> io::Result<String> {
    let text = pull(ctx, p, 30)?;
    let set = ctx.providers()?;
    Ok(text + &providers::details(ctx, set.get(&p.id).ok_or_else(unavailable)?)?)
}
pub(super) fn test(ctx: &Context<'_>, set: &ProviderSet, args: &[String]) -> io::Result<String> {
    let mut client = "";
    let mut args = args.iter();
    let mut words = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--as" {
            client = args.next().ok_or_else(invalid)?;
        } else if let Some(v) = arg.strip_prefix("--as=") {
            client = v;
        } else if arg.starts_with('-') {
            return Err(invalid());
        } else {
            words.push(arg.clone());
        }
    }
    if !matches!(client, "" | "codex" | "claude-code") {
        return Err(invalid());
    }
    let (id, models) = words.split_first().ok_or_else(invalid)?;
    let p = providers::lookup(set, id)?;
    if p.id == claude::ID && p.account_only && client != "claude-code" {
        if !client.is_empty() || !claude::eligible(set) {
            return Err(invalid());
        }
        return show_test(p, claude_test(ctx, models)?);
    }
    let client_headers = if client == "claude-code" {
        if !Probe::claude_relay(p, ctx.now) {
            return Err(failure(
                1,
                "Claude Code tests require a Messages relay with an enabled provider key",
            ));
        }
        Some(
            client_shapes::load_claude(ctx.root)
                .map_err(|_| failure(1, "Could not read saved Claude Code features"))?
                .ok_or_else(|| failure(1, "no Claude Code request has come through moepie yet. Run Claude Code through moepie once, then test again."))?,
        )
    } else {
        None
    };
    if p.decisions_only() && !client.is_empty() {
        return Err(invalid());
    }
    let frame = ctx.frame()?;
    let probe = Probe {
        http: frame.connections.clients.as_ref(),
        vertex: &frame.connections.vertex,
        catalog: &frame.generation.catalog,
        groups: &frame.generation.groups,
        now: ctx.now,
        client_headers: client_headers.as_ref(),
    };
    let wait = Probe::timeout(models);
    let rows = runtime()?
        .block_on(async { tokio::time::timeout(wait, probe.test(p, client, models)).await })
        .map_err(|_| failure(1, "Provider test timed out"))?;
    show_test(p, rows)
}

fn claude_test(ctx: &Context<'_>, models: &[String]) -> io::Result<Vec<ResultRow>> {
    let home = ctx
        .home
        .ok_or_else(|| failure(1, "Claude Code is unavailable to run the model test"))?;
    let local = crate::startup::host_claude(ctx.root, home, None)?;
    runtime()?.block_on(async {
        let running = moepie_server::Running::for_claude_probe(Arc::new(local)).await?;
        let rows = tokio::select! {
            rows = running.gateway.probe_claude(models) => Ok(rows),
            signal = tokio::signal::ctrl_c() => signal.and(Err(failure(1, "Provider test cancelled"))),
        };
        let shutdown = running.shutdown().await;
        rows.and_then(|rows| shutdown.map(|()| rows))
    })
}

fn show_test(p: &Provider, rows: Vec<ResultRow>) -> io::Result<String> {
    if rows.iter().any(|row| row.model.is_empty()) {
        return Err(failure(
            1,
            "no model to try: expose one, or refresh the model list",
        ));
    }
    let mut text = String::new();
    let mut ok = !rows.is_empty();
    for row in rows {
        let protocol = row.protocol.map_or_else(
            || {
                if p.decisions_only() {
                    "decide"
                } else {
                    "unknown"
                }
                .into()
            },
            |api| format!("{api:?}"),
        );
        if row.available {
            text.push_str(&format!(
                "  ✓ {protocol:<10} {} ms · {}\n",
                row.elapsed.as_millis(),
                safe(&row.model)
            ));
        } else {
            ok = false;
            let status = row
                .status
                .map_or_else(|| "unavailable".into(), |s| s.to_string());
            text.push_str(&format!("  ✗ {protocol:<10} {status}\n"));
        }
    }
    let text = providers::redact(p, text);
    if !ok {
        output(text)?;
        return Err(failure(1, "Provider test failed"));
    }
    Ok(text)
}
