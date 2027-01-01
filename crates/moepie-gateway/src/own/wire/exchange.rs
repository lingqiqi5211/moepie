//! File reads run off the reactor. The listener owns shared issuer discovery.
//! Only a verified grant may upload. The key store rechecks the parent at issue.
use super::*;
use moepie_core::access::oidc as config;

impl Host {
    async fn grant(
        &self,
        headers: &axum::http::HeaderMap,
        now: Timestamp,
    ) -> Result<oidc::Grant, StatusCode> {
        let token = oidc::bearer(headers).ok_or(StatusCode::UNAUTHORIZED)?;
        // Services holds the v2 directory. The shared rule API takes its parent.
        let root = self
            .gateway
            .services()
            .root
            .as_deref()
            .filter(|dir| dir.ends_with("v2"))
            .and_then(std::path::Path::parent)
            .ok_or(StatusCode::UNAUTHORIZED)?
            .to_owned();
        let policies = match tokio::task::spawn_blocking(move || config::rules(&root)).await {
            Ok(Ok(p)) if !p.is_empty() => p,
            Ok(Ok(_) | Err(config::Error::Document)) => return Err(StatusCode::UNAUTHORIZED),
            _ => return Err(StatusCode::SERVICE_UNAVAILABLE),
        };
        let policy = self.guard.borrow().policy.clone();
        let network = self.gateway.pin().network.clone();
        let claims = self
            .issuers
            .verify_via_async(
                token,
                &policies,
                &policy.outbound_addresses().await,
                move |url| {
                    let network = network.clone();
                    async move {
                        match network {
                            Some(network) => network
                                .oidc_proxy_ready(&url)
                                .await
                                .map_err(|_| config::Error::Issuer),
                            None => Ok(None),
                        }
                    }
                },
            )
            .await
            .ok_or(StatusCode::UNAUTHORIZED)?;
        self.replay.authorize(&policies, &claims, now)
    }
    pub(super) async fn exchange(
        self: Arc<Self>,
        caller: Caller,
        mut req: Request,
        now: Timestamp,
    ) -> Response {
        let grant = match self.grant(req.headers(), now).await {
            Ok(grant) => grant,
            Err(status) => {
                return oidc::refused(status, caller.local, &self.throttle, Instant::now());
            }
        };
        req.headers_mut().remove("authorization");
        let (mut parts, body) = req.into_parts();
        let bytes = match self
            .reader
            .clone()
            .bounded(1 << 20)
            .read(&mut parts.headers, body)
            .await
        {
            Ok(b) => b,
            Err(e) => return read_error(parts.uri.path(), e),
        };
        blocking(move || {
            let request = axum::http::Request::from_parts(parts, bytes.as_ref());
            let data = keys::Data {
                store: &self.keys,
                now,
                accounts: &[],
            };
            grant.issue(Call::authenticated(&request, &caller), &data)
        })
        .await
    }
}
