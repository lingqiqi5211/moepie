//! Endpoint identity shared by protocol rules, routing, discovery and accounting.
//! Pass a parsed host without a port. Callers retain their own trailing-dot and
//! preset policies. Account identities are supplied by the account backend.
use std::net::IpAddr;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Vendor {
    #[default]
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
    AiHubMix,
    Cloudflare,
    CommandCode,
    ModelScope,
    OllamaCloud,
    PipeLlm,
    Copilot,
    Grok,
    Antigravity,
    Gemini,
    Claude,
    WorkBuddy,
    Zcode,
    Codex,
    Remote,
}

fn domain(host: &str, suffix: &str) -> bool {
    host == suffix || host.strip_suffix(suffix).is_some_and(|s| s.ends_with('.'))
}

pub const GITHUB_ACTIONS_ISSUER: &str = "https://token.actions.githubusercontent.com";
pub const GITHUB_SITE: &str = "github.com";
pub const GITHUB_ORIGIN: &str = "https://github.com";
pub const GITHUB_API: &str = "api.github.com";
pub const COPILOT_API: &str = "api.githubcopilot.com";
pub const COPILOT_ORIGIN: &str = "https://api.githubcopilot.com";
const GHE_SUFFIX: &str = ".ghe.com";
const COPILOT_SUFFIX: &str = ".githubcopilot.com";

fn dns_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn github_enterprise(host: &str) -> bool {
    host.strip_suffix(GHE_SUFFIX).is_some_and(dns_label)
}

pub fn github_standard(host: &str) -> bool {
    matches!(host, GITHUB_SITE | "www.github.com")
}

/// Only the API service within GitHub's Copilot domain or the calling GHE
/// tenant. The service can include a plan and region below its parent domain.
pub fn copilot_standard_api(host: &str) -> bool {
    host.strip_suffix(COPILOT_SUFFIX).is_some_and(|service| {
        let mut labels = service.split('.');
        labels.next() == Some("api") && labels.all(dns_label)
    })
}

pub fn copilot_enterprise_api(host: &str, tenant: &str) -> bool {
    github_enterprise(tenant)
        && host
            .strip_suffix(tenant)
            .and_then(|h| h.strip_suffix('.'))
            .is_some_and(|service| {
                service == "copilot-api"
                    || service.strip_prefix("copilot-api.").is_some_and(dns_label)
            })
}
pub const OPENAI_API: &str = "api.openai.com";
pub const GOOGLE_RETRY_INFO: &str = "type.googleapis.com/google.rpc.RetryInfo";
pub const GOOGLE_AUTHORIZE_HOST: &str = "accounts.google.com";
pub const GOOGLE_AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_AUTHORIZE_PATHS: [&str; 2] = ["/o/oauth2/auth", "/o/oauth2/v2/auth"];
pub const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_USER_INFO: &str = "https://www.googleapis.com/oauth2/v2/userinfo?alt=json";
// Installed-app registration used by Gemini CLI.
pub const GEMINI_OAUTH_CLIENT: &str =
    "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com";
pub const GEMINI_SIGNIN_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile";
// Fixed account endpoints, independent of catalog presets and key relays.
pub const CLAUDE_MESSAGES: &str = "https://api.anthropic.com/v1/messages";
pub const CODEX_ISSUER: &str = "https://auth.openai.com";
pub const CODEX_CLAIMS: &str = "https://api.openai.com/auth";
pub const CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
pub const OPENAI_BASE: &str = "https://api.openai.com/v1";
pub const CODE_ASSIST_BASE: &str = "https://cloudcode-pa.googleapis.com";
pub const ANTIGRAVITY_CODE_ASSIST_BASE: &str = "https://daily-cloudcode-pa.googleapis.com";
pub const CODE_ASSIST: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse";
pub const ANTIGRAVITY: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse";
pub const AI_CODE: &str = "https://aicode.googleapis.com/v1beta:streamGenerateContent?alt=sse";
pub const AI_CODE_CONFIG: &str = "https://aicode.googleapis.com/v1alpha:fetchConfig";
pub const AI_CODE_QUOTA: &str = "https://aicode.googleapis.com/v1alpha:fetchQuotaStatus";
const XAI_API: &str = "api.x.ai";
pub const CHATGPT: &str = "chatgpt.com";
const AZURE_OPENAI: &str = ".openai.azure.com";
const AZURE_AI: &str = ".services.ai.azure.com";

/// OpenCode's SDK fallback, used only after the loader, model and provider URLs.
pub fn plugin_sdk_base(npm: &str) -> Option<&'static str> {
    Some(match npm {
        "@ai-sdk/anthropic" => "https://api.anthropic.com/v1",
        "@ai-sdk/openai" => OPENAI_BASE,
        "@ai-sdk/google" => "https://generativelanguage.googleapis.com/v1beta",
        "@ai-sdk/github-copilot" => "https://api.githubcopilot.com",
        "@ai-sdk/xai" => "https://api.x.ai/v1",
        "@ai-sdk/mistral" => "https://api.mistral.ai/v1",
        "@ai-sdk/groq" => "https://api.groq.com/openai/v1",
        "@ai-sdk/deepseek" => "https://api.deepseek.com/v1",
        _ => return None,
    })
}

pub const ARK_USAGE_HOST: &str = "open.volcengineapi.com";
pub const TENCENT_USAGE_HOST: &str = "tokenhub.tencentcloudapi.com";

pub fn stepfun_site(host: &str) -> Option<&'static str> {
    match host {
        "api.stepfun.ai" => Some("ai"),
        "api.stepfun.com" => Some("com"),
        _ => None,
    }
}

