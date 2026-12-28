//! Shared metadata reads. Distinguish a definitive 404 from an unavailable
//! origin so an interrupted request never becomes a cached negative answer.
use super::super::{
    Store,
    bun::{Runtime, SOURCES},
    npm_version,
};
use serde_json::Value;
use std::io;
use tokio::time::timeout;
use url::Url;

pub(super) fn field<'a>(doc: &'a Value, key: &str) -> &'a str {
    doc[key].as_str().unwrap_or_default()
}

pub(super) fn icon(doc: &Value) -> String {
    let said = field(&doc["magpie"], "icon").trim();
    if said.len() <= 3 << 19
        && ["https://", "data:image/"].iter().any(|prefix| {
            said.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
    {
        said.into()
    } else {
        String::new()
    }
}

pub(super) fn repo_url(repo: &Value) -> String {
    let raw = repo.as_str().unwrap_or_else(|| field(repo, "url"));
    let raw = raw.strip_prefix("git+").unwrap_or(raw);
    let raw = raw.strip_suffix(".git").unwrap_or(raw);
    let Some(base) = SOURCES.repositories.get("github") else {
        return String::new();
    };
    let address = if let Some(rest) = raw.strip_prefix("github:") {
        format!("{base}/{rest}")
    } else if !raw.contains("://") && raw.matches('/').count() == 1 {
        format!("{base}/{raw}")
    } else if let Some(rest) = raw
        .strip_prefix("git://")
        .or_else(|| raw.strip_prefix("ssh://git@"))
    {
        format!("https://{rest}")
    } else {
        raw.into()
    };
    let Ok(url) = Url::parse(&address) else {
        return String::new();
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
    {
        return String::new();
    }
    address
}

pub(super) fn repo_name(address: &str) -> Option<&str> {
    let address = address.split('#').next()?.trim_end_matches('/');
    let base = SOURCES.repositories.get("github")?;
    let www = base.replacen("://", "://www.", 1);
    let name = address.strip_prefix("github:").or_else(|| {
        address
            .strip_prefix(base)
            .or_else(|| address.strip_prefix(&www))?
            .strip_prefix('/')
    })?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    let (owner, repo) = name.split_once('/')?;
    let short = repo.split('/').next()?;
    let value = &name[..owner.len() + 1 + short.len()];
    valid_repo(value).then_some(value)
}

pub(super) fn valid_repo(name: &str) -> bool {
    name.split_once('/').is_some_and(|(a, b)| {
        [a, b].into_iter().all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
    })
}

pub(super) async fn bytes(request: reqwest::RequestBuilder, max: usize) -> io::Result<Vec<u8>> {
    let res = request
        .header("user-agent", "magpie")
        .send()
        .await
        .map_err(|_| io::Error::other("source unavailable"))?;
    match res.status().as_u16() {
        404 => Err(io::ErrorKind::NotFound.into()),
        200 => Runtime::bounded(res, max).await,
        _ => Err(io::Error::other("source unavailable")),
    }
}

pub(super) async fn json(request: reqwest::RequestBuilder, max: usize) -> io::Result<Value> {
    let data = bytes(request, max).await?;
    serde_json::from_slice(&data).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(super) async fn npm(store: &Store, name: &str, suffix: &str, max: usize) -> io::Result<Value> {
    let registry = store.package_registry(name).await?;
    let rt = &store.runtime;
    let get = async |base: &str, token: Option<&str>| {
        let mut req = rt.client.get(format!("{base}/{suffix}"));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        json(req, max).await
    };
    let private = get(&registry.base, registry.token.as_deref());
    if !registry.mirror {
        return private.await;
    }
    let direct = get(&rt.sources.npm, None);
    tokio::pin!(private, direct);
    tokio::select! {
        biased;
        value = &mut direct => match value {
            Ok(value) => Ok(value),
            Err(err) => private.await.map_err(|_| err),
        },
        copy = &mut private => match copy {
            Err(_) => direct.await,
            Ok(copy) => match timeout(super::GRACE, direct).await {
                Ok(Ok(value)) if !npm_version::newer(field(&copy,"version"), field(&value,"version")) => Ok(value),
                _ => Ok(copy),
            }
        }
    }
}

pub(super) async fn dist(store: &Store, name: &str) -> io::Result<Option<Value>> {
    let rt = &store.runtime;
    if !name.starts_with("@magpie-community/") || rt.sources.dist.is_empty() {
        return Ok(None);
    }
    let mut doc = json(
        rt.client.get(format!("{}/index.json", rt.sources.dist)),
        16 << 20,
    )
    .await?;
    let packages = doc["packages"]
        .as_object_mut()
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok(packages.remove(name))
}

pub(super) async fn latest(store: &Store, name: &str) -> io::Result<Value> {
    let suffix = format!("{}/latest", name.replace('/', "%2F"));
    let result = npm(store, name, &suffix, 1 << 20).await?;
    if field(&result, "version").is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(result)
}
