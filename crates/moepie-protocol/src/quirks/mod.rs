//! API-key compatibility decisions. Keep transport and per-provider state in the gateway.
#[doc(hidden)]
pub mod antigravity;
mod body;
#[doc(hidden)]
pub mod code_assist;
#[doc(hidden)]
pub mod codex;
pub mod copilot;
mod envelope;
#[doc(hidden)]
pub mod vertex;
pub use envelope::Envelope;
mod history;
mod recall;
pub use headers::conversation_seed;
pub use recall::recall;
mod messages;
mod schema;
mod translation;
#[doc(hidden)]
pub mod zen_free;
pub use body::Options;
mod headers;
mod vendor;
use crate::vendor::{Vendor, ark_beijing, azure, openai_api, openai_api_domain};
pub use headers::{
    Auth, LITE, bili_header, both_refused, claude_header, codex_header, codex_login_header,
    coding_refused,
};
pub use vendor::Rules;

impl Rules<'_> {
    /// Pass an endpoint host without a preset to test the official API alone.
    pub fn is_deepseek_api(self) -> bool {
        self.vendor == Vendor::DeepSeek
    }

    pub fn is_bedrock(self) -> bool {
        self.vendor.is_bedrock()
    }

    /// The API and its subdomains, excluding other OpenAI services.
    pub fn is_openai_api(self) -> bool {
        openai_api_domain(self.host)
    }

    /// True only for OpenCode Zen's free models at a Zen endpoint path (never
    /// paid Zen, Go, custom paths, or other hosts).
    pub fn is_zen_free(self, path: &str, zero_cost: bool) -> bool {
        self.vendor == Vendor::OpenCode
            && zen_free::is_zen_path(path)
            && zen_free::is_free_model(self.model, zero_cost)
    }

    /// OpenCode 2's inference path for a Zen free request, or `None` when
    /// unchanged or outside Zen's free tier.
    pub fn zen_free_path(
        self,
        path: &str,
        dest: crate::Protocol,
        zero_cost: bool,
    ) -> Option<String> {
        self.is_zen_free(path, zero_cost)
            .then(|| zen_free::free_path(path, dest))
            .flatten()
    }
}

pub fn stores_responses(host: &str, path: &str, chat: Option<&str>) -> bool {
    openai_api(host)
        || azure(host)
        || chat.is_some_and(azure)
        || (ark_beijing(host) && path.contains("/api/v3"))
}
