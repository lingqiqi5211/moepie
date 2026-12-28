use super::tool_wire::{
    self, CHANNEL, HANDSHAKE, HELPER, MAX_ACTIVE, MAX_CALLS, PROOF, Request, WAIT,
};
use moepie_core::proc::Command;
use moepie_protocol::ir::{Choice, Request as Turn};
use ring::{hmac, rand::SystemRandom};
use serde_json::{Value, json};
use std::{fmt::Write, io, net::Ipv4Addr, path::Path, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

const SERVER: &str = "tools";
const PREFIX: &str = "mcp__tools__";
// Keep the generated allowed-tools argument bounded even on Windows.
const MAX_DECLARATIONS: usize = 256;

#[derive(Debug)]
pub(super) enum OpenError {
    Declarations,
    Channel,
}

pub(super) struct ToolChannel {
    capability: String,
    definitions: Arc<Definitions>,
    pub calls: mpsc::Receiver<Call>,
    pub listed: watch::Receiver<bool>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

pub(super) struct Call {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    pub reply: oneshot::Sender<Value>,
}

struct Definitions {
    mcp: Value,
    names: Vec<(String, String)>,
}

impl Definitions {
    fn new(request: &Turn) -> io::Result<Self> {
        if request.tools.len() > MAX_DECLARATIONS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut names = Vec::new();
        let mut tools = Vec::new();
        for tool in &request.tools {
            if matches!(&request.choice, Some(Choice::None))
                || matches!(&request.choice, Some(Choice::Named(name)) if name != &tool.name)
            {
                continue;
            }
            if tool.name.is_empty()
                || tool.name.len() > 256
                || names.iter().any(|(_, name)| name == &tool.name)
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let slug = tool
                .name
                .bytes()
                .take(40)
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        char::from(b)
                    } else {
                        '_'
                    }
                })
                .collect::<String>();
            let alias = format!("tool_{}_{slug}", names.len());
            let schema = tool
                .schema
                .clone()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({"type":"object","properties":{}}));
            let description = format!("{}: {}", tool.name, tool.description);
            tools.push(json!({"name":alias,"description":description,"inputSchema":schema}));
            names.push((alias, tool.name.clone()));
        }
        let mcp = json!({"tools":tools});
        tool_wire::frame(&mcp)?;
        Ok(Self { mcp, names })
    }
}

impl ToolChannel {
    pub(super) async fn open(request: &Turn) -> Result<Self, OpenError> {
        let definitions = Arc::new(Definitions::new(request).map_err(|_| OpenError::Declarations)?);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| OpenError::Channel)?;
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| OpenError::Channel)?;
        let address = listener.local_addr().map_err(|_| OpenError::Channel)?;
        let mut capability = format!("{}:", address.port());
        for b in hmac::sign(&key, PROOF).as_ref() {
            write!(&mut capability, "{b:02x}").expect("writes to String succeed");
        }
        let (send, calls) = mpsc::channel(MAX_ACTIVE);
        let (ready, listed) = watch::channel(false);
        let (stop, stopped) = oneshot::channel();
        let state = ChannelState {
            key,
            definitions: definitions.clone(),
            send,
            ready,
            accepted: std::sync::atomic::AtomicUsize::new(0),
        };
        let worker = tokio::spawn(serve(listener, Arc::new(state), stopped));
        Ok(Self {
            capability,
            definitions,
            calls,
            listed,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub(super) fn configure(&self, command: Command, helper: &Path) -> Command {
        let config =
            json!({"mcpServers":{SERVER:{"type":"stdio","command":helper,"args":[HELPER]}}});
        let allowed = self
            .definitions
            .names
            .iter()
            .map(|(alias, _)| format!("{PREFIX}{alias}"))
            .collect::<Vec<_>>()
            .join(",");
        command.env(CHANNEL, &self.capability).args([
            "--mcp-config",
            &config.to_string(),
            "--allowedTools",
            &allowed,
        ])
    }

    pub(super) fn name(&self, cli: &str) -> Option<&str> {
        let alias = cli.strip_prefix(PREFIX)?;
        lookup(&self.definitions, alias)
    }

    pub(super) fn qualified(&self, name: &str) -> Option<String> {
        let (alias, _) = self
            .definitions
            .names
            .iter()
            .find(|(_, original)| original == name)?;
        Some(format!("{PREFIX}{alias}"))
    }

    pub(super) async fn close(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.await;
        }
    }
}

impl Drop for ToolChannel {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

async fn serve(
    listener: TcpListener,
    state: Arc<ChannelState>,
    mut stopped: oneshot::Receiver<()>,
) {
    let mut peers = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = peers.join_next(), if !peers.is_empty() => {},
            connection = listener.accept(), if peers.len() < MAX_ACTIVE + 2 => {
                let Ok((stream, _)) = connection else { break; };
                let state = state.clone();
                peers.spawn(async move { let _ = peer(stream, &state).await; });
            }
        }
    }
    drop(listener);
    peers.shutdown().await;
}

struct ChannelState {
    key: hmac::Key,
    definitions: Arc<Definitions>,
    send: mpsc::Sender<Call>,
    ready: watch::Sender<bool>,
    accepted: std::sync::atomic::AtomicUsize,
}

async fn peer(mut stream: TcpStream, state: &ChannelState) -> io::Result<()> {
    let request = timeout(HANDSHAKE, read_request(&mut stream, &state.key)).await??;
    let reply = match request {
        Request::List => state.definitions.mcp.clone(),
        Request::Listed => {
            state.ready.send_replace(true);
            json!({})
        }
        Request::Call {
            id,
            name,
            arguments,
        } => {
            let name = lookup(&state.definitions, &name).ok_or(io::ErrorKind::InvalidInput)?;
            let id = id
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .ok_or(io::ErrorKind::InvalidInput)?;
            let (reply, answer) = oneshot::channel();
            if !arguments.is_object()
                || state
                    .accepted
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    >= MAX_CALLS
                || state
                    .send
                    .try_send(Call {
                        id,
                        name: name.into(),
                        arguments,
                        reply,
                    })
                    .is_err()
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            tokio::select! {
                biased;
                _ = stream.read_u8() => return Err(io::ErrorKind::ConnectionAborted.into()),
                result = timeout(WAIT, answer) => result?.map_err(|_| io::ErrorKind::ConnectionAborted)?,
            }
        }
    };
    timeout(HANDSHAKE, stream.write_all(&tool_wire::frame(&reply)?)).await??;
    Ok(())
}

fn lookup<'a>(definitions: &'a Definitions, alias: &str) -> Option<&'a str> {
    definitions
        .names
        .iter()
        .find_map(|(key, name)| (key == alias).then_some(name.as_str()))
}

async fn read_request(stream: &mut TcpStream, key: &hmac::Key) -> io::Result<Request> {
    let mut tag = [0; 32];
    stream.read_exact(&mut tag).await?;
    hmac::verify(key, PROOF, &tag).map_err(|_| io::ErrorKind::PermissionDenied)?;
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    let mut bytes = vec![0; tool_wire::length(header)?];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_tool_channel.rs"]
mod tests;
