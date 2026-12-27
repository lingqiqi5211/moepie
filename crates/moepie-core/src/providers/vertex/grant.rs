//! ADC, RFC 7523 and IAM Credentials. Never propagate a deserializer,
//! transport error or upstream error body: any of them can echo credentials.
use super::{
    client::{Token, VertexClient, VertexError as Error},
    escape,
    paths::Source,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use jiff::Timestamp;
use reqwest::{Url, header::HeaderValue};
use ring::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use std::path::Path;

const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
#[derive(Default, Deserialize)]
#[serde(default)]
struct Credentials {
    #[serde(rename = "type", deserialize_with = "super::string")]
    kind: String,
    #[serde(deserialize_with = "super::string")]
    client_id: String,
    #[serde(deserialize_with = "super::string")]
    client_secret: String,
    #[serde(deserialize_with = "super::string")]
    refresh_token: String,
    #[serde(deserialize_with = "super::string")]
    private_key: String,
    #[serde(deserialize_with = "super::string")]
    private_key_id: String,
    #[serde(deserialize_with = "super::string")]
    client_email: String,
    #[serde(deserialize_with = "super::string")]
    universe_domain: String,
    #[serde(deserialize_with = "super::string")]
    service_account_impersonation_url: String,
    delegates: Option<Vec<String>>,
    source_credentials: Option<Box<RawValue>>,
}
impl Credentials {
    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let c: Self =
            serde_json::from_slice(bytes).map_err(|_| Error::Credentials("unreadable JSON"))?;
        if !matches!(c.universe_domain.as_str(), "" | "googleapis.com") {
            return Err(Error::Credentials("expected googleapis.com"));
        }
        Ok(c)
    }
    fn account(&self) -> Result<String, Error> {
        let name = self
            .service_account_impersonation_url
            .rsplit_once("/serviceAccounts/")
            .and_then(|(_, tail)| tail.strip_suffix(":generateAccessToken"))
            .filter(|s| !s.is_empty() && !s.contains(['/', ':']))
            .ok_or(Error::Credentials("missing service account"))?;
        let account = percent_encoding::percent_decode_str(name)
            .decode_utf8()
            .map_err(|_| Error::Credentials("invalid account"))?;
        if account.contains(['/', '\\']) || account.chars().any(char::is_control) {
            return Err(Error::Credentials("invalid account"));
        }
        Ok(account.into_owned())
    }
    fn assertion(&self, aud: &str, now: i64) -> Result<String, Error> {
        if self.client_email.is_empty() {
            return Err(Error::Credentials("missing client_email"));
        }
        let (_, rest) = self
            .private_key
            .split_once("-----BEGIN ")
            .ok_or(Error::Credentials("expected a PEM key"))?;
        let (label, rest) = rest
            .split_once("-----")
            .ok_or(Error::Credentials("invalid PEM"))?;
        let (data, _) = rest
            .split_once(&format!("-----END {label}-----"))
            .ok_or(Error::Credentials("invalid PEM"))?;
        let der = STANDARD
            .decode(data.split_ascii_whitespace().collect::<String>())
            .map_err(|_| Error::Credentials("invalid PEM"))?;
        let key = RsaKeyPair::from_pkcs8(&der)
            .or_else(|_| RsaKeyPair::from_der(&der))
            .map_err(|_| Error::Credentials("invalid RSA key"))?;
        let mut header = json!({"alg":"RS256","typ":"JWT"});
        if !self.private_key_id.is_empty() {
            header["kid"] = json!(self.private_key_id);
        }
        let iat = now - 10;
        let claims =
            json!({"iss":self.client_email,"scope":SCOPE,"aud":aud,"iat":iat,"exp":iat+3600});
        let unsigned = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let mut sig = vec![0; key.public().modulus_len()];
        key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            unsigned.as_bytes(),
            &mut sig,
        )
        .map_err(|_| Error::Credentials("RSA signing failed"))?;
        Ok(format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }
    fn grant(&self, aud: &str, now: i64) -> Result<String, Error> {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        match self.kind.as_str() {
            "authorized_user" => {
                if self.refresh_token.is_empty() || self.client_id.is_empty() {
                    return Err(Error::Credentials("missing refresh_token or client_id"));
                }
                form.append_pair("grant_type", "refresh_token")
                    .append_pair("client_id", &self.client_id)
                    .append_pair("client_secret", &self.client_secret)
                    .append_pair("refresh_token", &self.refresh_token);
            }
            "service_account" => {
                form.append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
                    .append_pair("assertion", &self.assertion(aud, now)?);
            }
            "impersonated_service_account" => {
                return Err(Error::Credentials("nested impersonation"));
            }
            "external_account" | "external_account_authorized_user" => {
                return Err(Error::Credentials(
                    "workload identity federation is unsupported",
                ));
            }
            _ => return Err(Error::Credentials("unsupported credential type")),
        }
        Ok(form.finish())
    }
}
impl Token {
    fn new(value: String, expires: i64) -> Result<Self, Error> {
        if value.is_empty() {
            return Err(Error::Response);
        }
        let mut value =
            HeaderValue::from_str(&format!("Bearer {value}")).map_err(|_| Error::Response)?;
        value.set_sensitive(true);
        Ok(Self { value, expires })
    }
}
impl VertexClient {
    async fn exchange<T: serde::de::DeserializeOwned>(
        &self,
        at: &str,
        proxy: Option<&str>,
        token: Option<Token>,
        body: String,
    ) -> Result<T, Error> {
        let at = Url::parse(at).map_err(|_| Error::Address)?;
        let mut req = self
            .client(&at, proxy)
            .await?
            .post(at)
            .header("accept", "application/json");
        if let Some(token) = token {
            req = req
                .header("authorization", token.value)
                .header("content-type", "application/json");
        } else {
            req = req.header("content-type", "application/x-www-form-urlencoded");
        }
        let mut response = req.body(body).send().await.map_err(|_| Error::Network)?;
        if response.status() != 200 {
            return Err(Error::Status(response.status().as_u16()));
        }
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
            if chunk.len() > (1 << 20) - bytes.len() {
                return Err(Error::Response);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Response)
    }
    pub(super) async fn mint(
        &self,
        file: &Path,
        source: Source,
        target: &str,
        proxy: Option<&str>,
    ) -> Result<Token, Error> {
        #[derive(Deserialize)]
        struct Grant {
            access_token: String,
            expires_in: Option<i64>,
        }
        let bytes = tokio::fs::read(file)
            .await
            .map_err(|_| Error::File(source))?;
        let oauth = self.oauth.clone();
        let now = self.clock.now().as_second();
        let (form, user, iam) = tokio::task::spawn_blocking(move || {
            let mut c = Credentials::parse(&bytes)?;
            let mut iam = None;
            if c.kind == "impersonated_service_account" {
                iam = Some((c.account()?, c.delegates.take().unwrap_or_default()));
                c = Credentials::parse(
                    c.source_credentials
                        .as_ref()
                        .ok_or(Error::Credentials("missing source_credentials"))?
                        .get()
                        .as_bytes(),
                )?;
            }
            Ok::<_, Error>((c.grant(&oauth, now)?, c.kind == "authorized_user", iam))
        })
        .await
        .map_err(|_| Error::Credentials("unable to prepare grant"))??;
        let grant: Grant = self
            .exchange(&self.oauth, proxy, None, form)
            .await
            .map_err(|err| match err {
                Error::Status(s) if user && (400..500).contains(&s) && !matches!(s, 408 | 429) => {
                    Error::SignIn(s, self.paths.advice(file, iam.is_some()))
                }
                _ => err,
            })?;
        let seconds = grant.expires_in.filter(|n| *n != 0).unwrap_or(3600);
        let mut token = Token::new(
            grant.access_token,
            self.clock
                .now()
                .as_second()
                .checked_add(seconds)
                .ok_or(Error::Response)?,
        )?;
        if let Some((account, delegates)) = iam {
            token = self.impersonate(token, &account, delegates, proxy).await?;
        }
        if !target.is_empty() {
            token = self.impersonate(token, target, vec![], proxy).await?;
        }
        Ok(token)
    }
    async fn impersonate(
        &self,
        token: Token,
        account: &str,
        mut delegates: Vec<String>,
        proxy: Option<&str>,
    ) -> Result<Token, Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Grant {
            access_token: String,
            expire_time: Option<String>,
        }
        let at = format!(
            "{}/projects/-/serviceAccounts/{}:generateAccessToken",
            self.iam,
            escape(account)
        );
        let mut body = json!({"scope":[SCOPE],"lifetime":"3600s"});
        if !delegates.is_empty() {
            for d in &mut delegates {
                if !d.starts_with("projects/") {
                    d.insert_str(0, "projects/-/serviceAccounts/");
                }
            }
            body["delegates"] = json!(delegates);
        }
        let result: Grant = self
            .exchange(&at, proxy, Some(token), body.to_string())
            .await
            .map_err(|e| {
                if e == Error::Status(403) {
                    Error::Permission
                } else {
                    e
                }
            })?;
        let expires = match result.expire_time.as_deref() {
            None | Some("0001-01-01T00:00:00Z") => self.clock.now().as_second() + 3600,
            Some(time) => time
                .parse::<Timestamp>()
                .map_err(|_| Error::Response)?
                .as_second(),
        };
        Token::new(result.access_token, expires)
    }
}
