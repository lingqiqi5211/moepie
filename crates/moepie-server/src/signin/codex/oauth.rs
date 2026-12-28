use super::*;
use reqwest::{
    Method as Http, Request, Url,
    header::{CONTENT_TYPE, USER_AGENT},
};
const CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const SCOPE: &str = "openid profile email offline_access api.connectors.read api.connectors.invoke";
fn required<'a>(value: &'a Value, field: &str) -> Result<&'a str, Error> {
    value[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(Error::Refused)
}
fn response(bytes: &[u8]) -> Result<Value, Error> {
    serde_json::from_slice(bytes).map_err(|_| Error::Refused)
}
impl ChatGpt {
    fn url(&self, path: &str) -> Result<Url, Error> {
        Url::parse(&format!("{}{path}", self.issuer)).map_err(|_| Error::Unavailable)
    }
    fn request(&self, path: &str, body: Vec<u8>) -> Result<Request, Error> {
        let mut request = Request::new(Http::POST, self.url(path)?);
        let h = request.headers_mut();
        h.insert("originator", "codex_cli_rs".parse().unwrap());
        h.insert(USER_AGENT, "codex_cli_rs/0.169.1".parse().unwrap());
        h.insert(CONTENT_TYPE, "application/json".parse().unwrap());
        *request.body_mut() = Some(body.into());
        Ok(request)
    }
    pub(super) async fn post(
        &self,
        net: &Network,
        path: &str,
        data: &Value,
    ) -> Result<(u16, Vec<u8>), Error> {
        let body = serde_json::to_vec(data).map_err(|_| Error::Refused)?;
        net.send(self.request(path, body)?).await
    }
    pub(super) fn browser(&self, state: &str) -> Result<Challenge, Error> {
        let verifier = nonce()?;
        let redirect = self.redirect();
        let mut url = self.url("/oauth/authorize")?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", CLIENT),
            ("redirect_uri", &redirect),
            ("scope", SCOPE),
            ("code_challenge", &codex::challenge(verifier.as_bytes())),
            ("code_challenge_method", "S256"),
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("state", state),
            ("originator", "codex_cli_rs"),
        ]);
        Ok(Challenge::Browser {
            url: url.into(),
            redirect,
            link_only: false,
            paste_only: false,
            verifier: Secret(verifier.into_bytes()),
        })
    }
    pub(super) async fn device(&self, net: &Network) -> Result<Challenge, Error> {
        let (status, body) = self
            .post(
                net,
                "/api/accounts/deviceauth/usercode",
                &json!({"client_id":CLIENT}),
            )
            .await?;
        match status {
            404 => return Err(Error::DeviceUnavailable),
            200 => (),
            _ => return Err(Error::Refused),
        }
        let data = response(&body)?;
        let id = required(&data, "device_auth_id")?;
        let code = required(&data, "user_code").or_else(|_| required(&data, "usercode"))?;
        if id == code {
            return Err(Error::Refused);
        }
        let seconds = match &data["interval"] {
            Value::String(s) => s.trim().parse::<u64>().unwrap_or_default(),
            v => v.as_f64().unwrap_or_default() as u64,
        }
        .clamp(1, 900);
        let poll = json!({"device_auth_id":id,"user_code":code,"interval":seconds});
        Ok(Challenge::Device {
            url: self.url("/codex/device")?.into(),
            code: code.into(),
            poll: Secret(poll.to_string().into_bytes()),
            interval: Duration::from_secs(seconds),
            expires: Duration::from_secs(900),
        })
    }
    pub(super) async fn poll(&self, net: &Network, poll: &Secret) -> Result<Poll, Error> {
        let mut data = response(&poll.0)?;
        let seconds = data["interval"].take().as_u64().ok_or(Error::Refused)?;
        data.as_object_mut()
            .ok_or(Error::Refused)?
            .remove("interval");
        // A pending HTTP response ends this run of consecutive transport errors.
        for miss in 1..=5 {
            let reply = self
                .post(net, "/api/accounts/deviceauth/token", &data)
                .await;
            match reply {
                Err(Error::Network | Error::Timeout) if miss < 5 => {
                    tokio::time::sleep(Duration::from_secs(seconds)).await
                }
                Err(e) => return Err(e),
                Ok((403 | 404, _)) => return Ok(Poll::Pending),
                Ok((200, body)) => {
                    let ok = response(&body)?;
                    return self
                        .exchange_code(
                            net,
                            required(&ok, "authorization_code")?,
                            required(&ok, "code_verifier")?,
                            self.url("/deviceauth/callback")?.as_str(),
                        )
                        .await;
                }
                _ => return Err(Error::Refused),
            }
        }
        Err(Error::Network)
    }
    pub(super) async fn exchange_code(
        &self,
        net: &Network,
        code: &str,
        verifier: &str,
        redirect: &str,
    ) -> Result<Poll, Error> {
        let mut form = self.url("/oauth/token")?;
        form.query_pairs_mut().extend_pairs([
            ("client_id", CLIENT),
            ("code", code),
            ("code_verifier", verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect),
        ]);
        let mut request = self.request(
            "/oauth/token",
            form.query().ok_or(Error::Callback)?.as_bytes().to_vec(),
        )?;
        request.headers_mut().insert(
            CONTENT_TYPE,
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        let (status, body) = net.send(request).await?;
        if status != 200 {
            return Err(Error::Refused);
        }
        Ok(Poll::Approved(Secret(body)))
    }
    pub(super) async fn renew_token(
        &self,
        net: &Network,
        auth: &Auth,
        reason: &str,
    ) -> Result<Auth, Error> {
        let body = json!({"client_id":CLIENT,"grant_type":"refresh_token","refresh_token":auth.refresh().ok_or(Error::Refused)?,"refresh_reason":reason});
        let (status, body) = self.post(net, "/oauth/token", &body).await?;
        if status != 200 && !(400..500).contains(&status) {
            return Err(Error::Network);
        }
        let reply = response(&body).map_err(|_| Error::Network)?;
        if status != 200 {
            let code = [&reply["error"], &reply["error"]["code"], &reply["code"]]
                .into_iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or("")
                .to_ascii_lowercase();
            let gone = matches!(
                code.as_str(),
                "refresh_token_expired" | "refresh_token_reused" | "refresh_token_invalidated"
            ) || status == 400 && code == "invalid_grant"
                || status == 401 && !code.is_empty();
            return Err(if gone { Error::Refused } else { Error::Network });
        }
        auth.rotated(&reply, self.clock.now()).map_err(|e| {
            if e == Error::Refused {
                Error::Network
            } else {
                e
            }
        })
    }
}
