//! The first plugin import and its children need the gateway's bound address.
use super::*;
use moepie_core::gateway_settings::GatewayFile;
use moepie_server::{assembly::Control, listen::Problem};
use std::net::{SocketAddr, TcpListener};

fn fixture(s: &TestSandbox) -> String {
    fs::write(
        s.path("fixture.ts"),
        r#"
        import { writeFileSync } from 'node:fs';
        import { execFileSync } from 'node:child_process';
        const address = process.env.MAGPIE_ADDR || 'missing';
        const child = execFileSync(process.execPath, ['--no-install', '--no-env-file', '-e',
          `process.stdout.write(process.env.MAGPIE_ADDR || 'missing')`], {encoding:'utf8'});
        writeFileSync('seen-' + address.split(':').pop(), JSON.stringify([address, child]));
        export default () => ({
          provider: {id:'example-local', models() {return {['via-' + address.split(':').pop()]:{}};}},
          auth: {provider:'example-local',methods:[{type:'api'}]},
        });
        "#,
    )
    .unwrap();
    install(s, 1, false);
    fs::write(
        s.path("plugin-auth.json"),
        json!({"example-local":{"type":"api","accountId":"alpha","key":"synthetic-a"}}).to_string(),
    )
    .unwrap();
    Service::initialize(s)
}

async fn seen(s: &TestSandbox, service: &Service, at: SocketAddr) {
    let name = format!("example-local/via-{}", at.port());
    timeout(Duration::from_secs(20), async {
        loop {
            let rows = service.list("models", &service.token).await;
            if rows.iter().any(|row| row["id"] == name) || s.path("seen-missing").exists() {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("no publication from the bound listener");
    assert!(
        !s.path("seen-missing").exists(),
        "plugin missing MAGPIE_ADDR"
    );
    let paths = fs::read(s.path(&format!("seen-{}", at.port()))).unwrap();
    let [plugin, child]: [String; 2] = serde_json::from_slice(&paths).unwrap();
    assert_eq!(plugin, at.to_string());
    assert_eq!(child, plugin);
    let reply = client()
        .get(format!("http://{child}/api/hello"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
}

#[tokio::test]
async fn plugin_and_child_receive_the_bound_ephemeral_port_on_import() {
    let s = TestSandbox::new();
    let token = fixture(&s);
    let runtime = Runtime::open(s.home(), Arc::new(SystemClock)).unwrap();
    let (service, control) = Service::serve_at(&s, token, runtime, "127.0.0.1:0").await;
    seen(&s, &service, control.address().unwrap()).await;
    service.close().await;
}

pub(super) fn socket() -> TcpListener {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(!matches!(socket.local_addr().unwrap().port(), 3425 | 3430));
    socket
}

pub(super) fn port(s: &TestSandbox, value: u16) {
    let file = GatewayFile::open(s.home()).unwrap();
    let current = file.snapshot();
    let mut next = current.settings.clone();
    next.port = value;
    file.replace(&current.revision(), next).unwrap();
}

pub(super) async fn change(
    s: &TestSandbox,
    service: &Service,
    control: &Control,
    new: u16,
) -> Result<SocketAddr, Problem> {
    let mut changes = control.changes();
    port(s, new);
    service.runtime.reload().unwrap();
    timeout(Duration::from_secs(10), changes.changed())
        .await
        .unwrap()
        .unwrap();
    changes.borrow().clone()
}

#[tokio::test]
async fn a_successful_move_restarts_the_plugin_but_a_rejected_port_is_never_published() {
    let s = TestSandbox::new();
    let token = fixture(&s);
    let before = socket().local_addr().unwrap();
    port(&s, before.port());
    let runtime = Runtime::open(s.home(), Arc::new(SystemClock)).unwrap();
    let (mut service, control) = Service::serve_at(&s, token, runtime, "").await;
    assert_eq!(control.address(), Some(before));
    seen(&s, &service, before).await;
    let busy = socket();
    let rejected = busy.local_addr().unwrap().port();
    assert!(change(&s, &service, &control, rejected).await.is_err());
    assert_eq!(control.address(), Some(before));
    seen(&s, &service, before).await;
    let after = socket().local_addr().unwrap();
    assert_eq!(
        change(&s, &service, &control, after.port()).await,
        Ok(after)
    );
    assert_eq!(control.address(), Some(after));
    service.base = format!("http://{after}/v1");
    seen(&s, &service, after).await;
    assert!(!s.path(&format!("seen-{rejected}")).exists());
    service.close().await;
}
