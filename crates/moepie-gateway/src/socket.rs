//! Client Responses sockets. A turn is an ordinary Responses POST whose
//! body is polled only as fast as the next frame can be delivered.
mod turn;
use crate::{Gateway, access::BODY_LIMIT, body::Reader, chat, guard::Replay};
use axum::{
    body::Bytes,
    extract::{
        Extension, FromRequestParts, State,
        ws::{
            CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code,
            rejection::WebSocketUpgradeRejection,
        },
    },
    http::{
        HeaderMap, StatusCode,
        header::{HOST, ORIGIN, UPGRADE},
    },
    response::{IntoResponse, Response},
};
use moepie_protocol::continuation::{Input, Items};
use serde_json::json;
use std::{collections::VecDeque, time::Duration};
use tokio::{sync::watch, time::timeout};
use tokio_tungstenite::tungstenite::Error as WireError;

const WRITE_WAIT: Duration = Duration::from_secs(30);
const RESTART: &str = "magpie is restarting";
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Serving,
    Draining,
    Abort,
}

/// Upgraded connections and pending retry waits observe listener drain.
/// Axum tracks the ordinary HTTP connections separately.
#[derive(Clone)]
pub struct Sockets(watch::Sender<Phase>);
impl Default for Sockets {
    fn default() -> Self {
        Self(watch::channel(Phase::Serving).0)
    }
}
impl Sockets {
    pub(crate) async fn draining(&self) {
        let mut phase = self.0.subscribe();
        let _ = phase.wait_for(|p| *p != Phase::Serving).await;
    }
    pub fn drain(&self) {
        self.0.send_replace(Phase::Draining);
    }
    pub async fn empty(&self) {
        self.0.closed().await;
    }
    pub fn abort(&self) {
        self.0.send_replace(Phase::Abort);
    }
}

#[utoipa::path(get,path="/v1/responses",operation_id="responsesSocket",
    responses((status=101,description="Upgrade to Responses WebSocket. Send response.create or response.interrupt as text frames."),
    (status=400,description="Invalid WebSocket handshake"),(status=403,description="Local same-origin access required"),
    (status=405,description="Use POST or a WebSocket upgrade"),(status=503,description="Gateway draining")))]
