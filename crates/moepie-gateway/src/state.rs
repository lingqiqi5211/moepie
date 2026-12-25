use crate::{Sockets, history, vendor};
use moepie_core::providers::Catalog;
use reqwest::Client;
use std::sync::Arc;
#[derive(Clone)]
pub(super) struct Gateway {
    pub(super) catalog: Arc<Catalog>,
    pub(super) client: Client,
    pub(super) post: fn(&Client, reqwest::Url) -> reqwest::RequestBuilder,
    pub(super) learned: vendor::Learned,
    pub(super) history: history::History,
    pub(super) sockets: Sockets,
}

impl Gateway {
    pub(super) fn new(catalog: Catalog, sockets: Sockets, client: Client) -> Self {
        Self {
            catalog: Arc::new(catalog),
            client,
            post: Client::post,
            learned: Default::default(),
            history: Default::default(),
            sockets,
        }
    }
}
