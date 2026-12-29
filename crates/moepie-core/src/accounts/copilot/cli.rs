use super::{Auth, Host};
use serde::Deserialize;
use std::{collections::HashMap, fs::File, io::Read, path::Path};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    last_logged_in_user: Option<User>,
    #[serde(default)]
    logged_in_users: Vec<User>,
    #[serde(default)]
    copilot_tokens: HashMap<String, String>,
}

#[derive(Deserialize)]
struct User {
    host: String,
    login: String,
}

/// A CLI credential may stand in only for a saved login on that same GitHub site.
pub fn matching(directory: &Path, host: &Host, saved_user: &str) -> Option<Auth> {
    const LIMIT: u64 = 1 << 20;
    let path = directory.join("config.json");
    if !std::fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let config: Config = serde_json::from_slice(&bytes).ok()?;
    let seat = host.account_name(saved_user);
    config
        .last_logged_in_user
        .iter()
        .chain(&config.logged_in_users)
        .filter(|user| {
            !user.login.is_empty()
                && !user.login.contains('@')
                && Host::parse(&user.host).is_ok_and(|site| site == *host)
                && host.account_name(&user.login).eq_ignore_ascii_case(&seat)
        })
        .find_map(|user| {
            let origin = if host.as_str().is_empty() {
                moepie_protocol::vendor::GITHUB_ORIGIN
            } else {
                user.host.trim_end_matches('/')
            };
            let token = config
                .copilot_tokens
                .get(&format!("{origin}:{}", user.login))?;
            Auth::new(host.clone(), token.clone()).ok()
        })
}
