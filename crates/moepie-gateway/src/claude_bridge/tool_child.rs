//! Private stdio MCP child. Only its inherited run channel can be contacted.
use super::tool_wire::{
    self, CHANNEL, HANDSHAKE, HELPER, MAX_ACTIVE, MAX_CALLS, MAX_FRAME, Request, WAIT,
};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const MAX_REQUESTS: usize = MAX_CALLS + 32;

#[doc(hidden)]
pub fn claude_tool_child(args: &[OsString]) -> Option<io::Result<()>> {
    if args.first()? != HELPER {
        return None;
    }
    Some(if args.len() == 1 {
        Channel::from_env().and_then(|channel| serve(&channel, io::stdin().lock()))
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    })
}

struct Channel {
    address: SocketAddr,
    tag: [u8; 32],
}

impl Channel {
    fn from_env() -> io::Result<Self> {
        let value = env::var(CHANNEL).map_err(|_| io::ErrorKind::InvalidInput)?;
        Self::parse(&value)
    }

    fn parse(value: &str) -> io::Result<Self> {
        let (port, tag) = value.split_once(':').ok_or(io::ErrorKind::InvalidInput)?;
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self {
            address: (Ipv4Addr::LOCALHOST, port).into(),
            tag: tool_wire::decode(tag.as_bytes())?,
        })
    }

    fn request(&self, request: &Request) -> io::Result<Value> {
        let data = tool_wire::frame(request)?;
        let mut stream = TcpStream::connect_timeout(&self.address, HANDSHAKE)?;
        stream.set_read_timeout(Some(WAIT + HANDSHAKE))?;
        stream.set_write_timeout(Some(HANDSHAKE))?;
        stream.write_all(&self.tag)?;
        stream.write_all(&data)?;
        let mut header = [0; 4];
        stream.read_exact(&mut header)?;
        let mut bytes = vec![0; tool_wire::length(header)?];
        stream.read_exact(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn serve(channel: &Channel, mut input: impl BufRead) -> io::Result<()> {
    let active = AtomicUsize::new(0);
    thread::scope(|scope| {
        let mut bytes = Vec::new();
        for _ in 0..MAX_REQUESTS {
            bytes.clear();
            if (&mut input)
                .take((MAX_FRAME + 1) as u64)
                .read_until(b'\n', &mut bytes)?
                == 0
            {
                return Ok(());
            }
            if bytes.len() > MAX_FRAME {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            let Some(id) = value.get("id").filter(|id| id.is_string() || id.is_i64()) else {
                continue;
            };
            let id = id.clone();
            let pending = active.fetch_add(1, Ordering::AcqRel);
            if pending >= MAX_ACTIVE {
                active.fetch_sub(1, Ordering::AcqRel);
                output(&error(id, -32000, "Too many outstanding tool requests"))?;
                continue;
            }
            let active = &active;
            scope.spawn(move || {
                let _ = dispatch(channel, id, &value);
                active.fetch_sub(1, Ordering::AcqRel);
            });
        }
        Err(io::ErrorKind::InvalidData.into())
    })
}

fn dispatch(channel: &Channel, id: Value, value: &Value) -> io::Result<()> {
    if value["jsonrpc"] != "2.0" {
        return output(&error(id, -32600, "Invalid request"));
    }
    let method = value["method"].as_str();
    let result = match method {
        Some("initialize") => Ok(json!({
            "protocolVersion":"2025-06-18", "capabilities":{"tools":{}},
            "serverInfo":{"name":"tools","version":"1"}
        })),
        Some("ping") => Ok(json!({})),
        Some("tools/list") => channel.request(&Request::List),
        Some("tools/call") => {
            let Some(request) = call(&value["params"]) else {
                return output(&error(id, -32602, "Invalid tool call"));
            };
            channel.request(&request)
        }
        _ => return output(&error(id, -32601, "Method not found")),
    };
    match result {
        Ok(result) => {
            output(&json!({"jsonrpc":"2.0","id":id,"result":result}))?;
            if method == Some("tools/list") {
                channel.request(&Request::Listed)?;
            }
            Ok(())
        }
        Err(_) => output(&error(id, -32000, "Tool request unavailable")),
    }
}

fn call(params: &Value) -> Option<Request> {
    let name = params["name"].as_str().filter(|name| !name.is_empty())?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return None;
    }
    let id = params["_meta"]["claudecode/toolUseId"]
        .as_str()
        .map(str::to_owned);
    Some(Request::Call {
        id,
        name: name.into(),
        arguments,
    })
}

fn output(value: &Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn error(id: Value, code: i32, message: &'static str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
