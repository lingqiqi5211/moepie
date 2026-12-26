//! Listener-local state. Only idle sockets live in the queue. Removing an
//! entry drops its checkout sender and wakes the task that owns the wire.
use super::{Turn, frames::History};
use axum::http::HeaderMap;
use futures_util::StreamExt;
use moepie_protocol::continuation::Input;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    time::{Instant, sleep_until},
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

const IDLE: Duration = Duration::from_secs(600);
const AGE: Duration = Duration::from_secs(55 * 60);
const CAP: usize = 32;
const HINTS: usize = 256;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/codex_socket/hints.rs"]
mod tests;
pub(super) type Key = [u8; 32];
pub(super) type Wire = WebSocketStream<reqwest::Upgraded>;

pub(super) fn handshake(host: &str, proxy: Option<&str>) -> String {
    // A proxy URL can include credentials. Store only its digest in idle hints.
    let proxy = Sha256::digest(proxy.unwrap_or_default().trim().as_bytes());
    format!("{host}#{proxy:x}")
}

pub(super) fn key(turn: &Turn<'_>, body: &str, global: &str) -> Option<Key> {
    let h = turn.request.headers();
    let mut hash = Sha256::new();
    let mut add = |v: &[u8]| {
        hash.update(v.len().to_be_bytes());
        hash.update(v);
    };
    for v in [
        turn.request.url().as_str(),
        turn.gateway_key,
        turn.account,
        turn.proxy.unwrap_or_default(),
        global,
    ] {
        add(v.as_bytes());
    }
    for name in [
        "authorization",
        "chatgpt-account-id",
        "session-id",
        "thread-id",
        "x-openai-subagent",
        "x-codex-parent-thread-id",
    ] {
        let values = h.get_all(name);
        add(&values.iter().count().to_be_bytes());
        for v in values {
            add(v.as_bytes());
        }
    }
    if ["session-id", "thread-id"]
        .iter()
        .all(|&k| h.get(k).is_none_or(|v| v.is_empty()))
    {
        let sid = serde_json::from_str::<String>(
            Input::parse(body.as_bytes())?.field("prompt_cache_key")?,
        )
        .ok()?;
        if sid.is_empty() {
            return None;
        }
        add(sid.as_bytes());
    }
    Some(hash.finalize().into())
}

pub(super) struct Connection {
    pub wire: Wire,
    pub headers: HeaderMap,
    pub opened: Instant,
}
pub(super) struct Kept {
    pub conn: Connection,
    pub history: History,
    pub id: String,
}
struct Idle {
    key: Key,
    until: Instant,
    take: oneshot::Sender<oneshot::Sender<Kept>>,
}

// Handshake refusals and size hints have independent ten-minute lifetimes.
struct Hint {
    host: String,
    until: Instant,
    min_size: Option<usize>,
}
#[derive(Default)]
pub(super) struct Pool {
    idle: Mutex<VecDeque<Idle>>,
    hints: Mutex<VecDeque<Hint>>,
    pub stop: watch::Sender<bool>,
}
impl Pool {
    pub fn blocked(&self, host: &str, size: Option<usize>) -> bool {
        let now = Instant::now();
        let mut hints = self.hints.lock().unwrap();
        hints.retain(|v| now < v.until);
        hints.iter().any(|v| v.host == host && v.min_size <= size)
    }
    pub fn refuse(&self, host: &str, mut min_size: Option<usize>) {
        let now = Instant::now();
        let mut hints = self.hints.lock().unwrap();
        hints.retain(|v| {
            if now >= v.until {
                return false;
            }
            if v.host == host && v.min_size.is_some() == min_size.is_some() {
                min_size = min_size.min(v.min_size);
                return false;
            }
            true
        });
        if hints.len() == HINTS {
            hints.pop_front();
        }
        hints.push_back(Hint {
            host: host.into(),
            until: now + IDLE,
            min_size,
        });
    }
    pub fn len(&self) -> usize {
        self.idle.lock().unwrap().len()
    }
    pub async fn take(&self, key: Key) -> Option<Kept> {
        let slot = {
            let mut q = self.idle.lock().unwrap();
            let index = q.iter().position(|e| e.key == key)?;
            q.remove(index)?
        };
        if Instant::now() >= slot.until {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        slot.take.send(tx).ok()?;
        rx.await.ok()
    }
    pub fn put(self: &Arc<Self>, key: Key, mut kept: Kept) {
        let now = Instant::now();
        let until = (now + IDLE).min(kept.conn.opened + AGE);
        let mut stop = self.stop.subscribe();
        if now >= until || *stop.borrow() {
            return;
        }
        let (take, mut checkout) = oneshot::channel::<oneshot::Sender<Kept>>();
        {
            let mut q = self.idle.lock().unwrap();
            q.retain(|e| e.key != key && now < e.until);
            if q.len() == CAP {
                q.pop_front();
            }
            q.push_back(Idle { key, until, take });
        }
        let pool = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _=stop.wait_for(|&v|v)=>break,
                    _=sleep_until(until)=>break,
                    // Drain ready messages before handing off the wire. A completed
                    // event and a stale delta or Close can share one transport read.
                    incoming=kept.conn.wire.next()=>match incoming {
                        Some(Ok(Message::Ping(_) | Message::Pong(_)))=>continue,
                        Some(Ok(Message::Text(s))) if super::frames::timing(&s)=>continue,
                        _=>break,
                    },
                    request=&mut checkout=>{
                        if let Ok(reply)=request {let _=reply.send(kept);}
                        return;
                    }
                }
            }
            // A concurrent replacement has its own live receiver.
            drop(checkout);
            if let Some(pool) = pool.upgrade() {
                pool.idle.lock().unwrap().retain(|e| !e.take.is_closed());
            }
        });
    }
}
