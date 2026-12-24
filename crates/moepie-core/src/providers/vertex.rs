//! Project settings kept under the private `discovery.vertex` map.
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vertex {
    pub project: String,
    pub location: String,
    pub credentials: String,
    pub impersonate: String,
}
