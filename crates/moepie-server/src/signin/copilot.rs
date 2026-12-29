//! Device authorization on the GitHub site owned by this login attempt.
use super::*;
pub use crate::gateway::copilot::{Reading, read_usage};
use crate::live::{Frame, Runtime};
use moepie_core::{
    accounts::{
        AccountKey, Library, SavedLogin,
        copilot::{self, Auth, Host, ID},
    },
    logins::{Connection, Naming, Secret, Ticket, proxy::Choice},
};
use moepie_gateway::copilot::Loopback;
use reqwest::{Method as Verb, Request, Url, header::HeaderValue};
use serde::Deserialize;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

const CLIENT: &str = "Iv1.b507a08c87ecfe98";
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

struct Device {
    site: Host,
    fixture: Option<Loopback>,
    misses: AtomicU8,
}

pub(super) fn register(registry: &mut Registry, runtime: &Runtime) {
    registry.register(
        ID,
        Arc::new(Device {
            site: Host::default(),
            fixture: runtime.copilot_fixture,
            misses: AtomicU8::new(0),
        }),
        None,
    );
}

pub(super) fn ticket(
    runtime: &Runtime,
    frame: &Frame,
    target: AccountKey,
    revision: Option<String>,
    choice: Option<Choice>,
) -> Result<Ticket, Error> {
    let generation = &frame.generation;
    if !frame.skipped.is_empty()
        || !copilot::eligible(&generation.local_inputs)
        || generation
            .settings
            .provider_off_until
            .get(ID)
            .is_some_and(|at| *at > runtime.clock.now())
    {
        return Err(Error::Revision);
    }
    match generation.local_inputs.get(ID) {
        Some(provider) => Ticket::begin(
            frame.accounts.clone().ok_or(Error::Storage)?,
            target,
            revision.unwrap_or_else(|| provider.revision()),
            choice,
        ),
        None if target.id.is_empty() && revision.is_none() && choice.is_none() => {
            Ticket::add_copilot(Arc::new(Library::new(
                &runtime.root,
                runtime.clock.clone(),
                vec![Arc::new(copilot::Stored)],
            )?))
        }
        None => Err(Error::Missing),
    }
}

#[derive(Deserialize)]
struct Code {
    device_code: String,
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    expires_in: u64,
    #[serde(default)]
    interval: u64,
}

#[derive(Deserialize)]
struct Token {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize)]
struct User {
    login: String,
}

impl Device {
    fn request(&self, method: Verb, mut url: Url) -> Request {
        if let Some(fixture) = self.fixture {
            fixture.apply(&mut url);
        }
        let mut request = Request::new(method, url);
        let headers = request.headers_mut();
        headers.insert("accept", HeaderValue::from_static("application/json"));
        headers.insert(
            "user-agent",
            HeaderValue::from_static(moepie_protocol::quirks::copilot::EDITOR_USER_AGENT),
        );
        request
    }

