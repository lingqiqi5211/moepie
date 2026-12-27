//! A certificate exception belongs to one selected custom provider. A caller
//! that has only a URL, an account or a proxy cannot grant an exception.
use super::{ProviderError, ProviderSettings};
use url::Url;

#[derive(Clone, Copy, Default)]
pub struct ProviderTls<'a>(Option<&'a ProviderSettings>);

impl ProviderSettings {
    fn requests_exception(&self) -> bool {
        self.transport
            .get("insecureTLS")
            .is_some_and(|v| v.get() == "true")
    }

    fn custom_endpoint(&self) -> bool {
        !self.account_only
            && self.preset.is_none()
            && !crate::migrate::attribution::reserved(&self.id)
            && (self.endpoints.urls().next().is_some() || self.decide.is_some())
    }

    pub(super) fn check_tls_save(&self) -> Result<(), ProviderError> {
        if self.requests_exception() && !self.custom_endpoint() {
            return Err(ProviderError::Options.at("transport.insecureTLS"));
        }
        Ok(())
    }

    /// A hand-edited file must pass the same eligibility check as a save.
    pub fn tls_policy(&self) -> ProviderTls<'_> {
        ProviderTls((self.requests_exception() && self.custom_endpoint()).then_some(self))
    }
}

impl ProviderTls<'_> {
    /// Compare against configured bases only. Discovery URLs and redirects
    /// cannot add hosts, even when they carry a valid vendor credential.
    pub fn skips_verification(self, target: &Url) -> bool {
        let Some(p) = self.0 else { return false };
        if target.scheme() != "https" {
            return false;
        }
        p.endpoints.urls().chain(p.decide.as_deref()).any(|base| {
            Url::parse(base.trim()).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.port_or_known_default() == target.port_or_known_default()
                    && host(&url) == host(target)
            })
        })
    }
}

fn host(url: &Url) -> &str {
    let name = url.host_str().unwrap_or_default();
    name.strip_suffix('.').unwrap_or(name)
}
