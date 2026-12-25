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
        self.host == "api.anthropic.com"
            && serde_json::from_slice::<crate::messages::Fields>(body)
                .is_ok_and(|f| crate::messages::field(&f, "speed") == "fast")
    }
    pub fn auth(self, wire: Protocol) -> Auth {
        match (self.vendor, wire) {
            (
                Vendor::Azure | Vendor::Bedrock | Vendor::Mantle | Vendor::Anthropic,
                Protocol::Messages,
            ) => Auth::ApiKey,
            (_, Protocol::Messages)
                if self.host == "anthropic.com" || self.host.ends_with(".anthropic.com") =>
            {
                Auth::ApiKey
            }
            (_, Protocol::Messages) => Auth::Both,
            (Vendor::Azure, _) => Auth::Azure,
            (_, Protocol::Gemini) => Auth::Google,
            _ => Auth::Bearer,
        }
    }
    pub fn coding_path(self, path: &str) -> Option<String> {
        if self.vendor != Vendor::Zhipu {
            return None;
        }
        Some(format!(
            "/api/coding/paas/v4/{}",
            path.strip_prefix("/api/paas/v4/")?
        ))
    }
    pub(super) fn reviewed(self) -> bool {
        self.host == "api.anthropic.com" || self.model.is_empty() || anthropic_model(self.model)
    }
    pub fn betas<'b>(self, lines: impl IntoIterator<Item = &'b str>, fast: bool) -> Vec<&'b str> {
        let mut result = Vec::new();
        let extra = (fast && self.host == "api.anthropic.com").then_some("fast-mode-2026-02-01");
        for mut b in lines
            .into_iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .chain(extra)
        {
            if b.is_empty()
                || b.starts_with("oauth-")
                || b.starts_with("dangerous-tool-use-")
                    && self.vendor != Vendor::Other
                    && !self.reviewed()
            {
                continue;
            }
            if matches!(self.vendor, Vendor::Bedrock | Vendor::Mantle) {
                match b {
                    "advanced-tool-use-2025-11-20" => b = "tool-search-tool-2025-10-19",
                    "prompt-caching-scope-2026-01-05" | "redact-thinking-2026-02-12" => continue,
                    _ => (),
                }
            }
            if !result.contains(&b) {
                result.push(b);
            }
        }
        result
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
            let code = e.get("code").unwrap_or(&e["type"]);
            code == 1113 || code == "1113"
        })
}
