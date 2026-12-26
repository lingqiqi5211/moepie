//! System One capability feeds. A valid empty array retires the old feed.
//! A missing array, a truncated document or an HTTP error preserves it.
use super::{
    FetchError, Fetcher, Kind, Model,
    page::Format,
    transport::{Request, url},
};
use crate::providers::ProviderSettings;
use moepie_protocol::vendor::Vendor;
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
        self.read(
            &bytes,
            at.host_str().map(Vendor::from_host) == Some(Vendor::OllamaCloud),
        )
    }
    fn read(self, bytes: &[u8], cloud: bool) -> Result<Vec<Model>, FetchError> {
        let mut models = Vec::new();
        match self {
            Self::Ollama => {
                for row in rows::<Ollama>(bytes, Envelope::Models)? {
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
                for row in rows::<Omlx>(bytes, Envelope::Models)? {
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
                for row in rows::<Mlx>(bytes, Envelope::DataOrModels)? {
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
                for row in rows::<Llama>(bytes, Envelope::Data)? {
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
fn strings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let items: Vec<Option<String>> = super::null_default(d)?;
    Ok(items.into_iter().flatten().collect())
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

enum Envelope {
    Data,
    Models,
    DataOrModels,
}

fn rows<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    envelope: Envelope,
) -> Result<Vec<T>, FetchError> {
    #[derive(Deserialize)]
    struct Page<T> {
        data: Option<Vec<Option<T>>>,
        models: Option<Vec<Option<T>>>,
        error: Option<serde_json::Value>,
    }
    let page: Page<T> = serde_json::from_slice(bytes).map_err(|_| FetchError::Malformed)?;
    if page.error.is_some_and(|e| e != "") {
        return Err(FetchError::Malformed);
    }
    match envelope {
        Envelope::Data => page.data,
        Envelope::Models => page.models,
        Envelope::DataOrModels => page.data.or(page.models),
    }
    .map(|rows| rows.into_iter().flatten().collect())
    .ok_or(FetchError::Malformed)
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Ollama {
    #[serde(deserialize_with = "super::null_default")]
    name: String,
    #[serde(deserialize_with = "super::null_default")]
    model: String,
    #[serde(deserialize_with = "super::null_default")]
    remote_host: String,
    #[serde(deserialize_with = "strings")]
    capabilities: Vec<String>,
    #[serde(deserialize_with = "super::null_default")]
    details: Details,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Details {
    #[serde(deserialize_with = "super::null_default")]
    context_length: i64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Omlx {
    #[serde(deserialize_with = "super::null_default")]
    id: String,
    #[serde(deserialize_with = "super::null_default")]
    model_alias: String,
    #[serde(deserialize_with = "super::null_default")]
    model_type: String,
    #[serde(deserialize_with = "super::null_default")]
    engine_type: String,
    #[serde(deserialize_with = "super::null_default")]
    is_hidden: bool,
    #[serde(deserialize_with = "super::null_default")]
    max_context_window: i64,
    #[serde(deserialize_with = "super::null_default")]
    model_context_length: i64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Mlx {
    #[serde(deserialize_with = "super::null_default")]
    id: String,
    #[serde(deserialize_with = "strings")]
    capabilities: Vec<String>,
    #[serde(deserialize_with = "strings")]
    input_modalities: Vec<String>,
    #[serde(deserialize_with = "super::null_default")]
    max_model_len: i64,
    #[serde(deserialize_with = "super::null_default")]
    context_length: i64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Llama {
    #[serde(deserialize_with = "super::null_default")]
    id: String,
    #[serde(deserialize_with = "super::null_default")]
    architecture: Architecture,
    #[serde(deserialize_with = "super::null_default")]
    meta: Meta,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Architecture {
    #[serde(deserialize_with = "strings")]
    input_modalities: Vec<String>,
    #[serde(deserialize_with = "strings")]
    output_modalities: Vec<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    #[serde(deserialize_with = "super::null_default")]
    n_ctx: i64,
}
