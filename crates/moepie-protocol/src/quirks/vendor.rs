use crate::Protocol;
pub(super) use crate::vendor::Vendor;

fn identify(h: &str, preset: &str) -> Vendor {
    use Vendor::*;
    // Catalog-only endpoints used to fall through to the preset, as did local hosts.
    let fallback = match Vendor::from_host(h) {
        Local => Local,
        Other | AiHubMix | Cloudflare | CommandCode | ModelScope | OllamaCloud | PipeLlm => Other,
        vendor => return vendor,
    };
    match preset {
        "deepseek" => DeepSeek,
        "azure" => Azure,
        "bedrock" => Bedrock,
        "bedrock-mantle" => Mantle,
        "clinepass" => Cline,
        "kilo" => Kilo,
        "mistral" => Mistral,
        "qwen"
        | "qwen-cn"
        | "qwen-token-plan"
        | "bailian-token-plan"
        | "qwencloud"
        | "qwencloud-token-plan" => DashScope,
        s if s.starts_with("moonshot") || s.starts_with("kimi") => Kimi,
        _ => fallback,
    }
}

/// Immutable facts for a single selected upstream. Host excludes the port.
/// The preset must come from configuration, never a caller-chosen provider ID.
#[derive(Clone, Copy)]
pub struct Rules<'a> {
    pub(super) vendor: Vendor,
    pub(super) model: &'a str,
    pub(super) host: &'a str,
}

impl<'a> Rules<'a> {
    pub fn new(host: &'a str, preset: &str, model: &'a str) -> Self {
        let host = host.trim_end_matches('.');
        Self {
            vendor: identify(host, preset),
            host,
            model,
        }
    }

    // In 0.1.17 both IsAzure and isArk look at the Chat and Responses
    // configuration. A lone Messages URL does not establish either profile.
    pub fn messages_endpoint(mut self, chat: Option<&str>, responses: Option<&str>) -> Self {
        if matches!(self.vendor, Vendor::Azure | Vendor::Ark)
            && ![chat, responses]
                .into_iter()
                .flatten()
                .any(|h| identify(h, "") == self.vendor)
        {
            self.vendor = Vendor::Other;
        }
        self
    }

    pub(crate) fn model_name(self) -> &'a str {
        self.model
    }
    pub fn prefill(self) -> Option<&'static str> {
        let local = self.vendor == Vendor::Local;
        if self.vendor == Vendor::DeepSeek
            || crate::vendor::deepseek_subdomain(self.host)
            || local && self.deepseek()
        {
            Some("prefix")
        } else if self.vendor == Vendor::Kimi
            || local && self.model.to_ascii_lowercase().contains("kimi")
        {
            Some("partial")
        } else {
            None
        }
    }

    pub fn gemini_chat(self) -> bool {
        self.vendor == Vendor::Google
            || self.vendor == Vendor::Local && self.model.to_ascii_lowercase().contains("gemini")
    }
    pub(super) fn deepseek(self) -> bool {
        self.vendor == Vendor::DeepSeek || self.model.to_ascii_lowercase().contains("deepseek")
    }
    pub fn repairs(self, wire: Protocol, body: &[u8]) -> crate::reply::Repairs {
        let namespace = wire == Protocol::Responses
            && !matches!(self.vendor, Vendor::OpenAi | Vendor::Azure)
            && !crate::vendor::chatgpt(self.host);
        crate::reply::Repairs::new(
            self.model,
            namespace.then_some(body),
            wire == Protocol::Chat && self.gemini_chat(),
        )
    }
    pub fn collect_chat(self) -> bool {
        self.vendor == Vendor::DashScope
    }

    fn gpt(self) -> bool {
        let model = self.model.to_ascii_lowercase();
        model.contains("openai.gpt-") && !model.contains("gpt-oss")
    }
    pub fn preferred(self) -> Option<Protocol> {
        if self.vendor != Vendor::Mantle {
            return None;
        }
        if self.gpt() {
            Some(Protocol::Responses)
        } else if self.model.to_ascii_lowercase().contains("anthropic.claude") {
            Some(Protocol::Messages)
        } else {
            None
        }
    }
    pub fn mantle_path(self, path: &str) -> Option<String> {
        if self.vendor != Vendor::Mantle {
            return None;
        }
        let suffix = ["/chat/completions", "/responses"]
            .into_iter()
            .find(|s| path.ends_with(s))?;
        let base = path.strip_suffix(suffix)?.strip_suffix("/v1")?;
        let root = base.strip_suffix("/openai").unwrap_or(base);
        let prefix = if self.gpt() || self.model.to_ascii_lowercase().starts_with("xai.") {
            "/openai"
        } else {
            ""
        };
        Some(format!("{root}{prefix}/v1{suffix}"))
    }
}
