use super::vendor::{Rules, Vendor};
use crate::{Protocol, anthropic_model};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Both,
    ApiKey,
    Bearer,
    Azure,
    Google,
}

impl Rules<'_> {
    pub fn fast(self, body: &[u8]) -> bool {
        self.vendor == Vendor::Anthropic
            && serde_json::from_slice::<crate::messages::Fields>(body)
                .is_ok_and(|f| crate::messages::field(&f, "speed") == "fast")
    }
    pub fn auth(self, wire: Protocol) -> Auth {
        match (self.vendor, wire) {
            (
                Vendor::Azure | Vendor::Bedrock | Vendor::Mantle | Vendor::Anthropic,
                Protocol::Messages,
            ) => Auth::ApiKey,
            (_, Protocol::Messages) if crate::vendor::anthropic_domain(self.host) => Auth::ApiKey,
            (_, Protocol::Messages) => Auth::Both,
            (Vendor::Azure, _) => Auth::Azure,
            (_, Protocol::Gemini) => Auth::Google,
            _ => Auth::Bearer,
        }
    }
    pub fn coding_path(self, path: &str) -> Option<String> {
        (self.vendor == Vendor::Zhipu && path == "/api/paas/v4/chat/completions")
            .then(|| "/api/coding/paas/v4/chat/completions".into())
    }
    pub(super) fn reviewed(self) -> bool {
        self.vendor == Vendor::Anthropic || self.model.is_empty() || anthropic_model(self.model)
    }
    pub fn betas<'b>(self, lines: impl IntoIterator<Item = &'b str>, fast: bool) -> Vec<&'b str> {
        let extra = (fast && self.vendor == Vendor::Anthropic).then_some("fast-mode-2026-02-01");
        self.fit_betas(lines, extra, self.vendor.is_bedrock())
    }
    /// Vertex uses Bedrock's tool search spelling but accepts its own set of betas.
    pub fn vertex_betas<'b>(self, lines: impl IntoIterator<Item = &'b str>) -> Vec<&'b str> {
        self.fit_betas(lines, None, true)
    }
    fn fit_betas<'b>(
        self,
        lines: impl IntoIterator<Item = &'b str>,
        extra: Option<&'b str>,
        rename_search: bool,
    ) -> Vec<&'b str> {
        let mut result = Vec::new();
        for mut b in lines
            .into_iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .chain(extra)
        {
            if b.is_empty()
                || b.starts_with("oauth-")
                || b.starts_with("dangerous-tool-use-") && !self.reviewed()
            {
                continue;
            }
            if rename_search && b == "advanced-tool-use-2025-11-20" {
                b = "tool-search-tool-2025-10-19";
            }
            if self.vendor.is_bedrock()
                && matches!(
                    b,
                    "prompt-caching-scope-2026-01-05" | "redact-thinking-2026-02-12"
                )
            {
                continue;
            }
            if !result.contains(&b) {
                result.push(b);
            }
        }
        result
    }
    pub fn codex_header(self, wire: Protocol, k: &str) -> bool {
        codex_header(k)
            && (k != LITE || wire == Protocol::Responses && self.vendor == Vendor::OpenAi)
    }
    pub fn gzip(self) -> bool {
        self.vendor == Vendor::OpenCode
    }
    pub fn client_headers(self) -> &'static [(&'static str, &'static str)] {
        match self.vendor {
            Vendor::Cline => &[
                ("http-referer", "https://cline.bot"),
                ("x-title", "Cline"),
                ("x-is-multiroot", "false"),
                ("x-client-type", "cline-desktop"),
                ("x-client-version", "3.5.54"),
                ("user-agent", "Cline/3.5.54"),
            ],
            Vendor::Kilo => &[
                ("http-referer", "https://kilocode.ai"),
                ("x-title", "Kilo Code"),
                ("user-agent", "Kilo-Code/7.8.3"),
                ("x-kilocode-editorname", "Kilo CLI 7.8.3"),
                ("x-kilocode-mode", "code"),
            ],
            Vendor::OpenCode => &[
                ("user-agent", "opencode/latest/2.4.4/cli"),
                ("x-opencode-client", "cli"),
                ("accept", "*/*"),
            ],
            _ => &[],
        }
    }
    /// Use the first user item, stable as later turns are appended. Only the
    /// derived session ID goes into a header, never the prompt or cache key.
    pub fn session_seed(self, body: &[u8]) -> String {
        if !matches!(self.vendor, Vendor::OpenCode | Vendor::Kilo) {
            return String::new();
        }
        seed(body, Seed::Session(self.vendor))
    }
}
pub fn conversation_seed(body: &[u8]) -> String {
    seed(body, Seed::Conversation)
}
enum Seed {
    Session(Vendor),
    Conversation,
}
fn seed(body: &[u8], kind: Seed) -> String {
    use crate::messages::{Fields, field};
    use serde_json::value::RawValue;
    let fields = serde_json::from_slice::<Fields>(body).unwrap_or_default();
    let cache = field(&fields, "prompt_cache_key");
    if !matches!(kind, Seed::Session(Vendor::Kilo)) && !cache.is_empty() {
        return format!("prompt_cache_key\0{cache}");
    }
    let mut seed = [body, &[][..], &[][..]];
    for key in ["messages", "contents", "input"] {
        let Some(raw) = fields.get(key) else {
            continue;
        };
        if let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(raw.get()) {
            let Some(first) = items.first() else {
                continue;
            };
            let user = items
                .iter()
                .find(|s| {
                    serde_json::from_str::<Fields>(s.get()).is_ok_and(|m| {
                        let role = field(&m, "role");
                        role == "user" || key == "contents" && role.is_empty()
                    })
                })
                .unwrap_or(first);
            seed[0] = user.get().as_bytes();
            break;
        } else if key == "input" {
            if matches!(kind, Seed::Conversation) && raw.get().starts_with('"') {
                seed = crate::continuation::user_message(raw.get()).map(str::as_bytes);
            } else {
                seed[0] = raw.get().as_bytes();
            }
        }
    }
    let digest = seed.into_iter().fold(Sha256::new(), Digest::chain_update);
    format!("magpie-{}", &format!("{:x}", digest.finalize())[..24])
}

