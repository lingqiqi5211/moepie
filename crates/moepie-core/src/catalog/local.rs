//! System One capability feeds. A valid empty array retires the old feed.
//! A missing array, a truncated document or an HTTP error preserves it.
use super::{
    FetchError, Fetcher, Kind, Model,
    page::Format,
    transport::{Request, url},
};
use crate::providers::ProviderSettings;
use serde::Deserialize;
use tokio::time::timeout;

#[derive(Clone, Copy)]
pub(super) enum Service {
    Ollama,
    Omlx,
    Mlx,
    Llama,
}

impl Service {
    pub fn of(p: &ProviderSettings) -> Option<Self> {
        match p.preset.as_deref()? {
            "ollama" | "ollama-cloud" => Some(Self::Ollama),
            "omlx" => Some(Self::Omlx),
            "mlx-serve" => Some(Self::Mlx),
            "llamacpp" => Some(Self::Llama),
            _ => None,
        }
    }
    fn endpoint(self, base: &str) -> String {
        let base = base.trim_end_matches('/');
        match self {
            Self::Ollama => format!("{}/api/tags", base.strip_suffix("/v1").unwrap_or(base)),
            Self::Omlx => format!("{base}/models/status"),
            Self::Mlx | Self::Llama => format!("{base}/models"),
        }
    }
    pub async fn fetch(
        self,
        http: &Fetcher<'_>,
        base: &str,
        req: &Request<'_>,
    ) -> Result<Vec<Model>, FetchError> {
        let at = url(&self.endpoint(base))?;
        let headers = req.headers(Format::Decisions, false, "")?;
        let (status, bytes) = timeout(http.deadline, http.get(&at, req.proxy, headers, 1 << 20))
            .await
            .map_err(|_| FetchError::Timeout)??;
        if status != 200 {
            return Err(FetchError::Status(status));
        }
        self.read(&bytes, at.host_str() == Some("ollama.com"))
    }
    fn read(self, bytes: &[u8], cloud: bool) -> Result<Vec<Model>, FetchError> {
        let mut models = Vec::new();
        match self {
            Self::Ollama => {
                for row in rows::<Ollama>(bytes, false, true)? {
                    if has(&row.capabilities, "decision") {
                        let id = first(row.model, row.name);
                        let fallback = if cloud || !row.remote_host.is_empty() {
                            65536
                        } else {
                            0
                        };
                        models.push(classifier(
                            id,
                            positive(row.details.context_length, fallback),
                            Some(has(&row.capabilities, "vision")),
                            vec![],
                        ));
                    }
                }
            }
            Self::Omlx => {
                for row in rows::<Omlx>(bytes, false, true)? {
                    if !row.id.is_empty()
                        && !row.is_hidden
                        && (row.model_type == "decision" || row.engine_type == "decision")
                    {
                        models.push(classifier(
                            first(row.model_alias, row.id),
                            positive(row.max_context_window, row.model_context_length),
                            Some(true),
                            vec![],
                        ));
                    }
                }
            }
            Self::Mlx => {
                for row in rows::<Mlx>(bytes, true, true)? {
                    if has(&row.capabilities, "decisions") {
                        models.push(classifier(
                            row.id,
                            positive(row.max_model_len, row.context_length),
                            None,
                            row.input_modalities,
                        ));
                    }
                }
            }
            Self::Llama => {
                for row in rows::<Llama>(bytes, true, false)? {
                    if has(&row.architecture.output_modalities, "decisions") {
                        models.push(classifier(
                            row.id,
                            row.meta.n_ctx,
                            None,
                            row.architecture.input_modalities,
                        ));
                    }
                }
            }
        }
        models.retain(|m| !m.id.trim().is_empty());
        Ok(models)
    }
}
fn first(a: String, b: String) -> String {
    if a.is_empty() { b } else { a }
}
fn positive(a: i64, b: i64) -> i64 {
    if a > 0 { a } else { b }
}
fn has(list: &[String], value: &str) -> bool {
    list.iter().any(|s| s == value)
}
fn classifier(id: String, context: i64, images: Option<bool>, inputs: Vec<String>) -> Model {
    let image_input = images.or_else(|| (!inputs.is_empty()).then(|| has(&inputs, "image")));
    Model {
        name: id.clone(),
        id,
        kind: Kind::Decision,
        context: context.try_into().unwrap_or_default(),
        image_input,
        images: image_input.unwrap_or_default(),
        inputs: (!inputs.is_empty()).then_some(inputs),
        ..Model::default()
    }
}
fn rows<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    data: bool,
    models: bool,
) -> Result<Vec<T>, FetchError> {
    #[derive(Deserialize)]
    struct Page<T> {
        data: Option<Vec<T>>,
        models: Option<Vec<T>>,
        error: Option<serde::de::IgnoredAny>,
    }
    let page: Page<T> = serde_json::from_slice(bytes).map_err(|_| FetchError::Malformed)?;
    if page.error.is_some() {
        return Err(FetchError::Malformed);
    }
    page.data
        .filter(|_| data)
        .or_else(|| page.models.filter(|_| models))
        .ok_or(FetchError::Malformed)
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Ollama {
    name: String,
    model: String,
    remote_host: String,
    capabilities: Vec<String>,
    details: Details,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Details {
    context_length: i64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Omlx {
    id: String,
    model_alias: String,
    model_type: String,
    engine_type: String,
    is_hidden: bool,
    max_context_window: i64,
    model_context_length: i64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Mlx {
    id: String,
    capabilities: Vec<String>,
    input_modalities: Vec<String>,
    max_model_len: i64,
    context_length: i64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Llama {
    id: String,
    architecture: Architecture,
    meta: Meta,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Architecture {
    input_modalities: Vec<String>,
    output_modalities: Vec<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    n_ctx: i64,
}
