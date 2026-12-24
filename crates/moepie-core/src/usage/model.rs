use std::sync::LazyLock;

use regex_lite::Regex;
use rusqlite::{Connection, functions::FunctionFlags};

use super::Error;

// Match 0.1.17 bareModel for router detection only. The identity and spelling
// sent on the wire stay in the record, in exact filters and in management.
fn bare(name: &str) -> String {
    static CONTEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]$").unwrap());
    static WINDOW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@\d+[km]?$").unwrap());
    static MAKER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:global|us-gov|[a-z]{2,4})\.)?",
            r"(?:anthropic|amazon|meta|mistral|cohere|ai21|deepseek|qwen|openai|google|",
            r"moonshotai|moonshot|minimax|nvidia|writer|xai|zai)\."
        ))
        .unwrap()
    });
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:[-_@:](?:\d{4}-\d{2}-\d{2}|\d{2}-\d{2}|\d{6,8}|\d{3,4}|",
            r"v\d+:\d+|latest|preview|exp))+$"
        ))
        .unwrap()
    });
    let lower = name.to_lowercase();
    let id = CONTEXT.replace(&lower, "");
    let id = WINDOW.replace(&id, "");
    let id = MAKER.replace(id.rsplit('/').next().unwrap_or_default(), "");
    match VERSION.find(&id) {
        Some(m) if m.start() > 0 => id[..m.start()].into(),
        _ => id.into_owned(),
    }
}

fn router(name: &str, bare: &str) -> bool {
    name.starts_with("group/")
        || name.starts_with("auto/")
        || matches!(bare, "auto" | "free" | "default")
}

fn picked<'a>(sent: &str, served: &'a str) -> &'a str {
    let (sent, served) = (sent.trim(), served.trim());
    if sent.is_empty() || served.is_empty() || sent == served {
        return "";
    }
    let a = bare(sent);
    if !router(sent, &a) {
        return "";
    }
    let b = bare(served);
    let squash = |id: &str| id.replace(['.', '-', '_', ' '], "");
    let a = squash(&a);
    if router(served, &b) || !a.is_empty() && a == squash(&b) {
        return "";
    }
    served
}

// An isolated read connection uses this only for the legacy model summary.
// A tuple avoids collisions between router IDs, model names and host labels.
pub(super) fn register(db: &Connection) -> Result<(), Error> {
    db.create_scalar_function(
        "model_scope",
        4,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_DIRECTONLY,
        |args| {
            let provider: String = args.get(0)?;
            let sent: String = args.get(1)?;
            let served: String = args.get(2)?;
            let host: String = args.get(3)?;
            let place = host.rsplit(" as ").next().unwrap_or_default();
            serde_json::to_string(&(provider, picked(&sent, &served), place))
                .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
        },
    )?;
    Ok(())
}
