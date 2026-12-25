use crate::{Sockets, history, vendor};
use moepie_core::providers::Catalog;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::sync::Arc;

// Also used by continuation handles. Never key durable listener state by
// a catalog address, a mutable provider label or a plaintext credential.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Credential {
    pub provider: String,
    key: [u8; 32],
}
impl Credential {
    pub fn new(id: &str, key: &[u8], url: &reqwest::Url) -> Self {
        // Url already canonicalizes the scheme, host, default port and path.
        // Count and generation share the configured Messages endpoint.
        let endpoint = url.as_str().split(['?', '#']).next().unwrap_or_default();
        let endpoint = endpoint.strip_suffix("/count_tokens").unwrap_or(endpoint);
        Self {
            provider: id.to_owned(),
            key: Sha256::new()
                .chain_update(Sha256::digest(key))
                .chain_update(endpoint.as_bytes())
                .finalize()
                .into(),
        }
    }
}

#[derive(Default)]
pub(super) struct Listener {
    pub learned: vendor::Learned,
    pub history: history::History,
    pub recall: crate::recall::Recall,
}

#[derive(Clone)]
pub(super) struct Gateway {
    pub(super) catalog: Arc<Catalog>,
    pub(super) client: Client,
    pub(super) post: fn(&Client, reqwest::Url) -> reqwest::RequestBuilder,
    pub(super) listener: Arc<Listener>,
    pub(super) sockets: Sockets,
}

impl Gateway {
    pub(super) fn new(catalog: Catalog, sockets: Sockets, client: Client) -> Self {
        Self {
            catalog: Arc::new(catalog),
            client,
            post: Client::post,
            listener: Default::default(),
            sockets,
        }
    }
}
