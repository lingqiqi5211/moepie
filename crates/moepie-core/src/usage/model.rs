use std::sync::LazyLock;

use regex_lite::Regex;
use rusqlite::Connection;

use super::Error;

// Compare model identities for router grouping and CSV swap reporting.
// Exact filters and the underlying record retain the original spelling.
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
    let lower = name.trim().to_lowercase();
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
    let a = squash(&a);
    if router(served, &b) || !a.is_empty() && a == squash(&b) {
        return "";
    }
    served
}

fn squash(id: &str) -> String {
    id.replace(['.', '-', '_', ' '], "")
}

fn deployment(sent: &str, served: &str, family: &str, b: &str) -> bool {
    static BUILD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^grok-[0-9][0-9.]*-build(?:-|$)").unwrap());
    static POINT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9])p([0-9])").unwrap());
    if family.starts_with("grok")
        && BUILD.is_match(b)
        && squash(&b.replacen("-build", "", 1)) == family
    {
        return true;
    }
    if let Some((base, letter)) = b.rsplit_once('-')
        && base.starts_with("gemini-")
        && base.len() > 7
        && letter.len() == 1
        && letter.as_bytes()[0].is_ascii_lowercase()
        && squash(base) == family
    {
        return true;
    }
    let served = served.trim().to_lowercase();
    served.starts_with("vmc/")
        && sent.to_lowercase().contains("cline-pass/")
        && squash(&bare(&POINT.replace_all(&served, "${1}.${2}"))) == squash(&bare(sent))
}

impl super::Record {
    /// The answering model of a router, empty for a direct request.
    pub fn picked(&self) -> &str {
        picked(&self.model, &self.served)
    }

    pub fn swapped(&self, names: &dyn super::UsageNames) -> bool {
        let served = self.served.trim();
        let expected = if self.source.is_empty() {
            names.wire_name(self.price_id(), &self.model, &self.effort)
        } else {
            self.model.as_str().into()
        };
        let sent = expected.trim();
        if served.is_empty()
            || sent == served
            || sent.starts_with("group/")
            || sent.starts_with("auto/")
        {
            return false;
        }
        let a = bare(sent);
        let b = bare(served);
        let left = squash(&a);
        let right = squash(&b);
        if a.is_empty() || a == "auto" || b.is_empty() || left == right {
            return false;
        }
        let family = squash(&bare(crate::pricing::effort_family(&a).unwrap_or(&a)));
        if family == right
            || deployment(sent, served, &family, &b)
            || matches!(
                (left.as_str(), right.as_str()),
                ("deepseekflash", "deepseekv41flash") | ("deepseekv41flash", "deepseekflash")
            )
        {
            return false;
        }
        if right.bytes().any(|b| b.is_ascii_digit())
            && right.chars().any(char::is_alphabetic)
            && a.match_indices('-')
                .any(|(i, _)| squash(&a[i + 1..]) == right)
        {
            return false;
        }
        self.price_id().is_empty()
            || self.model.is_empty()
            || names
                .listed(self.price_id(), &self.model)
                .is_none_or(|n| n.is_empty() || n == self.model || squash(&bare(n)) != right)
    }
}

// An isolated read connection uses this only for the legacy model summary.
// A tuple avoids collisions between router IDs, model names and host labels.
pub(super) fn register(db: &Connection, view: &super::UsageView) -> Result<(), Error> {
    let names = view.names.clone();
    db.create_scalar_function("model_scope", 4, super::billing::FLAGS, move |args| {
        let provider: String = args.get(0)?;
        let sent: String = args.get(1)?;
        let served: String = args.get(2)?;
        let host: String = args.get(3)?;
        let place = host.rsplit(" as ").next().unwrap_or_default();
        // Detect routers by their wire IDs. Alias the pick before SQL groups rows.
        let pick = match picked(&sent, &served) {
            "" => "",
            model => names.alias(model),
        };
        serde_json::to_string(&(provider, pick, place))
            .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
    })?;
    Ok(())
}
