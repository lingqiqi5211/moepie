//! A plugin is an account transport. The synthetic endpoint is only input to
//! protocol preparation. It must never be sent to an HTTP client.
use crate::{
    Gateway,
    live::Frame,
    plan::{Candidate, Credential},
    send::{Backend, Dispatch, SendError, set_betas, silence_limit},
};
use axum::body::Bytes;
use moepie_core::{
    accounts::AccountKey,
    logins::proxy,
    plugins::{
        ErrorCode, Failure, Snapshot,
        projection::{Projection, Route},
        rpc,
    },
    providers::Provider,
};
use moepie_protocol::Protocol;
use std::sync::Arc;

fn key(c: &Candidate) -> Option<AccountKey> {
    let Credential::Account { id, agent, .. } = &c.credential else {
        return None;
    };
    agent.starts_with("plugin:").then(|| AccountKey {
        provider: c.provider.id.clone(),
        id: id.clone(),
    })
}

pub(super) fn route<'a>(frame: &'a Frame, c: &Candidate) -> Option<Route<'a>> {
    let directory = frame.plugins.as_ref()?;
    let key = key(c)?;
    let name = format!("{}/{}", c.provider.id, c.row.member.model);
    let original = frame
        .generation
        .groups
        .lookup(&name)
        .map_or(&c.row.member.model, |e| &e.original);
    directory.route(&key, original)
}

pub(super) fn provider(frame: &Frame, c: &Candidate) -> Option<Provider> {
    let route = route(frame, c)?;
    let mut p = Provider::account(&c.provider, frame.signatures.clone());
    let (field, path) = match route.model.protocol(&route.target.provider) {
        Protocol::Chat => (&mut p.chat, "/v1/chat/completions"),
        Protocol::Responses => (&mut p.responses, "/v1/responses"),
        Protocol::Messages => (&mut p.anthropic, "/v1/messages"),
        Protocol::Gemini => (&mut p.gemini, "/models"),
    };
    *field = Some(format!("https://plugin.example{path}").parse().ok()?);
    Some(p)
}

fn estimates(id: &str) -> bool {
    matches!(
        id,
        "cursor"
            | "grok"
            | "devin"
            | "kiro"
            | "qoder"
            | "zed"
            | "factory"
            | "zcode"
            | "commandcode-plan"
    )
}

pub(super) struct Call {
    directory: Arc<Projection>,
    key: AccountKey,
    original: String,
    session: String,
    proxy: proxy::Route,
}
impl Call {
    pub fn new(frame: &Frame, c: &Candidate, session: &str) -> Option<Self> {
        let Credential::Account { user, .. } = &c.credential else {
            return None;
        };
        Some(Self {
            directory: frame.plugins.clone()?,
            key: key(c)?,
            original: route(frame, c)?.model.id.clone(),
            session: session.into(),
            proxy: proxy::Route::choose(&c.provider, Some(user), None).ok()?,
        })
    }
    pub fn count(frame: &Frame, c: &Candidate, session: &str) -> Option<Self> {
        let raw = route(frame, c)?.target.provider;
        if estimates(&raw) || estimates(&c.provider.id) {
            return None;
        }
        Self::new(frame, c, session)
    }
    pub fn prepare(self, backend: Backend) -> Option<Backend> {
        let Backend::Http(builder, _) = backend else {
            return None;
        };
        Some(Backend::Plugin(Box::new(Attempt {
            call: self,
            request: builder.build().ok()?,
        })))
    }
    pub async fn send(
        &self,
        g: &Gateway,
        dispatch: &Dispatch<'_>,
        request: &reqwest::Request,
        body: &[u8],
    ) -> Result<reqwest::Response, SendError> {
        let Route {
            host,
            target,
            model,
            ..
        } = self
            .directory
            .route(&self.key, &self.original)
            .ok_or(SendError::Transport)?;
        let url = request.url();
        if url.host_str() != Some("plugin.example") {
            return Err(SendError::Blocked);
        }
        let path = if model.protocol(&target.provider) == Protocol::Gemini {
            "/v1internal:streamGenerateContent".to_owned()
        } else {
            url[url::Position::BeforePath..].to_owned()
        };
        let choice = self.proxy.choice();
        let global = if choice.is_none() {
            tokio::time::timeout_at(dispatch.deadline, self.directory.global_proxy())
                .await
                .map_err(|_| SendError::Timeout)?
        } else {
            None
        };
        let params = rpc::Fetch {
            provider: target.provider.clone(),
            account: target.account.clone(),
            binding: target.binding,
            session: self.session.clone(),
            method: request.method().as_str().into(),
            path,
            proxy: choice.unwrap_or_default().into(),
            global,
            headers: request
                .headers()
                .iter()
                .filter_map(|(k, v)| {
                    let name = k.as_str();
                    if name.starts_with("x-magpie-")
                        || matches!(
                            name,
                            "authorization"
                                | "proxy-authorization"
                                | "x-api-key"
                                | "x-goog-api-key"
                                | "cookie"
                                | "host"
                                | "x-moepie-trail"
                                | "content-length"
                                | "connection"
                                | "transfer-encoding"
                        )
                    {
                        return None;
                    }
                    Some((name.to_owned(), v.to_str().ok()?.to_owned()))
                })
                .collect(),
            ..Default::default()
        }
        .with_model(model);
        if let Some((permit, id, who)) = dispatch.permit {
            permit
                .charge(id, who)
                .await
                .map_err(|_| SendError::Transport)?;
        }
        let reader = g.reader.as_ref().ok_or(SendError::Full)?;
        let reply = host
            .fetch(
                params,
                body,
                |n| reader.reserve_upload(n),
                dispatch.deadline,
            )
            .await
            .map_err(|error| match error {
                rpc::Error::Full => SendError::Full,
                rpc::Error::Host(Failure::Timeout) => SendError::Timeout,
                rpc::Error::Operation(ErrorCode::Proxy) => SendError::Proxy,
                _ => SendError::Transport,
            })?;
        response(reply, host, target.provider, target.account)
    }
}

