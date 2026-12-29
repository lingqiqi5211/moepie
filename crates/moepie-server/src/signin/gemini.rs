//! Gemini CLI's independent OAuth exchange and A2 token rotation.
use super::{
    Adapter, Challenge, Credential, Grant, Loopback, Material, Method, Network, Operation, Poll,
    Refresh, Registry, Rotation,
};
use crate::live::{Frame, Runtime};
use moepie_core::{
    accounts::{
        AccountKey, Library, SavedLogin, StoredSource,
        gemini::{self, Auth, ID},
    },
    clock::{Clock, Timestamp},
    logins::{Connection, Error, Secret, Ticket, nonce, proxy::Choice},
};
use moepie_gateway::codex::host::Loopback as Fixture;
use moepie_protocol::vendor::{self, GEMINI_OAUTH_CLIENT as CLIENT};
use reqwest::{
    Method as Verb, Request, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// Public installed-app registration used by Gemini CLI in the 0.1.x reference.
const CLIENT_SECRET: &str = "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";

struct Google {
    clock: Arc<dyn Clock>,
    fixture: Option<Fixture>,
}

pub(super) fn register(registry: &mut Registry, runtime: &Runtime) {
    let adapter = Arc::new(Google {
        clock: runtime.clock.clone(),
        fixture: runtime.google_fixture,
    });
    registry.register(ID, adapter.clone(), Some(adapter));
}

pub(super) fn available(frame: &Frame, now: Timestamp) -> bool {
    frame.skipped.is_empty()
        && gemini::eligible(&frame.generation.local_inputs)
        && frame
            .generation
            .settings
            .provider_off_until
            .get(ID)
            .is_none_or(|at| *at <= now)
}

pub(super) fn ticket(
    runtime: &Runtime,
    frame: &Frame,
    target: AccountKey,
    revision: Option<String>,
    proxy: Option<Choice>,
) -> Result<Ticket, Error> {
    if !available(frame, runtime.clock.now()) {
        return Err(Error::Revision);
    }
    if let Some(provider) = frame.generation.local_inputs.get(ID) {
        let library = frame.accounts.clone().ok_or(Error::Storage)?;
        return if frame.gemini_virtual {
            Ticket::begin_virtual_gemini(library, target, revision, proxy)
        } else {
            Ticket::begin(
                library,
                target,
                revision.unwrap_or_else(|| provider.revision()),
                proxy,
            )
        };
    }
    if !target.id.is_empty() || revision.is_some() || proxy.is_some() {
        return Err(Error::Missing);
    }
    let source = Arc::new(StoredSource(ID.into()));
    let library = Library::new(&runtime.root, runtime.clock.clone(), vec![source])?;
    Ticket::begin_virtual_gemini(Arc::new(library), target, None, None)
}

#[derive(Deserialize, Serialize)]
struct Proof {
    verifier: String,
    redirect: String,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    expires_in: i64,
}

impl Token {
    fn apply(self, mut auth: Auth, now: Timestamp) -> Result<Auth, Error> {
        if !valid_token(&self.access_token) || self.expires_in <= 0 {
            return Err(Error::Refused);
        }
        if !self.refresh_token.is_empty() {
            auth.refresh_token = self.refresh_token;
        }
        if !valid_token(&auth.refresh_token) {
            return Err(Error::Refused);
        }
        auth.access_token = self.access_token;
        auth.expiry_ms = self
            .expires_in
            .checked_mul(1_000)
            .and_then(|delta| now.as_millisecond().checked_add(delta))
            .filter(|ms| Timestamp::from_millisecond(*ms).is_ok())
            .ok_or(Error::Refused)?;
        Ok(auth)
    }
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic())
}

impl Google {
    fn request(&self, method: Verb, endpoint: &str) -> Request {
        let mut url = Url::parse(endpoint).expect("fixed Google endpoint");
        if let Some(fixture) = self.fixture {
            fixture.apply(&mut url);
        }
        Request::new(method, url)
    }

    async fn tokens(&self, net: &Network, input: &[(&str, &str)]) -> Result<Vec<u8>, Error> {
        let mut request = self.request(Verb::POST, vendor::GOOGLE_TOKEN);
        let mut form = request.url().clone();
        form.query_pairs_mut()
            .extend_pairs([("client_id", CLIENT), ("client_secret", CLIENT_SECRET)])
            .extend_pairs(input.iter().copied());
        let body = form.query().unwrap_or_default().as_bytes().to_vec();
        *request.body_mut() = Some(body.into());
        request.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let (status, data) = net.send(request).await?;
        match status {
            200 => Ok(data),
            400 | 401 | 403 => Err(Error::Refused),
            _ => Err(Error::Network),
        }
    }

