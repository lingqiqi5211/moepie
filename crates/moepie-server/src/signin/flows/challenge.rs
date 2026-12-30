use super::*;
use crate::signin::callback::Browser;

const BROWSER_TIMEOUT: Duration = Duration::from_secs(600);

impl Pending {
    fn external(paste: Paste) -> Self {
        let (url, port, link_only) = match &paste {
            Paste::Claude(claude) => (claude.link.address.clone(), claude.link.port(), false),
            Paste::Antigravity(agy) => (agy.address().into(), None, true),
        };
        Self {
            url,
            code: None,
            link_only,
            port,
            blocked: None,
            destination: None,
            external: Some(paste),
        }
    }
}

impl Challenge {
    pub(super) fn prepare(
        self,
        method: Method,
        state: String,
        bind: callback::Bind,
    ) -> Result<(Pending, Input, Duration), Error> {
        let (challenge, reserved) = match self {
            Self::Bound {
                url,
                redirect,
                link_only,
                verifier,
                listener,
            } => (
                Self::Browser {
                    url,
                    redirect,
                    link_only,
                    verifier,
                    paste_only: false,
                },
                Some(listener),
            ),
            other => (other, None),
        };
        let (public, source, ttl) = match challenge {
            Self::External(flow) if method == Method::Browser => (
                Pending::external(Paste::Claude(flow.paste.clone())),
                Input::External(flow),
                BROWSER_TIMEOUT,
            ),
            Self::Antigravity(flow) if method == Method::Browser => (
                Pending::external(Paste::Antigravity(flow.paste.clone())),
                Input::Antigravity(flow),
                BROWSER_TIMEOUT,
            ),
            Self::Device {
                url,
                code,
                poll,
                interval,
                expires,
            } if method == Method::Device && !poll.0.is_empty() && !code.is_empty() => {
                let public = Pending {
                    url,
                    code: Some(code),
                    link_only: true,
                    port: None,
                    blocked: None,
                    destination: None,
                    external: None,
                };
                (
                    public,
                    Input::Device {
                        poll,
                        interval: interval.max(Duration::from_secs(1)),
                    },
                    expires.min(LIMIT),
                )
            }
            Self::Browser {
                url,
                redirect,
                link_only,
                paste_only,
                verifier,
            } if method == Method::Browser => {
                let b = Browser::prepare(redirect, state, paste_only, bind, reserved)?;
                let destination = Arc::new(b.destination);
                let public = Pending {
                    url,
                    code: None,
                    link_only,
                    port: b.port,
                    blocked: b.blocked,
                    destination: Some(destination.clone()),
                    external: None,
                };
                (
                    public,
                    Input::Browser {
                        receive: b.receive,
                        verifier,
                        destination,
                    },
                    BROWSER_TIMEOUT,
                )
            }
            _ => return Err(Error::Unavailable),
        };
        if ttl.is_zero() {
            return Err(Error::Expired);
        }
        public.validate_display()?;
        Ok((public, source, ttl))
    }
}