pub(super) struct Attempt {
    call: Call,
    pub request: reqwest::Request,
}
impl Attempt {
    pub async fn send(
        &self,
        g: &Gateway,
        dispatch: &Dispatch<'_>,
        body: Bytes,
        betas: Option<&[String]>,
    ) -> Result<reqwest::Response, SendError> {
        let mut r = self.request.try_clone().ok_or(SendError::Transport)?;
        if let Some(lines) = betas {
            set_betas(&mut r, lines)?;
        }
        self.call.send(g, dispatch, &r, &body).await
    }
}

#[derive(Clone)]
pub(super) struct Feedback {
    host: Arc<Snapshot>,
    provider: String,
    account: String,
    proof: rpc::SignInProof,
}

impl Feedback {
    fn note(self, said: moepie_core::plugins::SignIn) {
        self.host
            .note_sign_in(self.provider, self.account, said, self.proof);
    }
}

pub(super) fn finish_sign_in(feedback: Option<Feedback>, status: u16, bytes: &[u8]) {
    if let Some(feedback) = feedback
        && let Some(said) = rpc::Advice::default().outcome(status, bytes)
    {
        feedback.note(said);
    }
}

fn response(
    reply: rpc::Response,
    host: &Arc<Snapshot>,
    provider: String,
    account: String,
) -> Result<reqwest::Response, SendError> {
    let status = reply.status;
    let advice = reply.advice;
    let mut out = axum::http::Response::builder().status(status);
    for (name, value) in reply.headers {
        if !matches!(
            name.as_str(),
            "connection" | "transfer-encoding" | "set-cookie" | "proxy-authenticate"
        ) {
            out = out.header(name, value);
        }
    }
    let stream = futures_util::stream::try_unfold(reply.body, |mut body| async move {
        let mut bytes = vec![0; rpc::FRAME];
        let n = body.read(&mut bytes).await?;
        bytes.truncate(n);
        Ok::<_, rpc::Error>((n != 0).then_some((Bytes::from(bytes), body)))
    });
    let converted = out
        .body(reqwest::Body::wrap_stream(stream))
        .map_err(|_| SendError::Transport)?;
    let mut response = silence_limit(converted.into());
    response.extensions_mut().insert(advice);
    if let Some(proof) = reply.proof {
        let feedback = Feedback {
            host: host.clone(),
            provider,
            account,
            proof,
        };
        if status == 401 && advice.sign_in.is_none() {
            response.extensions_mut().insert(feedback);
        } else if let Some(said) = advice.outcome(status, &[]) {
            feedback.note(said);
        }
    }
    Ok(response)
}
