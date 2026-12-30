use super::{Saved, Token, Track, put};
use crate::{accounts::SavedLogin, clock::Timestamp, logins::Error, providers::JsonFields};
use serde::Deserialize;
use serde_json::value::{RawValue, to_raw_value};

#[derive(Deserialize)]
pub struct LegacyGrant {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    expires_in: i64,
}

impl LegacyGrant {
    pub fn apply(self, row: &SavedLogin, now: Timestamp) -> Result<Token, Error> {
        let previous = Saved::read(row)?.renewable(row, now)?;
        if previous.track() != Track::Legacy {
            return Err(Error::Conflict);
        }
        if self.access_token.is_empty() || !self.access_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Refused);
        }
        let mut next = previous.auth().clone();
        next.access_token = self.access_token;
        next.expiry_ms = self
            .expires_in
            .checked_mul(1_000)
            .filter(|duration| *duration > 0)
            .and_then(|duration| now.as_millisecond().checked_add(duration))
            .filter(|ms| Timestamp::from_millisecond(*ms).is_ok())
            .ok_or(Error::Refused)?;
        if !self.refresh_token.is_empty() {
            next.refresh_token = self.refresh_token;
        }
        next.as_token(&row.login.user, &row.login.plan, now)
    }
}

impl Token {
    /// Both the CLI and a registered OAuth client update the exact legacy
    /// row checked out before renewal. The store repeats the check on write.
    pub fn legacy_patch(&self, row: &SavedLogin, now: Timestamp) -> Result<Box<RawValue>, Error> {
        let previous = Saved::read(row)?.renewable(row, now)?;
        if previous.track() != Track::Legacy || !self.user().eq_ignore_ascii_case(&row.login.user) {
            return Err(Error::Conflict);
        }
        let next = self.auth();
        if self.track() != Track::Legacy
            || !self.live_at(now)
            || !next.access_token.bytes().all(|b| b.is_ascii_graphic())
            || !next.refresh_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Refused);
        }
        let fields: JsonFields =
            serde_json::from_str(row.record.get()).map_err(|_| Error::Storage)?;
        let raw = fields.get("auth").ok_or(Error::Storage)?;
        let mut auth: JsonFields = serde_json::from_str(raw.get()).map_err(|_| Error::Storage)?;
        if next.refresh_token != previous.auth().refresh_token {
            put(&mut auth, "refresh_token", &next.refresh_token)?;
        }
        put(&mut auth, "access_token", &next.access_token)?;
        put(&mut auth, "expiry_date", next.expiry_ms)?;
        to_raw_value(&auth).map_err(|_| Error::Storage)
    }
}
