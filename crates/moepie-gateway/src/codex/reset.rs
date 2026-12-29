//! Wire data for Codex rate-limit reset cards. Paid credits are carried
//! separately on the allowance windows.
use moepie_core::{accounts::codex::maintenance::ResetOutcome, clock::Timestamp};
use serde::Deserialize;

pub const USAGE: &str = "/wham/usage";
pub const CARDS: &str = "/wham/rate-limit-reset-credits";
pub const CONSUME: &str = "/wham/rate-limit-reset-credits/consume";

#[derive(Deserialize)]
pub struct Card {
    pub id: String,
    expires_at: Option<String>,
    status: String,
}

impl Card {
    pub fn earliest(body: &[u8], now: Timestamp) -> Option<(Self, Option<Timestamp>)> {
        #[derive(Deserialize)]
        struct List {
            credits: Vec<Card>,
        }
        let list: List = serde_json::from_slice(body).ok()?;
        let mut first: Option<(Self, Option<Timestamp>)> = None;
        for card in list
            .credits
            .into_iter()
            .filter(|c| c.status == "available" && !c.id.is_empty())
        {
            let expires = card
                .expires_at
                .as_deref()
                .and_then(|at| at.parse::<Timestamp>().ok());
            if expires.is_some_and(|at| at <= now) {
                continue;
            }
            if first
                .as_ref()
                .is_none_or(|(_, prev)| match (expires, prev) {
                    (Some(at), Some(old)) => at < *old,
                    (Some(_), None) => true,
                    _ => false,
                })
            {
                first = Some((card, expires));
            }
        }
        first
    }
}

#[derive(Deserialize)]
pub struct Reply {
    pub code: ResetOutcome,
    #[serde(default, rename = "windows_reset")]
    pub windows: u32,
}

pub fn outcome(body: &[u8]) -> Option<Reply> {
    serde_json::from_slice(body).ok()
}
