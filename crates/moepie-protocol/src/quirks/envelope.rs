//! Mapping of wire envelopes only. Error classification belongs to outage.
use super::vendor::{Rules, Vendor};
use crate::messages::Fields;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub enum Envelope {
    Zhipu,
    Cline,
}
impl Rules<'_> {
    pub fn envelope(self) -> Option<Envelope> {
        match self.vendor {
            Vendor::Zhipu => Some(Envelope::Zhipu),
            Vendor::Cline => Some(Envelope::Cline),
            _ => None,
        }
    }
}
impl Envelope {
    pub fn limit(self, status: u16, mime: &str) -> Option<usize> {
        let mime = mime.to_ascii_lowercase();
        if !mime.contains("json") || mime.contains("event-stream") {
            return None;
        }
        match self {
            Self::Zhipu => (200..300).contains(&status).then_some(64 << 10),
            Self::Cline => Some(crate::reply::LIMIT),
        }
    }
    pub fn unwrap(self, status: u16, bytes: &[u8]) -> Option<(u16, Vec<u8>)> {
        let f: Fields = serde_json::from_slice(bytes).ok()?;
        match (self, f.get("success")?.get()) {
            (Self::Cline, "true") => {
                let raw = f.get("data")?.get();
                raw.starts_with('{')
                    .then(|| (status, raw.as_bytes().to_vec()))
            }
            (Self::Cline, "false") => {
                let error = f
                    .get("error")
                    .and_then(|e| serde_json::from_str::<Value>(e.get()).ok())
                    .unwrap_or_default();
                let message = crate::messages::field(&f, "message");
                let msg = [
                    error.as_str(),
                    error["message"].as_str(),
                    Some(message.as_str()),
                ]
                .into_iter()
                .flatten()
                .find(|s| !s.is_empty())
                .unwrap_or("Cline request failed");
                Some((
                    if status < 400 { 502 } else { status },
                    json!({"error":{"message":msg}}).to_string().into_bytes(),
                ))
            }
            (Self::Zhipu, "false") => zhipu(&f),
            _ => None,
        }
    }
}
fn zhipu(f: &Fields<'_>) -> Option<(u16, Vec<u8>)> {
    let code = f
        .get("code")
        .and_then(|s| s.get().parse::<i64>().ok())
        .or_else(|| crate::messages::field(f, "code").parse().ok())
        .unwrap_or_default();
    let msg = crate::messages::field(f, "msg");
    let msg = msg.trim();
    if code == 0 && msg.is_empty() {
        return None;
    }
    let status = match code {
        1000..=1005 => 401,
        1113 | 1302..=1399 => 429,
        1220 => 403,
        1210..=1229 | 1261 | 1301 => 400,
        _ => 502,
    };
    let mut err = json!({"message":if msg.is_empty(){"request failed"}else{msg}});
    if code != 0 {
        err["code"] = code.to_string().into();
    }
    Some((status, json!({"error":err}).to_string().into_bytes()))
}