pub(super) async fn upgrade(
    State(g): State<Gateway>,
    Extension(reader): Extension<Reader>,
    replay: Option<Extension<Replay>>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if !headers
        .get(UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
    {
        return chat::post_only().await;
    }
    let Some(Extension(replay)) = replay else {
        return crate::error(StatusCode::FORBIDDEN, "gateway access denied");
    };
    let mut phase = g.sockets.0.subscribe();
    if *phase.borrow() != Phase::Serving {
        return crate::error(StatusCode::SERVICE_UNAVAILABLE, RESTART);
    }
    if let Some(origin) = headers.get(ORIGIN) {
        let authority = origin
            .to_str()
            .ok()
            .and_then(|o| o.split_once("://"))
            .map(|(_, a)| a);
        if !headers.get(HOST).is_some_and(|host| {
            authority.is_some_and(|a| host.as_bytes().eq_ignore_ascii_case(a.as_bytes()))
        }) {
            return crate::error(
                StatusCode::FORBIDDEN,
                "WebSocket origin does not match the gateway",
            );
        }
    }
    let ws = match ws {
        Ok(ws) => ws,
        Err(e) => return crate::error(e.status(), "invalid WebSocket handshake"),
    };
    ws.max_message_size(BODY_LIMIT)
        .max_frame_size(BODY_LIMIT)
        .read_buffer_size(16 << 10)
        .write_buffer_size(0)
        .max_write_buffer_size(BODY_LIMIT + 1024)
        .on_upgrade(move |socket| async move {
            let mut session = Session {
                socket,
                queued: VecDeque::new(),
                queued_bytes: 0,
                held: VecDeque::new(),
            };
            let client = Client {
                g,
                replay,
                reader,
                headers,
            };
            let run = session.serve(client, phase.clone());
            tokio::select! {
                _ = run => (),
                _ = phase.wait_for(|p| *p == Phase::Abort) => (),
            }
        })
}

struct Client {
    g: Gateway,
    replay: Replay,
    reader: Reader,
    headers: HeaderMap,
}
impl Client {
    async fn authorize(
        &self,
    ) -> Result<
        (
            Gateway,
            std::net::IpAddr,
            Option<crate::codex::backend::ClientLogin>,
        ),
        crate::guard::Error,
    > {
        let mut parts = self.replay.turn().await?;
        let peer = parts
            .extensions
            .get::<crate::guard::Caller>()
            .ok_or(crate::guard::Error::Forbidden)?
            .peer;
        let gateway = Gateway::from_request_parts(&mut parts, &self.g)
            .await
            .map_err(|_| crate::guard::Error::Forbidden)?;
        Ok((gateway, peer, parts.extensions.remove()))
    }
}

enum End {
    Gone,
    Close(u16, &'static str),
    Interrupt(String),
}
type ResultOf<T> = Result<T, End>;
struct Session {
    socket: WebSocket,
    queued: VecDeque<Bytes>,
    queued_bytes: usize,
    held: VecDeque<(String, Vec<Items>)>,
}
impl Session {
    async fn serve(&mut self, client: Client, mut phase: watch::Receiver<Phase>) {
        let result = self.run(&client, &mut phase).await;
        if let Err(End::Close(code, reason)) = result {
            let close = Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            }));
            let _ = timeout(WRITE_WAIT, self.socket.send(close)).await;
        }
    }
    async fn run(&mut self, client: &Client, phase: &mut watch::Receiver<Phase>) -> ResultOf<()> {
        loop {
            if *phase.borrow() != Phase::Serving {
                return Err(End::Close(close_code::AWAY, RESTART));
            }
            let frame = if let Some(frame) = self.queued.pop_front() {
                self.queued_bytes -= queued_size(&frame);
                frame
            } else {
                tokio::select! {
                    biased;
                    _ = phase.changed() => return Err(End::Close(close_code::AWAY, RESTART)),
                    next = self.read() => next?,
                }
            };
            self.create(client, frame).await?;
        }
    }
    async fn read(&mut self) -> ResultOf<Bytes> {
        loop {
            match self.socket.recv().await {
                Some(Ok(Message::Text(text))) => return Ok(text.into()),
                Some(Ok(Message::Binary(_))) => {
                    return Err(End::Close(close_code::UNSUPPORTED, "text frames only"));
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Err(error)) => {
                    return Err(match error.into_inner().downcast_ref::<WireError>() {
                        Some(WireError::Capacity(_)) => {
                            End::Close(close_code::SIZE, "message too large")
                        }
                        Some(WireError::Utf8(_)) => {
                            End::Close(close_code::INVALID, "invalid UTF-8")
                        }
                        Some(WireError::Protocol(_)) => {
                            End::Close(close_code::PROTOCOL, "protocol error")
                        }
                        _ => End::Gone,
                    });
                }
                Some(Ok(Message::Close(_))) => {
                    // Flush tungstenite's automatic close acknowledgement.
                    use futures_util::SinkExt;
                    let _ = timeout(WRITE_WAIT, self.socket.flush()).await;
                    return Err(End::Gone);
                }
                None => return Err(End::Gone),
            }
        }
    }
    async fn send(&mut self, text: String) -> ResultOf<()> {
        timeout(WRITE_WAIT, self.socket.send(Message::Text(text.into())))
            .await
            .map_err(|_| End::Gone)?
            .map_err(|_| End::Gone)
    }
    async fn error(&mut self, code: &str, message: &str, param: Option<&str>) -> ResultOf<()> {
        let mut err = json!({"type":"invalid_request_error","code":code,"message":message});
        if let Some(p) = param {
            err["param"] = p.into();
        }
        self.send(json!({"type":"error","status":400,"error":err}).to_string())
            .await
    }
    async fn interrupt_failed(&mut self, id: &str) -> ResultOf<()> {
        self.send(json!({"type":"response.interrupt.failed","response_id":id}).to_string())
            .await
    }
    // Dropping the pinned HTTP future on disconnect or interrupt drops the
    // request/body as well. Do not create a task per queued message.
    async fn wait<T>(&mut self, ids: &[String], work: impl Future<Output = T>) -> ResultOf<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                output = &mut work => return Ok(output),
                incoming = self.read() => {
                    let data = incoming?;
                    if let Some(q) = Input::parse(&data) && field(&q, "type") == "response.interrupt" {
                        let id = field(&q, "response_id");
                        if ids.contains(&id) {
                            return Err(End::Interrupt(id));
                        }
                        self.interrupt_failed(&id).await?;
                    } else {
                        let cost = queued_size(&data);
                        if cost > BODY_LIMIT - self.queued_bytes {
                            return Err(End::Close(close_code::SIZE, "queued requests too large"));
                        }
                        self.queued_bytes += cost;
                        self.queued.push_back(data);
                    }
                }
            }
        }
    }
    fn keep(&mut self, id: String, items: Vec<Items>) {
        if self.held.len() == 2 {
            self.held.pop_front();
        }
        self.held.push_back((id, items));
    }
}
// Empty messages still occupy queue slots and a backing allocation.
fn queued_size(data: &Bytes) -> usize {
    data.len().max(2 * size_of::<Bytes>())
}

fn field(q: &Input<'_>, key: &str) -> String {
    q.field(key)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}