impl Rules<'_> {
    pub fn session_headers(
        self,
        seed: &str,
        parent: &str,
        project: &str,
        nonce: &str,
    ) -> Vec<(&'static str, String)> {
        if !matches!(self.vendor, Vendor::Kilo | Vendor::OpenCode) {
            return Vec::new();
        }
        let id = session_id(seed);
        let mut out = Vec::new();
        let mut affinity = id.clone();
        if self.vendor == Vendor::Kilo {
            out.push(("x-kilocode-taskid", id));
        } else {
            if !parent.is_empty() && parent != seed {
                affinity = session_id(parent);
                for k in ["x-opencode-parent-session-id", "x-parent-session-id"] {
                    out.push((k, affinity.clone()));
                }
            }
            let trace = hash(&id);
            let span = hash(nonce);
            out.push((
                "b3",
                format!("{}-{}-1-{}", &trace[..32], &span[..16], &span[16..32]),
            ));
            out.push((
                "traceparent",
                format!("00-{}-{}-01", &trace[..32], &span[..16]),
            ));
            out.push(("x-opencode-session-id", id));
            out.push(("x-opencode-session", affinity.clone()));
            out.push((
                "x-opencode-project",
                if project.is_empty() {
                    hash(self.host)[..40].to_owned()
                } else {
                    project.into()
                },
            ));
        }
        out.push(("x-session-affinity", affinity.clone()));
        out.push(("x-session-id", affinity));
        out
    }
}

fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}
fn session_id(seed: &str) -> String {
    if seed.len() == 30
        && seed.starts_with("ses_")
        && seed[4..].bytes().all(|c| c.is_ascii_alphanumeric())
        && seed[4..16].bytes().all(|c| c.is_ascii_hexdigit())
    {
        return seed.into();
    }
    format!("ses_{}", &hash(seed)[..26])
}

/// Marks a Codex request in the Responses Lite shape, which only OpenAI reads.
pub const LITE: &str = "x-openai-internal-codex-responses-lite";

/// A lower-case header name tied to the login that supplied it.
pub fn codex_login_header(k: &str) -> bool {
    ["authorization", "api-key", "cookie", "token", "secret"]
        .iter()
        .any(|s| k.contains(s))
        || matches!(
            k,
            "x-openai-codex-luna-reserve" | "x-codex-turn-state" | "x-oai-attestation"
        )
}

/// Identity supplied by a Codex client using an API key relay. Never
/// project account credentials or state from a previous upstream turn.
pub fn codex_header(k: &str) -> bool {
    if codex_login_header(k) {
        return false;
    }
    matches!(
        k,
        "originator"
            | "user-agent"
            | "session-id"
            | "session_id"
            | "thread-id"
            | "conversation_id"
            | "x-client-request-id"
            | "version"
    ) || k.starts_with("x-codex-")
        || k.starts_with("x-openai-")
}

/// A billion-context proxy in front of the provider keys a session on these.
/// Only a URL in its `/bili/<upstream>` form names one.
pub fn bili_header(path: &str, k: &str) -> bool {
    path.starts_with("/bili/") && k.starts_with("x-bili-")
}

pub fn claude_header(key: &str) -> bool {
    matches!(key, "user-agent" | "x-app")
        || ["x-stainless-", "x-claude-code-", "anthropic-"]
            .iter()
            .any(|s| key.starts_with(s))
            && !matches!(
                key,
                "anthropic-version" | "anthropic-beta" | "anthropic-api-key"
            )
}

pub fn both_refused(status: u16, body: &[u8]) -> bool {
    if status != 401 {
        return false;
    }
    let s = String::from_utf8_lossy(body).to_ascii_lowercase();
    s.contains("x-api-key")
        && s.contains("authorization")
        && [
            "同时",
            "并存",
            "共存",
            "只能使用一个",
            "只能选择一个",
            "只能有一个",
            "cannot both",
            "can't both",
            "can not both",
            "cannot be both",
            "not both",
            "together",
            "at the same time",
            "simultaneous",
            "mutually exclusive",
            "only one of",
            "only one auth",
            "only one header",
            "both present",
            "both be present",
            "both provided",
            "both be provided",
        ]
        .iter()
        .any(|x| s.contains(x))
}

pub fn coding_refused(status: u16, body: &[u8]) -> bool {
    status == 429
        && serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|v| {
            let e = &v["error"];
            let code = e
                .get("code")
                .or_else(|| e.get("type"))
                .unwrap_or(&v["code"]);
            code == 1113 || code == "1113"
        })
}
