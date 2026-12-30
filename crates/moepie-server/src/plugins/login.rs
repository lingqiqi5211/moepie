//! Trusted callers hold one attempt by ownership. Bun stages and saves the
//! credential. Neither the attempt handles nor the raw slots reach callers.
use super::*;
use moepie_core::{
    accounts::AccountKey,
    logins::{Error, proxy::Route},
    plugins::{
        ErrorCode, Failure, Snapshot,
        rpc::{
            self, Target,
            login::{Callback, Challenge, ConfigRevision, Form, Method, Prepared, Question},
        },
    },
};
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{Instant, timeout_at};

const OPEN: Duration = Duration::from_secs(15 * 60);
const STEP: Duration = Duration::from_secs(45);
const CANCEL: Duration = Duration::from_secs(2);

type Answers = BTreeMap<String, String>;

pub enum LoginTarget {
    New(String),
    Existing(AccountKey),
}
impl LoginTarget {
    fn provider(&self) -> &str {
        match self {
            Self::New(provider) => provider,
            Self::Existing(account) => &account.provider,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error(transparent)]
    Login(#[from] Error),
    #[error("plugin sign-in storage did not confirm the result")]
    Unconfirmed,
}

pub struct LoginPage {
    pub method: Method,
    pub url: String,
    pub opened: bool,
    pub paste: bool,
    pub expires: u64,
    pub instructions: String,
}

pub(super) struct Bound {
    host: Arc<Snapshot>,
    target: Target,
    spec: String,
    config: ConfigRevision,
    methods: Vec<rpc::Method>,
}

impl Bound {
    async fn inspect(
        runtime: Arc<Runtime>,
        scope: Arc<LoginTarget>,
        revision: String,
        end: Instant,
    ) -> Result<Self, Error> {
        let (mut bound, clients) = timeout_at(
            end,
            tokio::task::spawn_blocking(move || {
                let config = ConfigRevision::read(&runtime.root).map_err(|_| Error::Storage)?;
                runtime.reload().map_err(|_| Error::Revision)?;
                Self::resolve(&runtime, &runtime.pin(), &scope, &revision, config)
            }),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Unavailable)??;
        if bound.target.proxy.is_empty() {
            timeout_at(end, clients.ready_plugin_proxy())
                .await
                .map_err(|_| Error::Timeout)?;
            bound.target.global = Some(clients.plugin_proxy_policy());
        }
        Ok(bound)
    }

    pub(super) fn resolve(
        runtime: &Runtime,
        frame: &crate::live::Frame,
        scope: &LoginTarget,
        revision: &str,
        config: ConfigRevision,
    ) -> Result<(Self, Arc<Clients>), Error> {
        let original = Self::select(runtime, frame, scope, revision, config)?;
        if !frame.plugins.changed() {
            return Ok((original, frame.connections.clients.clone()));
        }

        // The worker can finish a routine relist after we pin the frame.
        // Re-read once, before any RPC. Never follow a replacement session,
        // method or credential, especially when the operation is sign-out.
        runtime.reload().map_err(|_| Error::Revision)?;
        let latest = runtime.pin();
        let current = Self::select(runtime, &latest, scope, revision, original.config.clone())?;
        if latest.plugins.changed() || !original.same(&current) {
            return Err(Error::Revision);
        }
        Ok((current, latest.connections.clients.clone()))
    }

    fn select(
        runtime: &Runtime,
        frame: &crate::live::Frame,
        scope: &LoginTarget,
        revision: &str,
        config: ConfigRevision,
    ) -> Result<Self, Error> {
        let id = scope.provider();
        let channel = frame.generation.providers.get(id).ok_or(Error::Missing)?;
        if channel.revision() != revision || !channel.enabled {
            return Err(Error::Revision);
        }
        let projection = frame
            .plugins
            .projection
            .as_ref()
            .ok_or(Error::Unavailable)?;
        let (host, raw) = projection.login_provider(id).ok_or(Error::Unavailable)?;
        let (mut target, user) = match scope {
            LoginTarget::New(_) => (
                Target {
                    provider: raw.id.clone(),
                    account: String::new(),
                    binding: String::new(),
                    proxy: String::new(),
                    global: None,
                },
                None,
            ),
            LoginTarget::Existing(key) => {
                if key.id.is_empty() {
                    return Err(Error::Missing);
                }
                let (owner, target) = projection.target(key).ok_or(Error::Conflict)?;
                if !Arc::ptr_eq(host, owner) {
                    return Err(Error::Conflict);
                }
                let rows = projection
                    .accounts()
                    .and_then(|s| s.accounts.get(id))
                    .ok_or(Error::Conflict)?;
                let login = rows
                    .iter()
                    .find(|r| r.login.key == *key)
                    .ok_or(Error::Conflict)?;
                (target, Some(login.login.user.as_str()))
            }
        };
        let route = Route::choose(channel, user, None)?;
        target.proxy = route.choice().unwrap_or_default().to_owned();
        let publication = frame
            .plugins
            .publication
            .as_ref()
            .ok_or(Error::Unavailable)?;
        if !publication
            .origin
            .current(&runtime.plugins)
            .map_err(|_| Error::Storage)?
            || ConfigRevision::read(&runtime.root).map_err(|_| Error::Storage)? != config
        {
            return Err(Error::Revision);
        }
        Ok(Self {
            host: host.clone(),
            target,
            spec: raw.spec.clone(),
            config,
            methods: raw.methods.clone(),
        })
    }

    fn same(&self, other: &Self) -> bool {
        self.host.same_generation(&other.host)
            && self.spec == other.spec
            && self.methods == other.methods
            && self.config == other.config
            && self.target.provider == other.target.provider
            && self.target.account == other.target.account
            && self.target.binding == other.target.binding
            && self.target.proxy == other.target.proxy
            && self.target.global == other.target.global
    }
}

fn problem(error: rpc::Error) -> Error {
    match error {
        rpc::Error::Host(Failure::Timeout) => Error::Timeout,
        rpc::Error::Host(Failure::Busy) | rpc::Error::Full => Error::Busy,
        rpc::Error::Operation(ErrorCode::AuthBusy) => Error::AuthBusy,
        rpc::Error::Operation(ErrorCode::AuthLegacy) => Error::AuthLegacy,
        rpc::Error::Operation(ErrorCode::AuthUnsupported) => Error::AuthUnsupported,
        rpc::Error::Operation(ErrorCode::AccountChanged) => Error::Conflict,
        rpc::Error::Operation(ErrorCode::InvalidRequest) => Error::Callback,
        rpc::Error::Operation(ErrorCode::Proxy) => Error::Proxy,
        rpc::Error::Operation(ErrorCode::Refused) => Error::Refused,
        rpc::Error::Operation(ErrorCode::Cancelled) => Error::Canceled,
        _ => Error::Unavailable,
    }
}

fn write_error(error: rpc::Error) -> LoginError {
    match error {
        rpc::Error::Host(
            Failure::Timeout | Failure::Stopped | Failure::Exit | Failure::Protocol,
        )
        | rpc::Error::Operation(ErrorCode::Interrupted | ErrorCode::AuthUnknown) => {
            LoginError::Unconfirmed
        }
        _ => problem(error).into(),
    }
}

enum Stage {
    Form,
    Authorized(String),
    Prepared(String),
    Closed,
}

/// A capability for the trusted caller that initiated this attempt. Keep it in
/// that session. Dropping it cancels pending work without publishing a result.
pub struct Login {
    runtime: Arc<Runtime>,
    scope: Arc<LoginTarget>,
    revision: String,
    source: Bound,
    end: Instant,
    form: Form,
    stage: Stage,
}

impl Runtime {
    /// Allocate a private attempt for an original method index. `revision` is
    /// the provider revision shown to the initiating caller.
    pub async fn plugin_login(
        self: &Arc<Self>,
        target: LoginTarget,
        revision: &str,
        index: u32,
    ) -> Result<Login, Error> {
        let scope = Arc::new(target);
        let source = Bound::inspect(
            self.clone(),
            scope.clone(),
            revision.into(),
            Instant::now() + STEP,
        )
        .await?;
        let method = source.methods.get(index as usize).ok_or(Error::Missing)?;
        let attempt = match method.kind.as_str() {
            "api" => None,
            "oauth" => Some(source.host.pi_attempt().map_err(problem)?),
            _ => return Err(Error::Unavailable),
        };
        let form = Form {
            provider: source.target.provider.clone(),
            account: source.target.account.clone(),
            binding: source.target.binding.clone(),
            proxy: source.target.proxy.clone(),
            global: source.target.global.clone(),
            index,
            attempt,
            inputs: Answers::new(),
        };
        Ok(Login {
            runtime: self.clone(),
            scope,
            revision: revision.into(),
            source,
            end: Instant::now() + OPEN,
            form,
            stage: Stage::Form,
        })
    }

    pub async fn plugin_sign_out(
        self: &Arc<Self>,
        account: AccountKey,
        revision: &str,
    ) -> Result<(), LoginError> {
        let end = Instant::now() + STEP;
        let bound = Bound::inspect(
            self.clone(),
            Arc::new(LoginTarget::Existing(account)),
            revision.into(),
            end,
        )
        .await?;
        bound
            .host
            .sign_out_checked(bound.target, bound.config, end)
            .await
            .map_err(write_error)
    }
}

impl Login {
    fn step_end(&self) -> Instant {
        self.end.min(Instant::now() + STEP)
    }

    async fn check(&self, end: Instant) -> Result<(), Error> {
        if Instant::now() >= self.end {
            return Err(Error::Expired);
        }
        let current = Bound::inspect(
            self.runtime.clone(),
            self.scope.clone(),
            self.revision.clone(),
            end,
        )
        .await?;
        self.source
            .same(&current)
            .then_some(())
            .ok_or(Error::Conflict)
    }

    fn input(&self, inputs: Answers) -> Result<Form, Error> {
        if !matches!(self.stage, Stage::Form) {
            return Err(Error::Conflict);
        }
        Ok(Form {
            inputs,
            ..self.form.clone()
        })
    }

    pub async fn prompt(&self, inputs: Answers) -> Result<Option<Question>, Error> {
        let form = self.input(inputs)?;
        let end = self.step_end();
        self.check(end).await?;
        self.source.host.prompt(form, end).await.map_err(problem)
    }

    pub async fn validate(
        &self,
        inputs: Answers,
        field: String,
        value: String,
    ) -> Result<bool, Error> {
        let form = self.input(inputs)?;
        let end = self.step_end();
        self.check(end).await?;
        self.source
            .host
            .validate(form, field, value, end)
            .await
            .map_err(problem)
    }

    pub async fn authorize(&mut self, inputs: Answers) -> Result<LoginPage, Error> {
        let form = self.input(inputs)?;
        let end = self.step_end();
        self.check(end).await?;
        let Challenge {
            handle,
            method,
            url,
            opened,
            paste,
            expires,
            instructions,
        } = self
            .source
            .host
            .authorize(form, end)
            .await
            .map_err(problem)?;
        self.stage = Stage::Authorized(handle);
        let left = (UNIX_EPOCH + Duration::from_millis(expires))
            .duration_since(SystemTime::now())
            .map_err(|_| Error::Expired)?;
        self.end = self.end.min(Instant::now() + left);
        Ok(LoginPage {
            method,
            url,
            opened,
            paste,
            expires,
            instructions,
        })
    }

    pub async fn callback(&mut self, url: Option<String>) -> Result<(), Error> {
        let Stage::Authorized(handle) = &self.stage else {
            return Err(Error::Conflict);
        };
        self.check(self.step_end()).await?;
        let reply = url.map_or(Callback::Auto, Callback::CallbackUrl);
        let ready = self
            .source
            .host
            .callback(handle.clone(), reply, self.end)
            .await
            .map_err(problem)?;
        self.prepared(ready).await
    }

    pub async fn api_key(&mut self, inputs: Answers, key: String) -> Result<(), Error> {
        let form = self.input(inputs)?;
        let end = self.step_end();
        self.check(end).await?;
        let ready = self
            .source
            .host
            .api_key(form, key, end)
            .await
            .map_err(problem)?;
        self.prepared(ready).await
    }

    async fn prepared(&mut self, ready: Prepared) -> Result<(), Error> {
        self.stage = Stage::Prepared(ready.handle);
        if matches!(self.scope.as_ref(), LoginTarget::Existing(_))
            && self.source.target.account != ready.account
        {
            self.discard().await?;
            return Err(Error::Conflict);
        }
        Ok(())
    }

    /// Commit consumes the capability. A timeout after sending can leave the
    /// result unknown, so it never reports that the write was canceled.
    pub async fn commit(mut self) -> Result<(), LoginError> {
        let end = self.step_end();
        self.check(end).await?;
        let Stage::Prepared(handle) = &self.stage else {
            return Err(Error::Conflict.into());
        };
        self.source
            .host
            .commit_login_checked(handle.clone(), self.source.config.clone(), end)
            .await
            .map_err(write_error)?;
        self.stage = Stage::Closed;
        Ok(())
    }

    pub async fn cancel(mut self) -> Result<(), Error> {
        self.discard().await
    }

    fn close(&mut self) -> Option<String> {
        match std::mem::replace(&mut self.stage, Stage::Closed) {
            Stage::Form => self.form.attempt.take(),
            Stage::Authorized(handle) | Stage::Prepared(handle) => Some(handle),
            Stage::Closed => None,
        }
    }

    async fn discard(&mut self) -> Result<(), Error> {
        let started = !matches!(self.stage, Stage::Form);
        if let Some(handle) = self.close() {
            match self
                .source
                .host
                .cancel_login(handle, Instant::now() + CANCEL)
                .await
            {
                Err(rpc::Error::Operation(ErrorCode::InvalidState)) if !started => (),
                result => result.map_err(problem)?,
            }
        }
        Ok(())
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        if let Some(handle) = self.close()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let host = self.source.host.clone();
            runtime.spawn(async move {
                let _ = host.cancel_login(handle, Instant::now() + CANCEL).await;
            });
        }
    }
}
