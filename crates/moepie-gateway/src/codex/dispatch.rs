//! A signed attempt uses the pinned network and the runner's permit/deadline.
use super::{
    Failure,
    host::{Checkout, Loopback, Refresh, Signed},
    limits, upstream,
};
use crate::{
    Gateway,
    send::{Dispatch, SendError},
};
use axum::http::{Response as Http, StatusCode};
use reqwest::{Request, Response, Url};

pub(crate) enum Attempt {
    Codex(upstream::Prepared, String, Option<Box<Checkout>>),
    Http(Request),
    Google {
        request: Request,
        proxy: Option<String>,
        loopback: Option<Loopback>,
        project: String,
        unified: bool,
        wire: String,
    },
    Copilot(
        Request,
        Box<crate::copilot::Turn>,
        moepie_protocol::Protocol,
    ),
    Refresh(Url, Refresh),
}

impl Attempt {
    pub fn url(&self) -> &Url {
        match self {
            Self::Codex(p, ..) => p.request.url(),
            Self::Google { request: r, .. } | Self::Http(r) | Self::Copilot(r, ..) => r.url(),
            Self::Refresh(url, _) => url,
        }
    }
    /// The retry body is already in wire form. Replace credentials only for
    /// the same adapter and account, without restoring removed parameters.
    pub(crate) fn renew(
        &mut self,
        c: &crate::plan::Candidate,
        signed: Signed,
        body: &[u8],
    ) -> Result<(), upstream::Error> {
        use super::host::Login;
        let (req, token) = match (self, signed.login) {
            (
                Self::Codex(p, _, current),
                Login::ChatGpt {
                    id,
                    token,
                    account,
                    version,
                    platform,
                    ..
                },
            ) if upstream::agent(c, &id)? == "codex" => {
                let login = upstream::Login {
                    id: &id,
                    token: &token,
                    account: &account,
                    version: &version,
                    platform: &platform,
                };
                match (&*current, &signed.codex) {
                    (Some(a), Some(b)) if a.key == b.key && a.observed.seat == b.observed.seat => {}
                    (None, None) => (),
                    _ => return Err(upstream::Error::Credential),
                }
                upstream::sign(p.request.headers_mut(), &login, body)?;
                *current = signed.codex;
                return Ok(());
            }
            (Self::Copilot(req, prior, dest), Login::Copilot(turn))
                if c.provider.id == crate::copilot::ID
                    && prior.model == turn.model
                    && turn.apis.contains(dest) =>
            {
                *req = turn
                    .request(*dest, body.to_vec())
                    .map_err(|_| upstream::Error::Credential)?;
                **prior = turn;
                return Ok(());
            }
            (Self::Http(req), Login::OpenAi { id, token })
                if upstream::agent(c, &id)? == "codex" =>
            {
                (req, token)
            }
            (Self::Http(req), Login::Vertex { token }) if c.provider.is_vertex() => (req, token),
            // The project is embedded in the body. A replacement token must
            // still belong to the same project and Google API as that body.
            (
                Self::Google {
                    request: req,
                    proxy: prior,
                    project: original,
                    unified: was_unified,
                    wire: sent,
                    ..
                },
                Login::Google {
                    id,
                    token,
                    proxy,
                    project,
                    unified,
                    wire,
                    ..
                },
            ) if *prior == proxy
                && *original == project
                && *was_unified == unified
                && (wire.is_empty() || *sent == wire)
                && matches!(upstream::agent(c, &id)?, "gemini" | "antigravity") =>
            {
                (req, token)
            }
            _ => return Err(upstream::Error::Credential),
        };
        req.headers_mut()
            .insert("authorization", upstream::bearer(&token)?);
        Ok(())
    }
    pub(crate) fn checkout(&self) -> Option<&Checkout> {
        match self {
            Self::Codex(_, _, checkout) => checkout.as_deref(),
            _ => None,
        }
    }
    pub fn bytes(&self) -> &[u8] {
        let req = match self {
            Self::Codex(p, ..) => {
                if let Some(body) = p.plain() {
                    return body;
                }
                &p.request
            }
            Self::Http(r) | Self::Google { request: r, .. } | Self::Copilot(r, ..) => r,
            Self::Refresh(..) => return &[],
        };
        req.body()
            .and_then(reqwest::Body::as_bytes)
            .unwrap_or_default()
    }
    pub async fn send(
        &self,
        g: &Gateway,
        d: &Dispatch<'_>,
        body: axum::body::Bytes,
        betas: Option<&[String]>,
    ) -> Result<Response, SendError> {
        let replace = |r: &Request| {
            let mut request = r.try_clone().ok_or(SendError::Transport)?;
            *request.body_mut() = Some(body.clone().into());
            Ok::<_, SendError>(request)
        };
        match self {
            Self::Refresh(_, err) => match err {
                Refresh::Revoked => Ok(Http::builder().status(StatusCode::UNAUTHORIZED)
                    .header("content-type", "application/json")
                    .body(reqwest::Body::from(r#"{"error":{"message":"Sign-in was revoked. Sign in again.","code":"token_revoked"}}"#)).unwrap().into()),
                // Signing failed before dispatch. Only a sent request can
                // consume the provider's first-token budget.
                Refresh::Timeout | Refresh::Unavailable => Err(SendError::Transport),
                Refresh::Blocked => Err(SendError::Blocked),
            },
            Self::Http(r) => {
                let mut req = replace(r)?;
                if let Some(lines) = betas {
                    crate::send::set_betas(&mut req, lines)?;
                }
                d.execute(&g.client, req, None).await
            }
            Self::Google { request: r, proxy, loopback, .. } => {
                let mut request = replace(r)?;
                if let Some(loopback) = loopback {
                    loopback.apply(request.url_mut());
                }
                let policy = Dispatch { proxy: proxy.as_deref(), ..*d };
                google(policy.execute_fixed(&g.client, request).await?)
            }
            Self::Copilot(r, turn, dest) => {
                if turn.session.rejected() {
                    return Err(SendError::Transport);
                }
                let mut req = replace(r)?;
                if *dest == moepie_protocol::Protocol::Responses {
                    use moepie_protocol::quirks::{Rules, codex::{Account, Target}};
                    let target = Target {
                        rules: Rules::new(r.url().host_str().unwrap_or_default(), "", &turn.model),
                        account: Account::Copilot,
                    };
                    *req.body_mut() = Some(target.ids(body.to_vec(), false).into());
                }
                crate::copilot::turn_headers(req.headers_mut(), &body);
                if let Some(lines) = betas {
                    crate::send::set_betas(&mut req, lines)?;
                }
                let policy = Dispatch { proxy: turn.proxy.as_deref(), ..*d };
                let reply = policy.execute_fixed(&g.client, req).await?;
                if reply.status() == StatusCode::UNAUTHORIZED {
                    turn.session.refuse();
                }
                Ok(turn.error_reply(reply).await)
            }
            Self::Codex(p, key, checkout) => {
                let mut p = p.with_body(&body).map_err(|_| SendError::Transport)?;
                if let Some(local) = checkout.as_ref().and_then(|c| c.loopback) {
                    p.with_loopback(local);
                }
                let key = key.clone();
                let policy = Dispatch {
                    proxy: checkout.as_ref().map_or(d.proxy, |a| a.proxy.as_deref()),
                    ..*d
                };
                let sent = tokio::time::Instant::now();
                let r = send(g, &policy, p).await?;
                let Some(accounts) = g.services().accounts.clone() else { return Ok(r) };
                let checkout = checkout.clone();
                Ok(limits::observe(r, g.services().clock.clone(), move |limits| {
                    if let Some(checkout) = &checkout {
                        accounts.codex_limits(checkout, sent, limits);
                    } else {
                        accounts.limits(&key, limits);
                    }
                }))
            }
        }
    }
}

pub(crate) async fn send(
    g: &Gateway,
    d: &Dispatch<'_>,
    p: upstream::Prepared,
) -> Result<Response, SendError> {
    let Some(transport) = &g.services().transport else {
        return d.execute(&g.client, p.request, None).await;
    };
    if let Some((permit, id, who)) = d.permit {
        permit
            .charge(id, who)
            .await
            .map_err(|_| SendError::Transport)?;
    }
    let http = Dispatch { permit: None, ..*d };
    let key = g.identity.as_ref().map_or("", |who| who.key_id.as_str());
    let policy = d.network.and_then(crate::live::Network::upgrades);
    // A failed upgrade permits fallback. Attribute the final HTTP attempt
    // directly so the runner can distinguish a proxy from a local outage.
    let work = p.send_via((transport, policy), key, d.proxy, |req| {
        http.execute(&g.client, req, None)
    });
    let reply = tokio::time::timeout_at(d.deadline, work)
        .await
        .map_err(|_| SendError::Timeout)??;
    Ok(crate::send::silence_limit(reply.response))
}

impl From<Failure> for SendError {
    fn from(err: Failure) -> Self {
        match err {
            Failure::Timeout => Self::Timeout,
            Failure::Policy | Failure::Shutdown => Self::Blocked,
            _ => Self::Transport,
        }
    }
}

// Give hold ordinary Gemini events. Keep stream failures visible to its
// classifier, including a failure carried inside a successful RPC envelope.
fn google(mut response: Response) -> Result<Response, SendError> {
    use futures_util::{StreamExt, stream};
    use moepie_protocol::{Protocol, reply::Error};
    if !response.status().is_success() {
        return Ok(response);
    }
    let mut out = Http::builder().status(response.status());
    let h = out.headers_mut().unwrap();
    *h = std::mem::take(response.headers_mut());
    h.remove("content-length");
    h.insert("content-type", "text/event-stream".parse().unwrap());
    let (id, time) = crate::translate::identity();
    let decoder = crate::code_assist::Reply::new(Protocol::Gemini, "", true, &id, time);
    let data = stream::try_unfold(
        (response, decoder, false),
        |(mut source, mut decoder, done)| async move {
            if done {
                return Ok::<_, std::io::Error>(None);
            }
            loop {
                let chunk = source.chunk().await.map_err(std::io::Error::other)?;
                let mut buf = Vec::new();
                let mut done = chunk.is_none();
                match decoder.read(chunk.as_deref(), &mut buf) {
                    Ok(()) => (),
                    Err(Error::Failed(e)) => {
                        moepie_protocol::reply::gemini_failure(&mut buf, &e);
                        done = true;
                    }
                    Err(_) => return Err(std::io::Error::other("incomplete Code Assist stream")),
                }
                if !buf.is_empty() {
                    return Ok(Some((buf, (source, decoder, done))));
                }
                if done {
                    return Ok(None);
                }
            }
        },
    );
    Ok(out
        .body(reqwest::Body::wrap_stream(data.boxed()))
        .unwrap()
        .into())
}
