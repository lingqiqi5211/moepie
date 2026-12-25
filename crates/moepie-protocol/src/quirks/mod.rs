//! API-key compatibility decisions. Keep transport and per-provider state in the gateway.
mod body;
mod history;
mod messages;
mod translation;
pub use body::Options;
mod headers;
mod vendor;
pub use headers::{
    Auth, LITE, bili_header, both_refused, claude_header, codex_header, coding_refused,
};
pub use vendor::Rules;
use vendor::azure;

pub fn stores_responses(host: &str, path: &str, chat: Option<&str>) -> bool {
    host == "api.openai.com"
        || azure(host)
        || chat.is_some_and(azure)
        || (host == "ark.cn-beijing.volces.com" && path.contains("/api/v3"))
}
