use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method},
    middleware::Next,
    response::Response,
};
use moepie_core::providers::client_shapes;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

pub(super) struct Samples {
    root: PathBuf,
    saved: Mutex<Option<HeaderMap>>,
}

impl Samples {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            saved: Mutex::new(None),
        }
    }

    async fn note(&self, headers: &HeaderMap) {
        let Some(shape) = client_shapes::filter(headers) else {
            return;
        };
        // An in-flight sample is sufficient. Relay requests need not queue
        // behind another request's disk access.
        let Ok(mut saved) = self.saved.try_lock() else {
            return;
        };
        if saved.as_ref() == Some(&shape) {
            return;
        }
        let root = self.root.clone();
        if let Ok(Ok(shape)) = tokio::task::spawn_blocking(move || {
            client_shapes::save_claude(&root, &shape).map(|()| shape)
        })
        .await
        {
            *saved = Some(shape);
        }
    }
}

pub(super) async fn capture(
    State(samples): State<Arc<Samples>>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::POST
        && matches!(req.uri().path(), crate::MESSAGES | crate::SHORT_MESSAGES)
        && req.extensions().get::<crate::guard::Caller>().is_some()
    {
        samples.note(req.headers()).await;
    }
    next.run(req).await
}
