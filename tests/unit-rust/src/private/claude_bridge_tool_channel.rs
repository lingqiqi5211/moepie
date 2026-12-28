use super::*;
use moepie_protocol::{Protocol, request};
use std::{net::SocketAddr, time::Duration};

fn tools() -> Turn {
    request::parse(
        Protocol::Messages,
        br#"{
        "model":"claude-test","messages":[{"role":"user","content":"test"}],
        "tools":[{"name":"lookup","input_schema":{"type":"object"}}]
    }"#,
    )
    .unwrap()
}

fn with_declarations(count: usize) -> Turn {
    let declarations: Vec<_> = (0..count)
        .map(|index| json!({"name":format!("lookup_{index}"),"input_schema":{"type":"object"}}))
        .collect();
    let body = json!({"model":"claude-test","messages":[{"role":"user","content":"test"}],"tools":declarations});
    request::parse(Protocol::Messages, body.to_string().as_bytes()).unwrap()
}

#[test]
fn tool_declarations_do_not_consume_the_call_budget() {
    let definitions = Definitions::new(&with_declarations(40)).unwrap();
    assert_eq!(definitions.names.len(), 40);
    assert_eq!(definitions.mcp["tools"].as_array().unwrap().len(), 40);
}

#[tokio::test]
async fn oversized_tool_declarations_are_rejected_as_client_input() {
    let result = ToolChannel::open(&with_declarations(MAX_DECLARATIONS + 1)).await;
    assert!(matches!(result, Err(OpenError::Declarations)));
}

fn endpoint(channel: &ToolChannel) -> (SocketAddr, [u8; 32]) {
    let (port, tag) = channel.capability.split_once(':').unwrap();
    let addr = (Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap()).into();
    (addr, tool_wire::decode(tag.as_bytes()).unwrap())
}

async fn send(address: SocketAddr, tag: [u8; 32], request: Request) -> TcpStream {
    let mut socket = TcpStream::connect(address).await.unwrap();
    socket.write_all(&tag).await.unwrap();
    socket
        .write_all(&tool_wire::frame(&request).unwrap())
        .await
        .unwrap();
    socket
}

async fn read(socket: &mut TcpStream) -> Value {
    let mut len = [0; 4];
    socket.read_exact(&mut len).await.unwrap();
    let mut data = vec![0; tool_wire::length(len).unwrap()];
    socket.read_exact(&mut data).await.unwrap();
    serde_json::from_slice(&data).unwrap()
}

async fn closed(socket: &mut TcpStream) {
    let result = timeout(Duration::from_secs(2), socket.read_u8())
        .await
        .unwrap();
    assert!(result.is_err(), "unexpected bytes on a closed tool channel");
}

#[tokio::test]
async fn each_child_channel_accepts_only_its_own_capability_and_declared_tools() {
    let mut a = ToolChannel::open(&tools()).await.unwrap();
    let b = ToolChannel::open(&tools()).await.unwrap();
    let (a_addr, a_tag) = endpoint(&a);
    let (_, b_tag) = endpoint(&b);
    assert_ne!(a_tag, b_tag);
    closed(&mut send(a_addr, b_tag, Request::List).await).await;
    let list = read(&mut send(a_addr, a_tag, Request::List).await).await;
    let alias = list["tools"][0]["name"].as_str().unwrap();
    assert_eq!(a.name(&format!("{PREFIX}{alias}")), Some("lookup"));
    let call = |name: &str| Request::Call {
        id: Some("synthetic".into()),
        name: name.into(),
        arguments: json!({"answer":7}),
    };
    closed(&mut send(a_addr, a_tag, call("WebFetch")).await).await;
    assert!(a.calls.try_recv().is_err());
    let mut peer = send(a_addr, a_tag, call(alias)).await;
    let incoming = timeout(Duration::from_secs(2), a.calls.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (incoming.id.as_str(), incoming.name.as_str()),
        ("synthetic", "lookup")
    );
    let result = json!({"content":[{"type":"text","text":"from A"}],"isError":false});
    incoming.reply.send(result.clone()).unwrap();
    assert_eq!(read(&mut peer).await, result);
    let mut waiting = send(a_addr, a_tag, call(alias)).await;
    let unanswered = timeout(Duration::from_secs(2), a.calls.recv())
        .await
        .unwrap()
        .unwrap();
    a.close().await;
    closed(&mut waiting).await;
    assert!(unanswered.reply.is_closed());
    assert!(TcpStream::connect(a_addr).await.is_err());
    b.close().await;
}
