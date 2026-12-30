//! Google account HTTP requests. Selection, aliases and nonce generation are
//! per attempt. OAuth and project discovery stay outside the gateway.
use crate::{
    codex::upstream::{Error, agent, bearer},
    plan::Candidate,
};
use axum::http::{HeaderValue, Method};
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol, ir,
    quirks::code_assist::{self, Account},
    reply,
    vendor::{AI_CODE, ANTIGRAVITY as AGY, CODE_ASSIST as GEMINI},
};
use reqwest::{Request, Url};
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env::consts::{ARCH, OS},
};

pub const GEMINI_VERSION: &str = "0.61.0";

pub fn user_agent(agent: &str, model: &str) -> String {
    if agent == "antigravity" {
        let os = if OS == "macos" { "darwin" } else { OS };
        let arch = match ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            _ => ARCH,
        };
        return format!("antigravity/hub/2.9.1 {os}/{arch}");
    }
    let platform = match OS {
        "macos" => "darwin",
        "windows" => "win32",
        _ => OS,
    };
    let arch = match ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => ARCH,
    };
    let model = if model.is_empty() {
        "gemini-2.5-pro"
    } else {
        model
    };
    format!("GeminiCLI/{GEMINI_VERSION}/{model} ({platform}; {arch}; terminal)")
}

type Fields = BTreeMap<String, Box<RawValue>>;

pub struct Login<'a> {
    pub id: &'a str,
    pub token: &'a str,
    pub user_agent: &'a str,
    pub project: &'a str,
    pub unified: bool,
}
pub struct Variant<'a> {
    pub sent: &'a str,
    pub wire: &'a str,
    pub tier: Option<&'a str>,
    pub prompt_as_written: bool,
    pub nonce: &'a str,
}

fn session(request: &Fields, nonce: &str) -> String {
    let contents = request
        .get("contents")
        .and_then(|c| serde_json::from_str::<Vec<serde_json::Value>>(c.get()).ok())
        .unwrap_or_default();
    let text = contents
        .iter()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["parts"].as_array())
        .and_then(|parts| {
            parts
                .iter()
                .find_map(|p| p["text"].as_str().filter(|s| !s.is_empty()))
        })
        .unwrap_or(nonce);
    let hash = Sha256::digest(text);
    format!(
        "-{}",
        u64::from_be_bytes(hash[..8].try_into().unwrap()) & i64::MAX as u64
    )
}

fn envelope(data: &[u8], url: &str, login: &Login<'_>, v: &Variant<'_>) -> Result<Vec<u8>, Error> {
    let mut fields: Fields = serde_json::from_slice(data).map_err(|_| Error::Body)?;
    if !login.project.is_empty() {
        fields.insert("project".into(), to_raw_value(login.project).unwrap());
    }
    if url == GEMINI {
        fields.insert("user_prompt_id".into(), to_raw_value(v.nonce).unwrap());
    } else {
        let mut inner: Fields =
            serde_json::from_str(fields["request"].get()).map_err(|_| Error::Body)?;
        if url == AI_CODE {
            inner.insert(
                "aicode".into(),
                to_raw_value(&serde_json::json!({"experience":v.wire})).unwrap(),
            );
            return serde_json::to_vec(&inner).map_err(|_| Error::Body);
        }
        let id = session(&inner, v.nonce);
        inner.insert("sessionId".into(), to_raw_value(&id).unwrap());
        fields.insert("request".into(), to_raw_value(&inner).unwrap());
        fields.insert(
            "requestId".into(),
            to_raw_value(&format!("agent-{}", v.nonce)).unwrap(),
        );
        fields.insert("requestType".into(), to_raw_value("agent").unwrap());
        fields.insert("userAgent".into(), to_raw_value("antigravity").unwrap());
    }
    serde_json::to_vec(&fields).map_err(|_| Error::Body)
}

pub fn prepare(
    c: &Candidate,
    login: &Login<'_>,
    v: &Variant<'_>,
    request: ir::Request,
) -> Result<Request, Error> {
    let (url, account) = match agent(c, login.id)? {
        "gemini" if !login.unified => (GEMINI, Account::Gemini),
        "antigravity" => (
            if login.unified { AI_CODE } else { AGY },
            Account::Antigravity {
                tier: v.tier,
                prompt_as_written: v.prompt_as_written,
            },
        ),
        _ => return Err(Error::Credential),
    };
    let data = code_assist::build(request, account, v.sent, v.wire);
    let mut req = Request::new(Method::POST, Url::parse(url).unwrap());
    let headers = req.headers_mut();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    headers.insert("authorization", bearer(login.token)?);
    headers.insert(
        "user-agent",
        HeaderValue::from_str(login.user_agent).map_err(|_| Error::Header)?,
    );
    *req.body_mut() = Some(envelope(&data, url, login, v)?.into());
    Ok(req)
}

/// Decode the account wrapper before running the normal client encoder. HTTP
/// errors pass to the runner untouched. Keep earlier complete events on error.
pub struct Reply {
    pub decoder: code_assist::Reply,
    pub client: reply::Translation,
    inherit_model: bool,
}
impl Reply {
    pub fn new(client: Protocol, model: &str, stream: bool, id: &str, created: u64) -> Self {
        Self {
            decoder: code_assist::Reply::new(client, id),
            client: reply::Translation::new(
                client,
                Protocol::Gemini,
                ReplyMeta::new(model, id, created),
                stream,
            ),
            inherit_model: model.is_empty(),
        }
    }
    // The internal Gemini relay has no public alias. Carry the first vendor
    // version to accounting before the final client naming policy runs.
    fn write(&mut self, events: Vec<ir::Event>, out: &mut Vec<u8>) -> Result<(), reply::Error> {
        if self.inherit_model
            && let Some(name) = self.decoder.model().filter(|s| s.len() <= 1024)
        {
            self.client.set_model(name);
            self.inherit_model = false;
        }
        self.client.write_events(events, out)
    }
    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), reply::Error> {
        let mut events = Vec::new();
        let result = self.decoder.read(chunk, &mut events);
        self.write(events, out)?;
        result
    }
    pub fn whole(&mut self, data: &[u8]) -> Result<Vec<u8>, reply::Error> {
        let events = self.decoder.whole(data)?;
        let mut out = Vec::new();
        self.write(events, &mut out)?;
        Ok(out)
    }
}
