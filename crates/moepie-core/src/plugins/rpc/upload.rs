//! Size the exact envelope, including JSON escapes and the actual call ID,
//! without copying the request body. The caller owns the original allocation.
use super::{dispatch::Packet, *};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{self, Write};

struct Count(usize);
impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn length(msg: &ToHost) -> Result<usize> {
    let mut count = Count(0);
    serde_json::to_writer(&mut count, msg).map_err(|_| Failure::Protocol)?;
    Ok(count.0)
}
fn encode(msg: &ToHost, len: usize, charge: Charge) -> Result<Packet> {
    if len > MAX_LINE_BYTES {
        return Err(Error::Operation(ErrorCode::InvalidRequest));
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len + 1).map_err(|_| Error::Full)?;
    serde_json::to_writer(&mut bytes, msg).map_err(|_| Failure::Protocol)?;
    if bytes.len() != len {
        return Err(Failure::Protocol.into());
    }
    bytes.push(b'\n');
    Ok(Packet {
        bytes,
        charge: Some(charge),
    })
}
fn encoded(n: usize) -> Result<usize> {
    n.div_ceil(3)
        .checked_mul(4)
        .ok_or(Error::Operation(ErrorCode::InvalidRequest))
}

impl Ticket {
    pub(super) async fn upload(
        &mut self,
        params: Fetch,
        bytes: &[u8],
        reserve: impl Fn(usize) -> Option<Charge>,
        end: Instant,
    ) -> Result<()> {
        let id = self.id;
        let v = Version::V1;
        let n = bytes.len();
        if n > 512 << 20 {
            return Err(Error::Operation(ErrorCode::InvalidRequest));
        }
        let mut msg = ToHost::Fetch {
            v,
            id,
            params: Box::new(params),
            window: WINDOW,
            body: (n > 0).then(String::new),
            body_bytes: None,
        };
        self.channel.relays.prepare(&mut msg);
        let inline = length(&msg)?.checked_add(encoded(n)?).ok_or(Error::Full)?;
        let split = inline > MAX_LINE_BYTES && n > 0;
        let len = if split {
            if let ToHost::Fetch {
                body, body_bytes, ..
            } = &mut msg
            {
                *body = None;
                *body_bytes = Some(n);
            }
            length(&msg)?
        } else {
            inline
        };
        if len > MAX_LINE_BYTES {
            return Err(Error::Operation(ErrorCode::InvalidRequest));
        }
        // The largest line can coexist as base64, serialized bytes, input
        // pieces, joined input, decoded JSON and a parsed string. A split
        // request has only one additional frame awaiting acknowledgement.
        let line = len.max(if split { encoded(FRAME)? + 128 } else { 0 });
        let extra = n
            .checked_mul(2)
            .and_then(|bytes| bytes.checked_add((line + 1) * 6))
            .ok_or(Error::Full)?;
        let charge = reserve(extra).ok_or(Error::Full)?;
        if let ToHost::Fetch {
            body: Some(body), ..
        } = &mut msg
        {
            *body = STANDARD.encode(bytes);
        }
        let packet = encode(&msg, len, charge.clone())?;
        if Instant::now() >= end {
            return Err(Failure::Timeout.into());
        }
        self.channel
            .open(id, packet, split.then_some(n), (&msg, end))?;
        drop(msg);
        if split {
            for (i, part) in bytes.chunks(FRAME).enumerate() {
                if Instant::now() >= end {
                    return Err(Failure::Timeout.into());
                }
                let offset = i * FRAME;
                let msg = ToHost::Upload {
                    v,
                    id,
                    offset,
                    data: STANDARD.encode(part),
                };
                let packet = encode(&msg, length(&msg)?, charge.clone())?;
                self.channel.upload(id, packet, offset + part.len())?;
                if !matches!(self.receive().await?, Message::Received) {
                    return Err(Failure::Protocol.into());
                }
            }
        }
        Ok(())
    }
}
