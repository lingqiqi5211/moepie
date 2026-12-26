//! Server assembly shared by the CLI and future desktop shell. The gateway
//! listener serves only data-plane routes. No management methods are mounted.

#[doc(hidden)]
pub mod live;
pub mod management;
#[doc(hidden)]
pub mod outbound;
#[doc(hidden)]
pub mod refresh;

use std::{
    future::{Future, IntoFuture},
    io,
    net::SocketAddr,
    path::PathBuf,
    time::Duration,
};

mod gateway;
pub use gateway::Running;
use moepie_core::providers::GatewayConfig;
use reqwest::{Client, redirect};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};

/// The model listener is the only one mounted today. Scope names the backend
/// a client should address, independently of which port serves the operation.
pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut api = moepie_gateway::openapi();
    api.info.title = "moepie".into();
    for item in api.paths.paths.values_mut() {
        for operation in item.get.iter_mut().chain(&mut item.post) {
            let extensions = operation.extensions.get_or_insert_default();
            extensions.insert("x-moepie-scope".into(), serde_json::json!("gateway"));
            extensions.insert("x-moepie-listener".into(), serde_json::json!("gateway"));
            extensions.insert("x-moepie-implemented".into(), serde_json::json!(true));
        }
    }
    management::describe(&mut api);
    api
}

/// Keep the checked-in contract byte-stable even when extension maps iterate
/// in a different order in the next process.
pub fn openapi_json() -> serde_json::Result<Vec<u8>> {
    let mut document = serde_json::to_value(openapi())?;
    document.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&document)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub const DEFAULT_ADDR: &str = "127.0.0.1:3425";

/// No LAN listener until the gateway has shared-key and allowlist enforcement.
pub fn local_addr(value: &str) -> io::Result<SocketAddr> {
    value
        .parse::<SocketAddr>()
        .ok()
        .filter(|a| a.ip().is_loopback())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "MAGPIE_ADDR must be a loopback IP and port",
            )
        })
}

pub async fn serve(
    addr: SocketAddr,
    config: Option<PathBuf>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "only loopback is supported",
        ));
    }
    let catalog = match config {
        Some(path) => tokio::task::spawn_blocking(move || GatewayConfig::load(&path))
            .await?
            .map_err(io::Error::other)?,
        None => GatewayConfig::default(),
    };
    let sockets = moepie_gateway::Sockets::default();
    let gateway = gateway::explicit(catalog, sockets.clone())?;
    let router = moepie_gateway::routes(gateway);
    let listener = TcpListener::bind(addr).await?;
    eprintln!("gateway listening on http://{}", listener.local_addr()?);
    let (stop, stopped) = oneshot::channel();
    let server = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = stopped.await;
    })
    .into_future();
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => result,
        () = shutdown => {
            // Stop accepting immediately. Match 0.1.17's ordinary shortDrain.
            // Returning from the CLI's runtime cancels any remaining connections.
            sockets.drain();
            let _ = stop.send(());
            let drain = async {
                let (result, ()) = tokio::join!(server, sockets.empty());
                result
            };
            timeout(Duration::from_secs(2), drain).await.unwrap_or_else(|_| {
                sockets.abort();
                Ok(())
            })
        }
    }
}

pub async fn healthcheck(addr: SocketAddr) -> io::Result<()> {
    let failed = || io::Error::other("no healthy gateway at MAGPIE_ADDR");
    if !addr.ip().is_loopback() {
        return Err(failed());
    }
    let mut reply = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| failed())?
        .get(format!("http://{addr}/"))
        .send()
        .await
        .map_err(|_| failed())?;
    if reply.status() != 200 {
        return Err(failed());
    }
    let mut bytes = Vec::new();
    while let Some(part) = reply.chunk().await.map_err(|_| failed())? {
        if bytes.len() + part.len() > 4096 {
            return Err(failed());
        }
        bytes.extend_from_slice(&part);
    }
    let info: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
    if info["name"] != "magpie" {
        return Err(failed());
    }
    Ok(())
}
