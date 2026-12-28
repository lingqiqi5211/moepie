//! Merge signed-in Codex metadata with the caller's already authorized catalog.
//! The host supplies the cache, resolved native picks, window overrides and tag.
use super::compact::Buffered;
use axum::http::{HeaderMap, HeaderValue};
use moepie_core::catalog::{Entry, nearest_effort};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const APP_LIST: usize = 100;
const CATALOG_LIMIT: usize = 1 << 20;
#[derive(Default)]
pub struct Options {
    pub picked: Option<HashSet<String>>,
    /// Includes models disabled by the gateway or hidden in the native list.
    pub off: HashSet<String>,
    pub windows: HashMap<String, (u32, u32)>,
    pub order: Option<HashMap<String, usize>>,
    pub used: Vec<String>,
    pub own_only: bool,
    pub tag: String,
}
fn slug(v: &Value) -> &str {
    v["slug"].as_str().unwrap_or_default()
}
fn hidden(v: &Value) -> bool {
    v["visibility"] == "hide"
}
fn window(v: &mut Value, (context, max): (u32, u32)) {
    if context == 0 {
        return;
    }
    v["context_window"] = context.into();
    if max > 0 {
        v["max_context_window"] = max.into();
    }
    if v["max_context_window"]
        .as_f64()
        .is_some_and(|n| n < f64::from(context))
    {
        v["max_context_window"] = context.into();
    }
}
fn priority(v: &Value, i: usize) -> i64 {
    v["priority"].as_f64().map_or(i as i64, |n| n as i64)
}
fn rank(list: &mut [Value]) {
    for (i, v) in list.iter_mut().enumerate() {
        if v.is_object() {
            v["priority"] = (i + 1).into();
        }
    }
}
fn fit(list: Vec<Value>, used: &[String], own: impl Fn(&str) -> bool) -> Vec<Value> {
    let mut rows: Vec<_> = list.into_iter().enumerate().collect();
    rows.sort_by_key(|(i, v)| (hidden(v), priority(v, *i)));
    let shown = rows.partition_point(|(_, v)| !hidden(v));
    if shown > APP_LIST {
        let mut promote = HashSet::new();
        let mut positions = HashMap::new();
        for (i, (_, v)) in rows[..shown].iter().enumerate() {
            let id = slug(v);
            if promote.len() < APP_LIST && own(id) {
                promote.insert(i);
            }
            positions.insert(id.to_owned(), i);
            positions.entry(format!("codex/{id}")).or_insert(i);
        }
        for id in used {
            if promote.len() < APP_LIST
                && let Some(i) = positions.get(id)
            {
                promote.insert(*i);
            }
        }
        let mut room = APP_LIST - promote.len();
        for (i, (place, _)) in rows[..shown].iter_mut().enumerate() {
            *place = if promote.contains(&i) {
                0
            } else if room > 0 {
                room -= 1;
                0
            } else {
                1
            };
        }
        rows[..shown].sort_by_key(|(place, _)| *place);
    }
    let mut out: Vec<_> = rows.into_iter().map(|(_, v)| v).collect();
    rank(&mut out);
    out
}
impl Options {
    /// `listed` contains Codex wire entries, already scoped to this caller.
    /// Unknown backend fields and hidden internal models survive narrowing.
    pub fn merge(&self, mut own: Vec<Value>, listed: &[Value]) -> Vec<Value> {
        own.retain(|v| {
            let id = slug(v);
            !self.off.contains(id)
                && (id.is_empty()
                    || hidden(v)
                    || self.picked.as_ref().is_none_or(|set| set.contains(id)))
        });
        for v in &mut own {
            if v.is_object()
                && let Some(&size) = self.windows.get(slug(v))
            {
                window(v, size);
            }
        }
        let mine: HashSet<_> = own
            .iter()
            .map(slug)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        if !self.own_only {
            let offset = own.len() + 101;
            for (i, v) in listed.iter().enumerate() {
                let mut row = v.clone();
                if row.is_object() {
                    row["priority"] = (offset + i).into();
                }
                own.push(row);
            }
        }
        if let Some(order) = &self.order {
            let mut rows: Vec<_> = own.into_iter().enumerate().collect();
            rows.sort_by_key(|(i, v)| {
                (
                    order.get(slug(v)).copied().unwrap_or(order.len()),
                    priority(v, *i),
                )
            });
            own = rows.into_iter().map(|(_, v)| v).collect();
            rank(&mut own);
        }
        fit(own, &self.used, |id| mine.contains(id))
    }
    pub fn tagged(&self, etag: &str) -> String {
        let mut tag = self.tag.clone();
        if !self.own_only && !self.used.is_empty() {
            let mut used = self.used.clone();
            used.sort();
            let entries = used
                .iter()
                .map(|s| moepie_protocol::quirks::codex::quote(s))
                .collect::<Vec<_>>();
            let hash = Sha256::digest(format!("[{}]", entries.join(",")));
            tag.push_str(&format!(".{hash:x}")[..13]);
        }
        if etag.len() > 1
            && let Some(prefix) = etag.strip_suffix('"')
        {
            format!("{prefix}+magpie-{tag}\"")
        } else {
            format!("{etag}+magpie-{tag}")
        }
    }
    pub fn tag_headers(&self, h: &mut HeaderMap) {
        if let Some(v) = h
            .get("x-models-etag")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            && let Ok(value) = HeaderValue::from_str(&self.tagged(v))
        {
            h.insert("x-models-etag", value);
        }
    }
    /// A revoked login may use the supplied cache. Keep only the status, media
    /// type and body of other denials. An empty successful list overrides cache.
    pub fn reply(
        &self,
        upstream: Option<Buffered>,
        cache: Vec<Value>,
        listed: &[Value],
    ) -> Buffered {
        self.reply_with(upstream.as_ref(), cache, listed, |_| true)
    }
    pub(super) fn reply_with(
        &self,
        upstream: Option<&Buffered>,
        cache: Vec<Value>,
        listed: &[Value],
        enabled: impl Fn(&str) -> bool,
    ) -> Buffered {
        let mut own = cache;
        let mut etag = String::new();
        if let Some(r) = upstream {
            if matches!(r.status.as_u16(), 401 | 403)
                && !moepie_core::outage::revoked_sign_in(r.status.as_u16(), &r.body)
            {
                let mut headers = HeaderMap::new();
                if let Some(v) = r.headers.get("content-type") {
                    headers.insert("content-type", v.clone());
                }
                return Buffered {
                    status: r.status,
                    headers,
                    body: r.body.clone(),
                };
            }
            #[derive(serde::Deserialize)]
            struct List {
                models: Vec<Value>,
            }
            if r.status.is_success()
                && r.body.len() <= 16 << 20
                && let Ok(list) = serde_json::from_slice::<List>(&r.body)
            {
                own = list.models;
                etag = r
                    .headers
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .into();
            }
        }
        own.retain(|entry| slug(entry).is_empty() || enabled(slug(entry)));
        let mut result = output(
            json!({"models":self.merge(own,listed)})
                .to_string()
                .into_bytes(),
        );
        if let Ok(v) = HeaderValue::from_str(&self.tagged(&etag)) {
            result.headers.insert("etag", v);
        }
        result
    }
}
fn output(body: Vec<u8>) -> Buffered {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    Buffered {
        status: axum::http::StatusCode::OK,
        headers,
        body,
    }
}

