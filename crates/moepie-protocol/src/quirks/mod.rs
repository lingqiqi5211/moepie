//! API-key compatibility decisions. Keep transport and per-provider state in the gateway.
mod body;
mod envelope;
pub use envelope::Envelope;
mod history;
mod recall;
pub use headers::conversation_seed;
pub use recall::recall;
mod messages;
mod schema;
mod translation;
pub use body::Options;
mod headers;
mod vendor;
pub use headers::{
    Auth, LITE, bili_header, both_refused, claude_header, codex_header, coding_refused,
};
pub use vendor::Rules;
use vendor::{Vendor, azure};

impl Rules<'_> {
    /// Pass an endpoint host without a preset to test the official API alone.
    pub fn is_deepseek_api(self) -> bool {
        self.vendor == Vendor::DeepSeek
    }

    pub fn is_bedrock(self) -> bool {
        matches!(self.vendor, Vendor::Bedrock | Vendor::Mantle)
    }

    /// The API and its subdomains, excluding other OpenAI services.
    pub fn is_openai_api(self) -> bool {
        self.host == "api.openai.com" || self.host.ends_with(".api.openai.com")
    }
}

pub fn stores_responses(host: &str, path: &str, chat: Option<&str>) -> bool {
    host == "api.openai.com"
        || azure(host)
        || chat.is_some_and(azure)
        || (host == "ark.cn-beijing.volces.com" && path.contains("/api/v3"))
}
