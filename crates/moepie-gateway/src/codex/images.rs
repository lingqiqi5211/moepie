//! Fit embedded Responses images before signing and compressing a Codex turn.
mod cache;
mod codec;

use axum::body::Bytes;
use cache::{Cache, Key};
use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;
use std::{
    fmt,
    sync::{Arc, Mutex},
};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, oneshot},
};

const MIB: usize = 1 << 20;
const MAX_IMAGE: usize = 320 * MIB;
const MAX_BATCH: usize = 512 * MIB;
const WORKERS: usize = 4;

/// One bound for decoding across the listener's requests. A worker keeps its
/// allocation permits even if the client disconnects while the codec runs.
pub struct Images {
    workers: Arc<Semaphore>,
    memory: Arc<Semaphore>,
    cache: Mutex<Cache>,
}

impl Default for Images {
    fn default() -> Self {
        Self {
            workers: Arc::new(Semaphore::new(WORKERS)),
            memory: Arc::new(Semaphore::new(MAX_BATCH / MIB)),
            cache: Mutex::default(),
        }
    }
}

impl Images {
    pub async fn fit(self: &Arc<Self>, body: Bytes) -> Bytes {
        if !body
            .windows(b"input_image".len())
            .any(|w| w == b"input_image")
        {
            return body;
        }
        let Ok(worker) = self.workers.clone().acquire_owned().await else {
            return body;
        };
        let images = self.clone();
        let runtime = Handle::current();
        let (waiting, disconnected) = oneshot::channel();
        let original = body.clone();
        let job = tokio::task::spawn_blocking(move || {
            let _worker = worker;
            images.fit_body(
                body,
                Cancellation {
                    runtime,
                    disconnected,
                },
            )
        });
        let result = job.await.unwrap_or(original);
        drop(waiting);
        result
    }

    fn fit_body(&self, body: Bytes, mut cancel: Cancellation) -> Bytes {
        let Ok(input) = serde_json::from_slice::<Turn>(&body) else {
            return body;
        };
        self.cache
            .lock()
            .unwrap()
            .prune(tokio::time::Instant::now());
        let mut edits = Edits::default();
        for_each(input.input, |item| {
            let Ok(item) = serde_json::from_str::<Item>(item.get()) else {
                return;
            };
            for parts in [item.content, item.output] {
                for_each(parts, |part| {
                    if cancel.closed() {
                        return;
                    }
                    let Some((url, detail)) = image(part) else {
                        return;
                    };
                    let Some(new) = self.fit_url(url, detail, &mut cancel) else {
                        return;
                    };
                    let start = url.get().as_ptr() as usize - body.as_ptr() as usize;
                    edits.push(start, url.get().len(), new);
                });
            }
        });
        edits.replace(body)
    }

    fn fit_url(
        &self,
        url: &RawValue,
        detail: codec::Detail,
        cancel: &mut Cancellation,
    ) -> Option<Arc<str>> {
        let raw = url.get();
        let escaped = raw.as_bytes().contains(&b'\\');
        if !escaped && !raw.starts_with("\"data:") {
            return None;
        }
        let key = Key::new(raw, detail);
        let now = tokio::time::Instant::now();
        if let Some(result) = self.cache.lock().unwrap().get(key, now) {
            return result;
        }
        let result = if escaped {
            self.fit_escaped(raw, detail, cancel)?
        } else {
            let url = raw.strip_prefix('"')?.strip_suffix('"')?;
            if let Some(work) = codec::Work::read(url, detail) {
                let _memory = cancel.reserve(&self.memory, work.bytes())?;
                work.fit().map(Arc::from)
            } else {
                None
            }
        };
        if !cancel.closed() {
            self.cache.lock().unwrap().put(key, now, result.clone());
        }
        result
    }

