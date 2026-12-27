//! Private OpenCode login operations on a single host generation. The caller
//! owns session and revision checks. No credential is returned on success.
use super::*;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    pub provider: String,
    /// Empty account and binding together start a new login.
    pub account: String,
    pub binding: String,
    pub proxy: String,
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
        self.login(
            end,
            |v, id| ToHost::CommitLogin { v, id, handle },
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
        self.login(end, |v, id| ToHost::SignOut { v, id, params }, ack)
            .await
    }
}