    fn browser(&self, state: &str) -> Result<Challenge, Error> {
        let listener = Loopback::reserve()?;
        let redirect = format!("http://127.0.0.1:{}/oauth2callback", listener.port());
        let proof = Proof {
            verifier: nonce()?,
            redirect: redirect.clone(),
        };
        let mut url = Url::parse(vendor::GOOGLE_AUTHORIZE).expect("fixed Google endpoint");
        let challenge = moepie_core::accounts::codex::challenge(proof.verifier.as_bytes());
        url.query_pairs_mut().extend_pairs([
            ("client_id", CLIENT),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", vendor::GEMINI_SIGNIN_SCOPE),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let verifier = serde_json::to_vec(&proof).map_err(|_| Error::Unavailable)?;
        Ok(Challenge::Bound {
            url: url.into(),
            redirect,
            link_only: false,
            verifier: Secret(verifier),
            listener,
        })
    }

    async fn who(&self, net: &Network, access: &str) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct User {
            email: String,
        }
        let mut request = self.request(Verb::GET, vendor::GOOGLE_USER_INFO);
        let header =
            HeaderValue::from_str(&format!("Bearer {access}")).map_err(|_| Error::Refused)?;
        request.headers_mut().insert(AUTHORIZATION, header);
        let (status, body) = net.send(request).await?;
        if status != 200 {
            return Err(Error::Refused);
        }
        let user: User = serde_json::from_slice(&body).map_err(|_| Error::Refused)?;
        Ok(user.email)
    }
}

impl Adapter for Google {
    fn preferred(&self) -> Method {
        Method::Browser
    }

    fn begin<'a>(
        &'a self,
        _: &'a Network,
        method: Method,
        state: &'a str,
    ) -> Operation<'a, Challenge> {
        Box::pin(async move {
            if method != Method::Browser {
                return Err(Error::DeviceUnavailable);
            }
            self.browser(state)
        })
    }

    fn exchange<'a>(
        &'a self,
        net: &'a Network,
        grant: Grant<'a>,
        verifier: Option<&'a Secret>,
    ) -> Operation<'a, Poll> {
        Box::pin(async move {
            let Grant::Code(code) = grant else {
                return Err(Error::DeviceUnavailable);
            };
            let proof: Proof = serde_json::from_slice(&verifier.ok_or(Error::Callback)?.0)
                .map_err(|_| Error::Callback)?;
            let tokens = self
                .tokens(
                    net,
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", code),
                        ("redirect_uri", &proof.redirect),
                        ("code_verifier", &proof.verifier),
                    ],
                )
                .await?;
            Ok(Poll::Approved(Secret(tokens)))
        })
    }

    fn identify<'a>(&'a self, net: &'a Network, raw: Secret) -> Operation<'a, Connection> {
        Box::pin(async move {
            let token: Token = serde_json::from_slice(&raw.0).map_err(|_| Error::Refused)?;
            let auth = token.apply(Auth::default(), self.clock.now())?;
            let user = self.who(net, &auth.access_token).await?;
            auth.connection(user, "")
        })
    }

    fn seat(&self, row: &SavedLogin) -> Result<String, Error> {
        gemini::seat(row)
    }
}

impl Refresh for Google {
    fn inspect(&self, row: &SavedLogin) -> Result<Credential, Error> {
        let now = self.clock.now();
        if row.login.paused || row.login.off_until.map_or(!row.login.on, |at| at > now) {
            return Err(Error::Conflict);
        }
        let auth = Auth::saved(row)?;
        credential(auth, &row.login.user)
    }

    fn refresh<'a>(&'a self, net: &'a Network, row: &'a SavedLogin) -> Operation<'a, Rotation> {
        Box::pin(async move {
            let previous = Auth::saved(row)?;
            let raw = self
                .tokens(
                    net,
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", &previous.refresh_token),
                    ],
                )
                .await?;
            let token: Token = serde_json::from_slice(&raw).map_err(|_| Error::Refused)?;
            let auth = token.apply(previous, self.clock.now())?;
            let material = Material::Auth {
                auth: auth.raw()?,
                plan: None,
            };
            Ok(Rotation {
                material,
                credential: credential(auth, &row.login.user)?,
            })
        })
    }
}

fn credential(auth: Auth, user: &str) -> Result<Credential, Error> {
    let observed = auth.observed(user)?;
    Ok(Credential {
        observed,
        access: Secret(auth.access_token.into_bytes()),
    })
}