    async fn form(
        &self,
        net: &Network,
        path: &str,
        fields: &[(&str, &str)],
    ) -> Result<(u16, Vec<u8>), Error> {
        let mut request = self.request(Verb::POST, self.site.login(path));
        request.headers_mut().insert(
            "content-type",
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        let url = request.url_mut();
        url.query_pairs_mut().extend_pairs(fields.iter().copied());
        let encoded = url.query().unwrap_or_default().to_owned();
        url.set_query(None);
        *request.body_mut() = Some(encoded.into());
        net.send(request).await
    }

    async fn code(&self, net: &Network) -> Result<Challenge, Error> {
        let (status, body) = self
            .form(
                net,
                "device/code",
                &[("client_id", CLIENT), ("scope", "read:user")],
            )
            .await?;
        let code: Code = decode(status, &body)?;
        if code.device_code.is_empty()
            || code.user_code.is_empty()
            || code.user_code == code.device_code
        {
            return Err(Error::Refused);
        }
        let page = self.site.login("device");
        if !code.verification_uri.is_empty()
            && code.verification_uri.parse::<Url>().ok().as_ref() != Some(&page)
        {
            return Err(Error::Refused);
        }
        Ok(Challenge::Device {
            url: page.into(),
            code: code.user_code,
            poll: Secret(code.device_code.into_bytes()),
            interval: Duration::from_secs(code.interval.max(1)),
            expires: Duration::from_secs(code.expires_in.min(600)),
        })
    }

    async fn poll(&self, net: &Network, code: &Secret) -> Result<Poll, Error> {
        let code = std::str::from_utf8(&code.0).map_err(|_| Error::Refused)?;
        let response = self
            .form(
                net,
                "oauth/access_token",
                &[
                    ("client_id", CLIENT),
                    ("device_code", code),
                    ("grant_type", GRANT),
                ],
            )
            .await;
        let token: Token = match response {
            Ok((429, _)) => return Ok(Poll::SlowDown),
            Ok((status, body)) => match decode(status, &body) {
                Ok(token) => token,
                Err(Error::Network) => return self.missed(Error::Network),
                Err(err) => return Err(err),
            },
            Err(err @ (Error::Network | Error::Timeout)) => return self.missed(err),
            Err(err) => return Err(err),
        };
        self.misses.store(0, Relaxed);
        match token.error.as_str() {
            "authorization_pending" => Ok(Poll::Pending),
            "slow_down" => Ok(Poll::SlowDown),
            "expired_token" => Err(Error::Expired),
            "" if !token.access_token.is_empty() => {
                Ok(Poll::Approved(Secret(token.access_token.into_bytes())))
            }
            _ => Err(Error::Refused),
        }
    }

    fn missed(&self, err: Error) -> Result<Poll, Error> {
        if self.misses.fetch_add(1, Relaxed) < 4 {
            Ok(Poll::Pending)
        } else {
            Err(err)
        }
    }

    async fn identify_user(&self, net: &Network, secret: Secret) -> Result<Connection, Error> {
        let auth = Auth::new(
            self.site.clone(),
            String::from_utf8(secret.0).map_err(|_| Error::Refused)?,
        )?;
        let mut user = self.request(Verb::GET, self.site.github("user"));
        user.headers_mut()
            .insert("authorization", auth.authorization("token"));
        let (status, body) = net.send(user).await?;
        let user: User = decode(status, &body)?;
        let entitlement = moepie_gateway::copilot::usage_request(&auth, self.fixture);
        let (status, body) = net.send(entitlement).await?;
        let entitlement: moepie_gateway::copilot::Entitlement = decode(status, &body)?;
        auth.connection(&user.login, &entitlement.plan, &entitlement.sku)
    }
}

fn decode<T: serde::de::DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, Error> {
    match status {
        200 => serde_json::from_slice(body).map_err(|_| Error::Network),
        401 | 403 | 404 => Err(Error::Refused),
        _ => Err(Error::Network),
    }
}

impl Adapter for Device {
    fn for_attempt(
        &self,
        ticket: &Ticket,
        requested: Option<&str>,
    ) -> Result<Option<Arc<dyn Adapter>>, Error> {
        let supplied = requested.map(Host::parse).transpose()?;
        let saved = ticket
            .saved_target()?
            .map(|row| Auth::saved(&row).map(|auth| auth.host().clone()))
            .transpose();
        let saved = match saved {
            Err(Error::Missing) => None,
            result => result?,
        };
        if let (Some(supplied), Some(saved)) = (&supplied, &saved)
            && supplied != saved
        {
            return Err(Error::Conflict);
        }
        Ok(Some(Arc::new(Self {
            site: supplied.or(saved).unwrap_or_default(),
            fixture: self.fixture,
            misses: AtomicU8::new(0),
        })))
    }

    fn begin<'a>(
        &'a self,
        net: &'a Network,
        method: Method,
        _: &'a str,
    ) -> Operation<'a, Challenge> {
        Box::pin(async move {
            if method != Method::Device {
                return Err(Error::Unavailable);
            }
            self.code(net).await
        })
    }

    fn exchange<'a>(
        &'a self,
        net: &'a Network,
        grant: Grant<'a>,
        _: Option<&'a Secret>,
    ) -> Operation<'a, Poll> {
        Box::pin(async move {
            let Grant::Device(code) = grant else {
                return Err(Error::Unavailable);
            };
            self.poll(net, code).await
        })
    }

    fn identify<'a>(&'a self, net: &'a Network, token: Secret) -> Operation<'a, Connection> {
        Box::pin(async move {
            tokio::time::timeout(Duration::from_secs(60), self.identify_user(net, token))
                .await
                .map_err(|_| Error::Timeout)?
        })
    }

    fn seat(&self, row: &SavedLogin) -> Result<String, Error> {
        copilot::saved_seat(row)
    }
    fn naming(&self) -> Option<Naming> {
        Some(copilot::naming)
    }
}