pub fn stepfun_platform(site: &str) -> Option<(&'static str, &'static str)> {
    match site {
        "ai" => Some(("platform.stepfun.ai", "20700")),
        "com" => Some(("platform.stepfun.com", "10300")),
        _ => None,
    }
}

pub fn cloud_plan_region(host: &str) -> Option<&str> {
    match host {
        "tokenhub.tencentmaas.com" => Some("ap-guangzhou"),
        "tokenhub-intl.tencentmaas.com" => Some("ap-singapore"),
        _ => None,
    }
}

pub fn ark_region(host: &str) -> Option<&str> {
    let region = host.strip_prefix("ark.")?.strip_suffix(".volces.com")?;
    (!region.is_empty()
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    .then_some(region)
}

pub fn azure(host: &str) -> bool {
    [AZURE_OPENAI, AZURE_AI, ".cognitiveservices.azure.com"]
        .iter()
        .any(|suffix| host.len() > suffix.len() && host.ends_with(suffix))
}

/// The catalog uses a narrower suffix list, without a resource-name check.
pub fn azure_catalog(host: &str) -> bool {
    host.ends_with(AZURE_OPENAI) || host.ends_with(AZURE_AI)
}

pub const DEVIN_API: &str = "https://server.codeium.com";

pub fn glm_team_origin(host: &str) -> Option<&'static str> {
    match host {
        "open.bigmodel.cn" => Some("bigmodel.cn"),
        "api.z.ai" => Some("api.z.ai"),
        _ => None,
    }
}

pub fn zcode_bigmodel(host: &str) -> bool {
    host == "bigmodel.cn" || host.ends_with(".bigmodel.cn")
}

pub fn decision_maas(host: &str) -> bool {
    host.ends_with(".maas.aliyuncs.com") || domain(host, "maas.qianwenaiapi.com")
}

pub fn openai_api(host: &str) -> bool {
    host == OPENAI_API
}

pub(crate) fn openai_api_domain(host: &str) -> bool {
    domain(host, OPENAI_API)
}

pub(crate) fn anthropic_domain(host: &str) -> bool {
    domain(host, "anthropic.com")
}

/// Official service domains excluded from Claude Code's keyed relay probe.
pub fn claude_code_official_domain(host: &str) -> bool {
    anthropic_domain(host)
        || ["claude.ai", "claude.com", "googleapis.com"]
            .into_iter()
            .any(|suffix| domain(host, suffix))
}

pub(crate) fn deepseek_subdomain(host: &str) -> bool {
    host.ends_with(".deepseek.com")
}

pub(crate) fn ark_beijing(host: &str) -> bool {
    host == "ark.cn-beijing.volces.com"
}

pub const CLAUDE_AUTHORIZE: &str = "claude.com";
/// Claude Code 2.1.341+ prints this separately from the browser redirect.
pub const CLAUDE_SHORT_LINK: &str = "https://claude.ai/oauth/authorize?z-";

pub fn claude_authorize(host: &str) -> bool {
    host == CLAUDE_AUTHORIZE
}

pub fn claude_printed_callback(host: &str) -> bool {
    host == "platform.claude.com"
}

pub fn chatgpt(host: &str) -> bool {
    host == CHATGPT
}

pub(crate) fn excludes_reasoning_replay(host: &str) -> bool {
    matches!(
        host,
        OPENAI_API | CHATGPT | XAI_API | "api.githubcopilot.com"
    ) || host.ends_with(AZURE_OPENAI)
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

impl Vendor {
    pub fn from_host(h: &str) -> Self {
        use Vendor::*;
        match h {
            "api.anthropic.com" => Anthropic,
            "api.deepseek.com" => DeepSeek,
            "api.kimi.ai" | "api.kimi.com" | "api.moonshot.ai" | "api.moonshot.cn" => Kimi,
            XAI_API => Xai,
            "openrouter.ai" => OpenRouter,
            "api.mistral.ai" => Mistral,
            "api.kilo.ai" | "api.kilocode.ai" => Kilo,
            "api.z.ai" | "open.bigmodel.cn" => Zhipu,
            "generativelanguage.googleapis.com" => Google,
            "api.siliconflow.cn" | "api.siliconflow.com" => SiliconFlow,
            "integrate.api.nvidia.com" => Nim,
            "aihubmix.com" => AiHubMix,
            "api.cloudflare.com" => Cloudflare,
            "api.commandcode.ai" => CommandCode,
            "api-inference.modelscope.cn" => ModelScope,
            "ollama.com" => OllamaCloud,
            "api.pipellm.ai" => PipeLlm,
            _ if azure(h) => Azure,
            _ if domain(h, "openai.com") => OpenAi,
            _ if domain(h, "cline.bot") => Cline,
            _ if domain(h, "opencode.ai") => OpenCode,
            _ if h.starts_with("bedrock-runtime.") && h.ends_with(".amazonaws.com") => Bedrock,
            _ if h.starts_with("bedrock-mantle.") && h.ends_with(".api.aws") => Mantle,
            _ if h.starts_with("ark.") && h.ends_with(".volces.com") => Ark,
            _ if ["minimax.io", "minimaxi.com", "minimax.cn"]
                .iter()
                .any(|s| domain(h, s)) =>
            {
                MiniMax
            }
            _ if h.starts_with("dashscope") && h.ends_with(".aliyuncs.com")
                || decision_maas(h)
                || domain(h, "maas.qwencloudapi.com") =>
            {
                DashScope
            }
            _ if local(h) => Local,
            _ => Other,
        }
    }

    pub fn is_bedrock(self) -> bool {
        matches!(self, Self::Bedrock | Self::Mantle)
    }
}
