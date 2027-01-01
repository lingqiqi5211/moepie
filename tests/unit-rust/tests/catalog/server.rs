use moepie_core::catalog::{FetchError, Outbound};
use reqwest::{ClientBuilder, Url};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

pub struct Local;
impl Outbound for Local {
    fn allows_list_redirects(&self) -> bool {
        true
    }

    fn client(&self, at: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
        if at.host_str() != Some("127.0.0.1") || at.port().is_none_or(|p| matches!(p, 3425 | 3430))
        {
            return Err(FetchError::Denied);
        }
        Ok(ClientBuilder::new().no_proxy())
    }
}

pub fn ok(data: &str) -> String {
    reply(200, data)
}
pub fn reply(code: u16, data: &str) -> String {
    format!(
        "HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{data}",
        data.len()
    )
}
pub struct Server {
    pub base: String,
    task: JoinHandle<Vec<String>>,
}
impl Server {
    pub async fn new(responses: impl IntoIterator<Item = String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let responses = responses.into_iter().collect::<Vec<_>>();
        let task = tokio::spawn(async move {
            let mut requests = vec![];
            for data in responses {
                let (mut connection, _) = listener.accept().await.unwrap();
                let mut bytes = vec![0; 16384];
                let mut read = 0;
                while read < bytes.len() && !bytes[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = connection.read(&mut bytes[read..]).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    read += n;
                }
                requests.push(String::from_utf8_lossy(&bytes[..read]).to_ascii_lowercase());
                if data == "hang" {
                    let _ = connection.read(&mut bytes).await;
                } else {
                    let _ = connection.write_all(data.as_bytes()).await;
                }
            }
            requests
        });
        Self { base, task }
    }
    pub async fn finish(mut self) -> Vec<String> {
        match tokio::time::timeout(Duration::from_secs(5), &mut self.task).await {
            Ok(v) => v.unwrap(),
            Err(_) => {
                self.task.abort();
                let _ = self.task.await;
                panic!("expected another request");
            }
        }
    }
}
