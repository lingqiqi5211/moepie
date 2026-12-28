//! The URL is data. Neither the browser helper nor a pasted callback issues
//! a request. Claude's own listener handles automatic browser redirects.
use super::location;
use crate::{fs_store, logins::Error};
use moepie_protocol::vendor;
use std::{env, ffi::OsString, fs, path::Path};
use url::Url;

pub(super) const HANDOFF: &str = "MAGPIE_OPENED_URL";
const OPENED: &str = ".opened-url";

fn url(text: &str) -> Result<Url, Error> {
    if text.len() > 16384
        || text
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(Error::Callback);
    }
    let url = Url::parse(text).map_err(|_| Error::Callback)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.as_str() != text
    {
        return Err(Error::Callback);
    }
    Ok(url)
}

fn one(url: &Url, name: &str) -> Result<String, Error> {
    let mut values = url.query_pairs().filter(|(k, _)| k == name);
    let (_, v) = values.next().ok_or(Error::Callback)?;
    if v.is_empty()
        || values.next().is_some()
        || !v.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
    {
        return Err(Error::Callback);
    }
    Ok(v.into_owned())
}

pub struct Link {
    pub address: String,
    redirect: Url,
    state: String,
}

impl Link {
    pub fn parse(text: &str, opened: bool) -> Result<Self, Error> {
        let u = url(text)?;
        if u.scheme() != "https"
            || u.port().is_some()
            || !u.host_str().is_some_and(vendor::claude_authorize)
            || u.path() != "/cai/oauth/authorize"
        {
            return Err(Error::Callback);
        }
        let redirect = url(&one(&u, "redirect_uri")?)?;
        let state = one(&u, "state")?;
        let trusted = if opened {
            redirect.scheme() == "http"
                && matches!(
                    redirect.host_str(),
                    Some("127.0.0.1" | "localhost" | "[::1]")
                )
                && redirect.port().is_some_and(|p| p > 0)
                && redirect.path() == "/callback"
        } else {
            redirect.scheme() == "https"
                && redirect
                    .host_str()
                    .is_some_and(vendor::claude_printed_callback)
                && redirect.port().is_none()
                && redirect.path() == "/oauth/code/callback"
        };
        if !trusted || redirect.query().is_some() {
            return Err(Error::Callback);
        }
        Ok(Self {
            address: text.into(),
            redirect,
            state,
        })
    }

    pub fn port(&self) -> Option<u16> {
        self.redirect.port()
    }
    pub fn same_attempt(&self, other: &Self) -> bool {
        self.state == other.state
    }

    pub fn paste(&self, text: &str) -> Result<String, Error> {
        let raw = text.trim();
        let code = if raw.contains("://") {
            let mut callback = url(raw)?;
            let code = one(&callback, "code")?;
            let state = one(&callback, "state")?;
            callback.set_query(None);
            if callback != self.redirect || state != self.state {
                return Err(Error::Callback);
            }
            code
        } else {
            let (code, state) = raw.split_once('#').ok_or(Error::Callback)?;
            if state != self.state || code.is_empty() || !code.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err(Error::Callback);
            }
            code.to_owned()
        };
        if code.len() > 4096 {
            return Err(Error::Callback);
        }
        Ok(format!("{code}#{}\n", self.state))
    }
}

/// Only called by the CLI before argument diagnostics. A malformed invocation
/// with the private handoff variable set must not print the supplied URL.
pub fn browser(args: &[OsString]) -> Option<bool> {
    let target = env::var_os(HANDOFF)?;
    let take = || -> Option<()> {
        let [arg] = args else {
            return None;
        };
        let text = arg.to_str()?;
        Link::parse(text, true).ok()?;
        let dir = env::var_os("CLAUDE_CONFIG_DIR")?;
        let dir = Path::new(&dir);
        let leaf = dir.file_name()?.to_str()?.strip_prefix("signin-")?;
        if leaf.len() != 43
            || !leaf
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || !dir.is_absolute()
            || !dir.parent()?.ends_with("claude-accounts")
            || dir.canonicalize().ok()? != env::current_dir().ok()?.canonicalize().ok()?
            || dir.join(OPENED) != Path::new(&target)
        {
            return None;
        }
        // The parent created this empty marker in a private directory. Only
        // one helper can consume it, and the destination is always fixed.
        fs::remove_dir(dir.join(".expect-browser")).ok()?;
        if dir.join(OPENED).symlink_metadata().is_ok() {
            return None;
        }
        fs_store::write_atomic(
            &dir.join(OPENED),
            text.as_bytes(),
            fs_store::Access::Private,
        )
        .ok()?;
        Some(())
    };
    Some(take().is_some())
}

pub(super) fn prepare(dir: &Path) -> Result<(), Error> {
    location::create(&dir.join(".expect-browser"))?;
    Ok(())
}

pub(super) fn opened(dir: &Path) -> Result<Option<Link>, Error> {
    let path = dir.join(OPENED);
    let Some(bytes) = fs_store::read(&path).map_err(|_| Error::Storage)? else {
        return Ok(None);
    };
    fs::remove_file(path).map_err(|_| Error::Storage)?;
    Ok(Some(Link::parse(
        std::str::from_utf8(&bytes).map_err(|_| Error::Callback)?,
        true,
    )?))
}
