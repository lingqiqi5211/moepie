//! One publication slot per running gateway. Readers clone a pointer only.
use moepie_gateway::live::{Generation, Live};
use std::sync::{Arc, RwLock};

pub struct Published(RwLock<Arc<Generation>>);

impl Published {
    pub fn new(initial: Generation) -> Self {
        Self(RwLock::new(Arc::new(initial)))
    }
}

impl Live for Published {
    fn current(&self) -> Arc<Generation> {
        self.0.read().unwrap().clone()
    }
}
