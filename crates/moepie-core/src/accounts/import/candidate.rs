use super::{
    Issue, Provider,
    parse::{Entry, text},
};
use crate::{
    accounts::{Error, claude, codex},
    clock::Timestamp,
};
use serde_json::{Value, json};
// The first token identifies a repeated import. Claude's access token can
// also expose conflicting owners, but can stay the same across a rotation.
pub(super) fn credential_keys(provider: Provider, row: &Value) -> (&str, Option<&str>) {
    let auth = &row["auth"];
    match provider {
        Provider::Codex => (text(&auth["tokens"], &["access_token"]), None),
        Provider::Claude => {
            let oauth = &auth["claudeAiOauth"];
            let access = text(oauth, &["accessToken"]);
            (
                text(oauth, &["refreshToken"]),
                (!access.is_empty()).then_some(access),
            )
        }
    }
}

pub(super) struct Candidate {
    pub seat: String,
    pub patch: Value,
    pub alias: String,
}

impl Candidate {
    pub fn new(provider: Provider, entry: Entry<'_>, now: Timestamp) -> Result<Self, Issue> {
        if entry.access.is_empty() {
            return Err(Issue::MissingCredential);
        }
        if [entry.access, entry.refresh, entry.id_token]
            .iter()
            .any(|token| !token.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(Issue::InvalidEntry);
        }
        match provider {
            Provider::Codex => Self::codex(entry, now),
            Provider::Claude => Self::claude(entry, now),
        }
    }

    fn codex(entry: Entry<'_>, now: Timestamp) -> Result<Self, Issue> {
        if entry.id_token.is_empty() {
            return Err(Issue::MissingIdentity);
        }
        let raw = json!({"auth_mode":"chatgpt", "tokens":{
            "id_token":entry.id_token, "access_token":entry.access, "account_id":entry.account
        }});
        let bytes = serde_json::to_vec(&raw).map_err(|_| Issue::InvalidEntry)?;
        let auth = codex::Auth::parse(&bytes).map_err(|_| Issue::MissingIdentity)?;
        let (owner, _) = auth.seat.split_once('\n').ok_or(Issue::MissingIdentity)?;
        if !email(owner) || !entry.email.is_empty() && !owner.eq_ignore_ascii_case(entry.email) {
            return Err(Issue::IdentityConflict);
        }
        if auth.expires.is_some_and(|expires| expires <= now) {
            return Err(Issue::Expired);
        }
        let mut patch = raw;
        patch["tokens"]["account_id"] = json!(auth.account_id);
        Ok(Self {
            patch: json!({"agent":codex::ID,"id":codex::local_id(&auth.seat),"user":auth.user,
                "plan":auth.plan,"auth":patch,"accessOnly":true,"seen":now.to_string(),"on":true}),
            seat: auth.seat,
            alias: String::new(),
        })
    }

    fn claude(entry: Entry<'_>, now: Timestamp) -> Result<Self, Issue> {
        if !email(entry.email) {
            return Err(Issue::MissingIdentity);
        }
        if entry.refresh.is_empty() {
            return Err(Issue::MissingCredential);
        }
        if [
            entry.account,
            entry.organization,
            entry.organization_name,
            entry.subscription,
        ]
        .iter()
        .any(|s| !display(s))
        {
            return Err(Issue::InvalidEntry);
        }
        let scopes = if entry.scopes.is_empty() {
            vec![
                "user:inference",
                "user:profile",
                "user:sessions:claude_code",
                "user:mcp_servers",
            ]
        } else {
            entry
                .scopes
                .into_iter()
                .filter(|scope| display(scope))
                .collect()
        };
        let auth = json!({"claudeAiOauth":{
            "accessToken":entry.access,"refreshToken":entry.refresh,"expiresAt":entry.expires_at.unwrap_or(1),
            "scopes":scopes,"subscriptionType":entry.subscription
        }});
        let profile = json!({"emailAddress":entry.email,"accountUuid":entry.account,
            "organizationUuid":entry.organization,"organizationName":entry.organization_name});
        let (mut patch, seat) = claude::import_record(auth, profile).map_err(account_issue)?;
        patch["seen"] = json!(now.to_string());
        patch["on"] = json!(true);
        let alias = if display(entry.alias)
            && ![entry.access, entry.refresh, entry.id_token].contains(&entry.alias)
        {
            entry.alias.to_owned()
        } else {
            String::new()
        };
        Ok(Self { patch, seat, alias })
    }
}

fn account_issue(error: Error) -> Issue {
    match error {
        Error::Conflict => Issue::IdentityConflict,
        _ => Issue::InvalidEntry,
    }
}

fn display(s: &str) -> bool {
    s.len() <= 512 && !s.chars().any(char::is_control)
}

fn email(s: &str) -> bool {
    display(s)
        && !s.chars().any(char::is_whitespace)
        && s.split_once('@')
            .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty() && !host.contains('@'))
}
