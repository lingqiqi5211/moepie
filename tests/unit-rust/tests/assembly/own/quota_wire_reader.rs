use super::*;
use futures_util::future::BoxFuture;
use moepie_core::{
    accounts::AccountKey,
    providers::{GatewayConfig, ProviderSet},
    quotas::{Failure, key::Kind},
};
use moepie_gateway::{
    Gateway, Services, Sockets,
    live::Frame,
    own::quotas::{Reader, Reading, Request},
};
use std::sync::RwLock;

struct LoopbackReader {
    http: Client,
    origin: SocketAddr,
}

impl Reader for LoopbackReader {
    fn sample<'a>(
        &'a self,
        _: &'a Frame,
        _: &'a AccountKey,
        _: &'a str,
        _: Request,
    ) -> BoxFuture<'a, Result<Option<Reading>, Failure>> {
        Box::pin(async { Ok(None) })
    }

    fn sample_key<'a>(
        &'a self,
        _: &'a Frame,
        account: &'a AccountKey,
        kind: Kind,
        _: bool,
    ) -> BoxFuture<'a, Result<Option<Card>, Failure>> {
        Box::pin(async move {
            let url = format!(
                "http://{}/samples/{}/{}",
                self.origin,
                kind.name(),
                account.id
            );
            let response = self
                .http
                .get(url)
                .send()
                .await
                .map_err(|_| Failure::Temporary)?;
            if !response.status().is_success() {
                return Err(Failure::http(response.status().as_u16()));
            }
            let mut card: Card = response.json().await.map_err(|_| Failure::Unavailable)?;
            card.wide_balance = kind == Kind::Balance;
            Ok(Some(card))
        })
    }

    fn sample_account_plan<'a>(
        &'a self,
        frame: &'a Frame,
        seat: &'a AccountKey,
        user: &'a str,
    ) -> moepie_gateway::own::quotas::PlanRead<'a> {
        Box::pin(async move {
            let p = frame.generation.providers.get(&seat.provider).unwrap();
            let src = moepie_core::quotas::key::account::Source::of(p).unwrap();
            let mut card = self
                .sample_key(frame, seat, Kind::Plan, true)
                .await?
                .unwrap();
            card.user = user.to_owned();
            Ok(vec![(src.tag(), card)])
        })
    }
}

pub(super) fn frame(p: ProviderSettings, serial: u64) -> Arc<Frame> {
    let mut frame = Frame::explicit(GatewayConfig {
        providers: ProviderSet {
            version: 1,
            providers: vec![p],
        },
        signatures: None,
    });
    Arc::get_mut(&mut frame.generation).unwrap().serial = serial;
    Arc::new(frame)
}

pub(super) async fn gateway_link(
    clock: Arc<dyn moepie_core::clock::Clock>,
    active: Arc<RwLock<Arc<Frame>>>,
    origin: SocketAddr,
) -> (SocketAddr, JoinHandle<std::io::Result<()>>) {
    let (addr, task, _) = observed_gateway(clock, active, origin).await;
    (addr, task)
}

pub(super) async fn observed_gateway(
    clock: Arc<dyn moepie_core::clock::Clock>,
    active: Arc<RwLock<Arc<Frame>>>,
    origin: SocketAddr,
) -> (SocketAddr, JoinHandle<std::io::Result<()>>, Gateway) {
    let http = client();
    let mut services = Services::memory(clock);
    services.quota_reader = Some(Arc::new(LoopbackReader {
        http: http.clone(),
        origin,
    }));
    let gateway = Gateway::listen(
        move || active.read().unwrap().clone(),
        Sockets::default(),
        http,
        services,
    );
    let inbound = socket().await;
    let addr = inbound.local_addr().unwrap();
    let routes = moepie_gateway::routes(gateway.clone());
    let task = tokio::spawn(async move {
        axum::serve(
            inbound,
            routes.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    (addr, task, gateway)
}
