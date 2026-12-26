use super::*;
use moepie_core::catalog::{FetchError, Outbound};
use reqwest::{Certificate, ClientBuilder};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

struct LocalRoot(Certificate);
impl Outbound for LocalRoot {
    fn client(&self, url: &Url, proxy: Option<&str>) -> Result<ClientBuilder, FetchError> {
        Ok(Clients::default()
            .client(url, proxy)?
            .add_root_certificate(self.0.clone()))
    }
}

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn custom_tls_upgrade() {
    let binary = std::env::current_exe().unwrap();
    let dir = tempfile::tempdir_in(binary.parent().unwrap()).unwrap();
    let mut fixture = Fixture(
        Command::new(if cfg!(windows) { "python" } else { "python3" })
            .arg("-B")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../support/codex_tls.py"
            ))
            .arg(dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines = BufReader::new(fixture.0.stdout.take().unwrap()).lines();
    let port: u16 = lines.next().unwrap().unwrap().parse().unwrap();
    assert!(!matches!(port, 3425 | 3430));
    let cert = Certificate::from_pem(&std::fs::read(dir.path().join("cert.pem")).unwrap()).unwrap();
    let transport = Transport::new(Arc::new(LocalRoot(cert)));
    let mut site = Site::new().await;
    site.url = format!("https://127.0.0.1:{port}/responses")
        .parse()
        .unwrap();
    let result = timeout(
        Duration::from_secs(8),
        transport.send(site.turn(FIRST), |_| async { Err(Failure::Network) }),
    )
    .await
    .unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "http/1.1");
    let reply = result.unwrap();
    assert!(matches!(reply.sent, Sent::Socket { .. }));
    assert_eq!(
        reply.response.text().await.unwrap(),
        format!("event: response.completed\ndata: {DONE}\n\n")
    );
    transport.shutdown().await;
    assert!(fixture.0.wait().unwrap().success());
}
