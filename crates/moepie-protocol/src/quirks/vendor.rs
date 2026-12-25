use crate::Protocol;
use std::net::IpAddr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Vendor {
    Other,
    Local,
    DeepSeek,
    Kimi,
    Ark,
    MiniMax,
    DashScope,
    Mistral,
    Xai,
    OpenRouter,
    Cline,
    Kilo,
    OpenCode,
    Azure,
    Anthropic,
    OpenAi,
    Bedrock,
    Mantle,
    Zhipu,
    Google,
    SiliconFlow,
    Nim,
}

fn domain(host: &str, suffix: &str) -> bool {
    host == suffix || host.strip_suffix(suffix).is_some_and(|s| s.ends_with('.'))
}

pub(super) fn azure(name: &str) -> bool {
    [
        ".openai.azure.com",
        ".cognitiveservices.azure.com",
        ".services.ai.azure.com",
    ]
    .iter()
    .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
}

fn local(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".local")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| match ip.to_canonical() {
                IpAddr::V4(v) => v.is_loopback() || v.is_private(),
                IpAddr::V6(v) => v.is_loopback() || v.is_unique_local(),
            })
}

fn identify(h: &str, preset: &str) -> Vendor {
    use Vendor::*;
    match h {
        "api.anthropic.com" => return Anthropic,
        "api.deepseek.com" => return DeepSeek,
        "api.kimi.ai" | "api.kimi.com" | "api.moonshot.ai" | "api.moonshot.cn" => return Kimi,
        "api.x.ai" => return Xai,
        "openrouter.ai" => return OpenRouter,
        "api.mistral.ai" => return Mistral,
        "api.kilo.ai" | "api.kilocode.ai" => return Kilo,
        "api.z.ai" | "open.bigmodel.cn" => return Zhipu,
        "generativelanguage.googleapis.com" => return Google,
        "api.siliconflow.cn" | "api.siliconflow.com" => return SiliconFlow,
        "integrate.api.nvidia.com" => return Nim,
        _ if azure(h) => return Azure,
        _ if domain(h, "openai.com") => return OpenAi,
        _ if domain(h, "cline.bot") => return Cline,
        _ if domain(h, "opencode.ai") => return OpenCode,
        _ if h.starts_with("bedrock-runtime.") && h.ends_with(".amazonaws.com") => return Bedrock,
        _ if h.starts_with("bedrock-mantle.") && h.ends_with(".api.aws") => return Mantle,
        _ if h.starts_with("ark.") && h.ends_with(".volces.com") => return Ark,
        _ if ["minimax.io", "minimaxi.com", "minimax.cn"]
            .iter()
            .any(|s| domain(h, s)) =>
        {
            return MiniMax;
        }
        _ if h.starts_with("dashscope") && h.ends_with(".aliyuncs.com")
            || h.ends_with(".maas.aliyuncs.com")
            || domain(h, "maas.qianwenaiapi.com")
            || domain(h, "maas.qwencloudapi.com") =>
        {
            return DashScope;
        }
        _ => (),
    }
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
        _ if local(h) => Local,
        _ => Other,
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
            || self.host.ends_with(".deepseek.com")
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
            && self.host != "chatgpt.com";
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
