use super::Network;
use moepie_core::{
    accounts::antigravity::{LegacyGrant, Token},
    logins::Error,
};
use moepie_gateway::codex::host::Loopback;
use moepie_protocol::vendor;
use reqwest::{Method, Request, Url, header::CONTENT_TYPE};

pub(crate) struct LegacyClient {
    id: String,
    secret: String,
}

impl LegacyClient {
    pub(crate) fn new(id: String, secret: String) -> Result<Self, Error> {
        if id.trim().is_empty() || secret.trim().is_empty() {
            return Err(Error::Unavailable);
        }
        Ok(Self { id, secret })
    }

    pub(super) async fn refresh(
        &self,
        net: &Network,
        token: &Token,
        fixture: Option<Loopback>,
    ) -> Result<LegacyGrant, Error> {
        let mut endpoint = Url::parse(vendor::GOOGLE_TOKEN).expect("fixed Google token endpoint");
        if let Some(local) = fixture {
            local.apply(&mut endpoint);
        }
        let mut form = endpoint.clone();
        form.query_pairs_mut().extend_pairs([
            ("client_id", self.id.as_str()),
            ("client_secret", self.secret.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", token.auth().refresh_token.as_str()),
        ]);
        let mut request = Request::new(Method::POST, endpoint);
        request.headers_mut().insert(
            CONTENT_TYPE,
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        *request.body_mut() = Some(form.query().unwrap_or_default().as_bytes().to_vec().into());
        let (status, body) = net.send(request).await?;
        match status {
            200 => serde_json::from_slice(&body).map_err(|_| Error::Refused),
            400 | 401 | 403 => Err(Error::Refused),
            _ => Err(Error::Network),
        }
    }
}