/// GET /v1/codex/models. Skip a large row whole and continue fitting smaller ones.
pub fn catalog(list: Vec<Value>, used: &[String]) -> Buffered {
    let mut body = br#"{"models":["#.to_vec();
    let mut omitted = 0usize;
    for v in fit(list, used, |s| s.starts_with("codex/")) {
        let row = serde_json::to_vec(&v).unwrap();
        if body.len() + 1 + row.len() + 3 > CATALOG_LIMIT {
            omitted += 1;
            continue;
        }
        if !body.ends_with(b"[") {
            body.push(b',');
        }
        body.extend(row);
    }
    body.extend(b"]}\n");
    let mut result = output(body);
    if omitted > 0 {
        result.headers.insert("x-magpie-left-out", omitted.into());
    }
    result
}

fn reasoning(row: &mut Value, efforts: &[String], effort: &str, synthetic: bool) {
    let levels = row["supported_reasoning_levels"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if !synthetic
        && levels
            .iter()
            .filter_map(|v| v["effort"].as_str().filter(|s| !s.is_empty()))
            .eq(efforts.iter())
    {
        return;
    }
    row["supported_reasoning_levels"] = efforts
        .iter()
        .map(|ef| {
            levels
                .iter()
                .rev()
                .find(|v| v["effort"] == *ef)
                .cloned()
                .unwrap_or_else(|| {
                    if synthetic {
                        json!({"effort":ef,"description":""})
                    } else {
                        json!({"effort":ef})
                    }
                })
        })
        .collect::<Vec<_>>()
        .into();
    if !efforts
        .iter()
        .any(|ef| row["default_reasoning_level"] == *ef)
    {
        let want = nearest_effort(effort, efforts);
        let selected = [want, "medium", "high"]
            .into_iter()
            .find(|v| !v.is_empty() && efforts.iter().any(|ef| ef == v))
            .or_else(|| efforts.first().map(String::as_str));
        row["default_reasoning_level"] = json!(selected);
    }
}
fn defaults(row: &mut Value, e: &Entry) {
    let id = &e.id;
    if !e.images && !id.starts_with("group/") && !id.starts_with("auto/") {
        row["description"] = format!(
            "{} (text only: Accepts images is in its provider's Names & levels in magpie)",
            e.model.name
        )
        .into();
    }
    let name = id.rsplit('/').next().unwrap().to_ascii_lowercase();
    if !id.starts_with("group/")
        && name.strip_prefix("deepseek-").is_some_and(|s| {
            matches!(
                s.as_bytes(),
                [b'v', b'4'..=b'9', ..] | [b'v', b'0'..=b'9', b'0'..=b'9', ..]
            ) || ["flash", "pro", "chat", "reasoner"]
                .iter()
                .any(|k| s.starts_with(k))
        })
    {
        row["shell_type"] = "shell_command".into();
        row["support_verbosity"] = true.into();
        row["default_verbosity"] = "low".into();
        row["default_reasoning_summary"] = "none".into();
        if e.images && id.starts_with("deepseek/") {
            row["supports_image_detail_original"] = true.into();
        }
    }
}

/// Effective working window, with the origin of the global setting preserved.
#[derive(Clone, Copy)]
pub enum Window {
    Default(u32),
    Configured(u32),
}

/// Use the original vendor entry when available. The snapshot supplies resolved
/// tiers, the client's instructions and working window, without reading settings.
pub fn listed(e: &Entry, prompt: &str, effort: &str, tiers: &[Value], working: Window) -> Value {
    let m = &e.model;
    let raw = m
        .codex
        .as_ref()
        .and_then(|v| serde_json::from_str::<Value>(v.get()).ok())
        .filter(Value::is_object);
    let synthetic = raw.is_none();
    let mut row=raw.unwrap_or_else(||json!({
        "description":m.name,"base_instructions":prompt,"shell_type":"unified_exec","supported_in_api":true,
        "support_verbosity":false,"default_verbosity":null,"apply_patch_tool_type":"freeform",
        "truncation_policy":{"mode":"tokens","limit":10000},"experimental_supported_tools":[],"input_modalities":["text"],
        "service_tiers":tiers,"supports_search_tool":true,"supports_parallel_tool_calls":true,"supports_reasoning_summaries":!m.efforts.is_empty()
    }));
    let o = row.as_object_mut().unwrap();
    o.remove("availability_nux");
    o.remove("upgrade");
    row["slug"] = e.id.clone().into();
    row["display_name"] = m.name.clone().into();
    row["visibility"] = "list".into();
    if row["base_instructions"].as_str().is_none_or(str::is_empty) {
        row["base_instructions"] = prompt.into();
    }
    window(&mut row, (m.context, 0));
    if e.id.starts_with("codex/") && !synthetic {
        return row;
    }
    if synthetic {
        defaults(&mut row, e);
    }
    let desc = row["description"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(&m.name);
    row["description"] = format!("{desc} via magpie").into();
    let cap = match (e.compact, working) {
        (0, Window::Default(_)) if !synthetic => 0,
        (0, Window::Default(w) | Window::Configured(w)) => w,
        (explicit, _) => explicit,
    };
    if cap > 0 && cap < m.context {
        row["auto_compact_token_limit"] = cap.into();
    }
    reasoning(&mut row, &m.efforts, effort, synthetic);
    if let Some(input) = row
        .get_mut("input_modalities")
        .and_then(Value::as_array_mut)
    {
        if !e.images {
            input.retain(|v| v != "image");
        } else if !input.iter().any(|v| v == "image") {
            input.push("image".into());
        }
    }
    row
}