    fn fit_escaped(
        &self,
        raw: &str,
        detail: codec::Detail,
        cancel: &mut Cancellation,
    ) -> Option<Option<Arc<str>>> {
        // One reservation covers the JSON string and any later image work.
        let overhead = raw.len().checked_mul(3)?;
        if overhead >= MAX_IMAGE {
            return Some(None);
        }
        let _memory = cancel.reserve(&self.memory, MAX_IMAGE)?;
        let url: String = serde_json::from_str(raw).ok()?;
        Some(
            codec::Work::read(&url, detail)
                .filter(|work| work.bytes() <= MAX_IMAGE - overhead)
                .and_then(codec::Work::fit)
                .map(Arc::from),
        )
    }
}

struct Cancellation {
    runtime: Handle,
    disconnected: oneshot::Receiver<()>,
}

impl Cancellation {
    fn closed(&mut self) -> bool {
        matches!(
            self.disconnected.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        )
    }

    fn reserve(
        &mut self,
        memory: &Arc<Semaphore>,
        bytes: usize,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let count = u32::try_from(bytes.div_ceil(MIB)).ok()?;
        self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = &mut self.disconnected => None,
                permit = memory.clone().acquire_many_owned(count) => permit.ok(),
            }
        })
    }
}

#[derive(Deserialize)]
struct Turn<'a> {
    #[serde(borrow)]
    input: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Item<'a> {
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    output: Option<&'a RawValue>,
}

fn image(raw: &RawValue) -> Option<(&RawValue, codec::Detail)> {
    #[derive(Deserialize)]
    struct Fields<'a> {
        #[serde(borrow, rename = "type")]
        kind: std::borrow::Cow<'a, str>,
        #[serde(borrow)]
        detail: Option<std::borrow::Cow<'a, str>>,
        #[serde(borrow)]
        image_url: &'a RawValue,
    }
    let fields = serde_json::from_str::<Fields>(raw.get()).ok()?;
    if fields.kind != "input_image" || !fields.image_url.get().starts_with('"') {
        return None;
    }
    Some((
        fields.image_url,
        codec::Detail::new(fields.detail.as_deref().unwrap_or(""))?,
    ))
}

// Parse one item at a time. A large array of text or nulls needs no second
// allocation proportional to the number of entries.
fn for_each<'a>(value: Option<&'a RawValue>, read: impl FnMut(&'a RawValue)) {
    struct Items<F>(F);
    impl<'a, F: FnMut(&'a RawValue)> de::Visitor<'a> for Items<F> {
        type Value = ();
        fn expecting(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt.write_str("a Responses array")
        }
        fn visit_seq<A: de::SeqAccess<'a>>(mut self, mut list: A) -> Result<(), A::Error> {
            while let Some(item) = list.next_element::<&RawValue>()? {
                (self.0)(item);
            }
            Ok(())
        }
    }
    if let Some(value) = value {
        let _ = serde_json::Deserializer::from_str(value.get()).deserialize_seq(Items(read));
    }
}

#[derive(Default)]
struct Edits {
    urls: Vec<(usize, usize, Arc<str>)>,
    replaced: usize,
    inserted: usize,
}

impl Edits {
    fn push(&mut self, start: usize, len: usize, new: Arc<str>) {
        let added = new.len() + 2;
        if self.inserted.saturating_add(added) <= MAX_BATCH {
            self.urls.push((start, start + len, new));
            self.replaced += len;
            self.inserted += added;
        }
    }

    fn replace(mut self, body: Bytes) -> Bytes {
        let len = body.len() - self.replaced + self.inserted;
        if self.urls.is_empty() || len > crate::body::LIMIT {
            return body;
        }
        self.urls.sort_unstable_by_key(|edit| edit.0);
        let mut out = Vec::with_capacity(len);
        let mut last = 0;
        for (start, end, url) in self.urls {
            out.extend_from_slice(&body[last..start]);
            out.push(b'"');
            out.extend_from_slice(url.as_bytes());
            out.push(b'"');
            last = end;
        }
        out.extend_from_slice(&body[last..]);
        out.into()
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/codex_backend/image_codec.rs"]
mod tests;
