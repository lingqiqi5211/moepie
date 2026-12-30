//! Private OpenCode login operations on a single host generation. The caller
//! owns session and revision checks. No credential is returned on success.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

// Fixed paths shared with the Bun login write guard. Missing files are distinct
// from unreadable files, including dangling links. No credentials are opened.
const INPUTS: [&str; 5] = [
    "plugins.json",
    "plugins.json.bak",
    "settings.json",
    "v2/providers.json",
    "v2/gateway.json",
];
const CONFIG_LIMIT: u64 = 8 << 20;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConfigRevision([Option<String>; INPUTS.len()]);

impl ConfigRevision {
    pub fn read(root: &Path) -> io::Result<Self> {
        let mut values: [Option<String>; INPUTS.len()] = Default::default();
        for (slot, name) in std::iter::zip(&mut values, INPUTS) {
            *slot = fingerprint(&root.join(name))?;
        }
        Ok(Self(values))
    }
}

fn fingerprint(path: &Path) -> io::Result<Option<String>> {
    if let Err(error) = fs::symlink_metadata(path) {
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let invalid = || io::Error::other("invalid plugin login configuration file");
    let stat = fs::metadata(path)?;
    if !stat.is_file() || stat.len() > CONFIG_LIMIT {
        return Err(invalid());
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut file = file.take(CONFIG_LIMIT + 1);
    let mut bytes = [0; 16 << 10];
    let mut digest = Sha256::new();
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        digest.update(&bytes[..n]);
    }
    if file.limit() == 0 {
        return Err(invalid());
    }
    Ok(Some(format!("{:x}", digest.finalize())))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteGuard {
    pub(in crate::plugins) config: ConfigRevision,
    pub(in crate::plugins) before: u64,
}
impl WriteGuard {
    fn new(config: ConfigRevision, end: Instant) -> Result<Self> {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Failure::Timeout.into());
        }
        let before = SystemTime::now()
            .checked_add(left)
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .and_then(|at| at.as_millis().try_into().ok())
            .ok_or(Failure::Timeout)?;
        Ok(Self { config, before })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    pub provider: String,
    /// Empty account and binding together start a new login.
    pub account: String,
    pub binding: String,
    pub proxy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<ProxyPolicy>,
    pub index: u32,
    pub inputs: BTreeMap<String, String>,
    /// The backend retains this alongside its session and target. Never accept
    /// an attempt handle from a public form or a browser callback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    #[serde(rename = "type")]
    pub kind: String,
    pub key: String,
    pub message: String,
    pub placeholder: String,
    pub options: Vec<Choice>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub label: String,
    pub value: String,
    pub hint: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Method {
    Auto,
    Code,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Callback {
    Auto,
    /// Private CLI / plugin input only. Management accepts CallbackUrl only.
    Code(String),
    CallbackUrl(String),
}

pub struct Challenge {
    pub handle: String,
    pub method: Method,
    pub url: String,
    pub opened: bool,
    pub paste: bool,
    pub expires: u64,
    pub instructions: String,
}

pub struct Prepared {
    pub handle: String,
    /// Internal slot chosen after comparing account identities. Check the
    /// selected workspace and provider revision before committing the handle.
    pub account: String,
}

fn prepared(frame: FromHost) -> Option<Prepared> {
    match frame {
        FromHost::Prepared {
            handle, account, ..
        } => Some(Prepared { handle, account }),
        _ => None,
    }
}

fn ack(frame: FromHost) -> Option<()> {
    matches!(frame, FromHost::Ack { .. }).then_some(())
}

impl Snapshot {
    /// Issue once for a Pi conversation, including all of its questions.
    pub fn pi_attempt(&self) -> Result<String> {
        let pid = self.pid.ok_or(Failure::Stopped)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Failure::Stopped)?
            .as_millis();
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| Failure::Stopped)?;
        Ok(format!(
            "pi-{pid}-{now}-{:032x}",
            u128::from_be_bytes(nonce)
        ))
    }

    async fn login<T>(
        &self,
        end: Instant,
        request: impl FnOnce(Version, Id) -> ToHost,
        decode: impl FnOnce(FromHost) -> Option<T>,
    ) -> Result<T> {
        let (channel, _) = self.rpc.as_ref().ok_or(Failure::Stopped)?;
        channel.logins.store(true, Ordering::Release);
        tokio::select! {
            biased;
            _ = channel.closed() => Err(Failure::Stopped.into()),
            value = self.ask(end, request, decode) => value,
        }
    }

    pub async fn prompt(&self, params: Form, end: Instant) -> Result<Option<Question>> {
        self.login(
            end,
            |v, id| ToHost::Prompt { v, id, params },
            |reply| match reply {
                FromHost::Prompt { question, .. } => Some(question),
                _ => None,
            },
        )
        .await
    }

    pub async fn validate(
        &self,
        params: Form,
        field: String,
        value: String,
        end: Instant,
    ) -> Result<bool> {
        self.login(
            end,
            |v, id| ToHost::Validate {
                v,
                id,
                params,
                field,
                value,
            },
            |reply| match reply {
                FromHost::Validated { valid, .. } => Some(valid),
                _ => None,
            },
        )
        .await
    }

    pub async fn authorize(&self, params: Form, end: Instant) -> Result<Challenge> {
        self.login(
            end,
            |v, id| ToHost::Authorize { v, id, params },
            |reply| match reply {
                FromHost::Challenge {
                    handle,
                    method,
                    url,
                    opened,
                    paste,
                    expires,
                    instructions,
                    ..
                } => Some(Challenge {
                    handle,
                    method,
                    url,
                    opened,
                    paste,
                    expires,
                    instructions,
                }),
                _ => None,
            },
        )
        .await
    }

    pub async fn api_key(&self, params: Form, key: String, end: Instant) -> Result<Prepared> {
        self.login(end, |v, id| ToHost::ApiKey { v, id, params, key }, prepared)
            .await
    }

    pub async fn callback(
        &self,
        handle: String,
        reply: Callback,
        end: Instant,
    ) -> Result<Prepared> {
        self.login(
            end,
            |v, id| ToHost::Callback {
                v,
                id,
                handle,
                reply,
            },
            prepared,
        )
        .await
    }

    pub async fn commit_login(&self, handle: String, end: Instant) -> Result<String> {
        self.save_login(handle, None, end).await
    }

    pub async fn commit_login_checked(
        &self,
        handle: String,
        config: ConfigRevision,
        end: Instant,
    ) -> Result<String> {
        self.save_login(handle, Some(WriteGuard::new(config, end)?), end)
            .await
    }

    async fn save_login(
        &self,
        handle: String,
        guard: Option<WriteGuard>,
        end: Instant,
    ) -> Result<String> {
        self.login(
            end,
            |v, id| ToHost::CommitLogin {
                v,
                id,
                handle,
                guard,
            },
            |reply| match reply {
                FromHost::Saved { account, .. } => Some(account),
                _ => None,
            },
        )
        .await
    }

    pub async fn cancel_login(&self, handle: String, end: Instant) -> Result<()> {
        self.login(end, |v, id| ToHost::CancelLogin { v, id, handle }, ack)
            .await
    }

    pub async fn sign_out(&self, params: Target, end: Instant) -> Result<()> {
        self.remove_login(params, None, end).await
    }

    pub async fn sign_out_checked(
        &self,
        params: Target,
        config: ConfigRevision,
        end: Instant,
    ) -> Result<()> {
        self.remove_login(params, Some(WriteGuard::new(config, end)?), end)
            .await
    }

    async fn remove_login(
        &self,
        params: Target,
        guard: Option<WriteGuard>,
        end: Instant,
    ) -> Result<()> {
        self.login(
            end,
            |v, id| ToHost::SignOut {
                v,
                id,
                params,
                guard,
            },
            ack,
        )
        .await
    }
}
