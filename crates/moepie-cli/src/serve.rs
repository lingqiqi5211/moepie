use crate::{args, platform::Facts, signals};
use moepie_core::gateway_settings::GatewaySettings;
use moepie_core::termsafe::{diagnostic, line};
use moepie_server::{
    assembly::{Environment, GatewayServer},
    listen::{
        Place,
        advertise::{self, PublicUrl},
        interfaces,
    },
    live::Runtime,
    tls::Files,
};
use std::{io, net::SocketAddr, path::Path, sync::Arc};

pub fn variables(key: &str) -> io::Result<String> {
    std::env::var_os(key)
        .unwrap_or_default()
        .into_string()
        .map_err(|_| io::Error::other(format!("invalid {key}")))
}

pub fn environment(
    tls: args::Tls,
    facts: Facts,
    get: impl Fn(&str) -> io::Result<String>,
) -> io::Result<Environment> {
    let addr = get("MAGPIE_ADDR")?;
    Place::new(&addr, None)?;
    let cert = tls.tls_cert.map_or_else(|| get("MAGPIE_TLS_CERT"), Ok)?;
    let key = tls.tls_key.map_or_else(|| get("MAGPIE_TLS_KEY"), Ok)?;
    // A bad certificate must fail before recovery or a first installation.
    if let Some(files) = Files::given(&cert, &key).map_err(io::Error::other)? {
        moepie_server::tls::Tls::load(files).map_err(io::Error::other)?;
    }
    let hostname = facts.hostname.split('.').next().unwrap_or_default().trim();
    let hostname = if hostname.len() <= 64
        && hostname
            .chars()
            .all(|c| c.is_ascii_graphic() || (!c.is_whitespace() && c.escape_debug().count() == 1))
    {
        hostname.to_owned()
    } else {
        String::new()
    };
    Ok(Environment {
        addr,
        cert,
        key,
        hostname,
        memory: facts.memory,
        trust_proxy: matches!(
            get("MAGPIE_TRUST_PROXY")?.trim(),
            "1" | "t" | "T" | "true" | "TRUE" | "True"
        ),
        allow_ips: get("MAGPIE_ALLOW_IPS")?,
        public_url: get("MAGPIE_PUBLIC_URL")?,
        agents: Default::default(),
        wsl: None,
        metadata: None,
    })
}

/// Resolve the service probe separately from the strict CLI healthcheck.
pub fn service_addr(addr: &str, root: &Path) -> io::Result<SocketAddr> {
    use moepie_core::gateway_settings::{Error, GatewayFile};
    if !addr.is_empty() {
        return probe_target(addr, None);
    }
    let settings = match GatewayFile::service_settings(root) {
        Ok(settings) => settings,
        // Only legacy installations with a damaged public port use the default.
        Err(Error::Discovery) => GatewaySettings::default(),
        Err(error) => return Err(io::Error::other(error)),
    };
    probe_target(addr, Some(&settings))
}

pub fn probe_addr(addr: &str, root: Option<&Path>) -> io::Result<SocketAddr> {
    let settings = root.map(GatewaySettings::discovery).transpose()?;
    let at = probe_target(addr, settings.as_ref())?;
    moepie_server::local_addr(&at.to_string())
}

fn probe_target(addr: &str, settings: Option<&GatewaySettings>) -> io::Result<SocketAddr> {
    let place = Place::new(addr, settings)?;
    let url = place.local_url();
    let raw = url.trim_start_matches("http://");
    if raw
        .split_once(':')
        .is_some_and(|(host, _)| host.eq_ignore_ascii_case("localhost"))
    {
        return Ok(([127, 0, 0, 1], place.port()).into());
    }
    raw.parse()
        .map_err(|_| io::Error::other("Cannot probe this service address"))
}

pub fn key_note(place: &Place) -> &'static str {
    if place.serves_others() {
        "Remote clients need an enabled gateway key."
    } else {
        "The gateway only listens on localhost."
    }
}

pub async fn run(runtime: Arc<Runtime>, env: Environment) -> io::Result<()> {
    signals::watch(false, |stop| listen(runtime, env, stop)).await
}

pub async fn listen(
    runtime: Arc<Runtime>,
    env: Environment,
    stop: tokio::sync::oneshot::Receiver<()>,
) -> io::Result<()> {
    let tls = !env.cert.trim().is_empty();
    let public = PublicUrl::parse(&env.public_url, tls).ok().flatten();
    let cert = env.cert.clone();
    let settings = runtime.pin().generation.settings.clone();
    let place = Place::new(&env.addr, Some(&settings))?;
    let server = GatewayServer::open(runtime, env).await?;
    diagnostic(format_args!("{}", key_note(&place)));
    if let Some(url) = public {
        diagnostic(format_args!("public gateway: {}", line(url.as_str())));
    } else if settings.lan
        && place.port() != 0
        && server
            .control()
            .keys()
            .list()
            .is_ok_and(|list| list.keys.iter().any(|key| key.lan && !key.off))
    {
        let addresses = interfaces::read().unwrap_or_default();
        for url in advertise::urls(&place, None, &addresses, tls) {
            diagnostic(format_args!("network: {url}"));
        }
    }
    if tls {
        diagnostic(format_args!(
            "TLS: {} (HTTPS for other computers, HTTP also accepted locally)",
            line(&cert)
        ));
    }
    if let Some(at) = server.control().address() {
        diagnostic(format_args!("gateway listening on http://{at}"));
    }
    server
        .run(async {
            let _ = stop.await;
        })
        .await
}
