//! HTTPS for other computers. This computer may still use plain HTTP on the
//! same port: the agents wired here call http://127.0.0.1, which no
//! certificate for a server's name covers.
use moepie_core::fs_store;
use std::{
    collections::{HashMap, VecDeque},
    io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{Mutex as AsyncMutex, oneshot},
    task::spawn_blocking,
    time::{Instant, timeout},
};
use tokio_rustls::{
    LazyConfigAcceptor,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::Acceptor,
        version::{TLS12, TLS13},
    },
    server::TlsStream,
};

/// A local connection has this long to show whether it speaks TLS.
const FIRST_BYTE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(5);
const HANDSHAKE: Duration = Duration::from_secs(30);
/// Connections that have not finished a handshake, counted apart for this
/// computer and for others. Evict the oldest from the busiest source.
pub const WAITING: usize = 256;

#[derive(Debug, Error)]
pub enum Problem {
    #[error(
        "TLS needs a key beside the certificate {0}: give --tls-key <file> (or MAGPIE_TLS_KEY) too"
    )]
    NoKey(PathBuf),
    #[error(
        "TLS needs a certificate beside the key {0}: give --tls-cert <file> (or MAGPIE_TLS_CERT) too"
    )]
    NoCertificate(PathBuf),
    #[error("TLS: the certificate {} and key {} can't be served: {reason}", .files.cert.display(), .files.key.display())]
    Unusable { files: Files, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Files {
    cert: PathBuf,
    key: PathBuf,
}
impl Files {
    /// The two paths as given on the command line or in the environment. TLS
    /// is off with neither. A service starts in another folder, so they are
    /// made absolute here.
    pub fn given(cert: &str, key: &str) -> Result<Option<Self>, Problem> {
        let full = |path: &str| {
            let path = Path::new(path.trim());
            std::path::absolute(path).unwrap_or_else(|_| path.into())
        };
        match (cert.trim().is_empty(), key.trim().is_empty()) {
            (true, true) => Ok(None),
            (false, true) => Err(Problem::NoKey(full(cert))),
            (true, false) => Err(Problem::NoCertificate(full(key))),
            (false, false) => Ok(Some(Self {
                cert: full(cert),
                key: full(key),
            })),
        }
    }
    fn stamp(&self) -> Stamp {
        [&self.cert, &self.key].map(|path| {
            let meta = path.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len()))
        })
    }
    fn read(&self) -> Result<Arc<ServerConfig>, Problem> {
        self.config().map_err(|reason| Problem::Unusable {
            files: self.clone(),
            reason,
        })
    }
    /// Reasons never quote the files.
    #[expect(
        deprecated,
        reason = "reqwest is built on ring too, and the replacement needs a C toolchain"
    )]
    fn config(&self) -> Result<Arc<ServerConfig>, String> {
        let bytes = |path: &Path| match fs_store::read(path) {
            Ok(Some(bytes)) => Ok(bytes),
            Ok(None) => Err(format!("{} is missing", path.display())),
            Err(e) => Err(e.to_string()),
        };
        let chain = CertificateDer::pem_slice_iter(&bytes(&self.cert)?)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "the certificate is not valid PEM")?;
        if chain.is_empty() {
            return Err("no certificate in the certificate file".into());
        }
        let key = PrivateKeyDer::from_pem_slice(&bytes(&self.key)?)
            .map_err(|_| "no usable key in the key file")?;
        let mut config = ServerConfig::builder_with_provider(ring::default_provider().into())
            .with_protocol_versions(&[&TLS13, &TLS12])
            .and_then(|b| b.with_no_client_auth().with_single_cert(chain, key))
            .map_err(|e| e.to_string())?;
        // As over plain HTTP. A WebSocket takes over a whole connection.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config.into())
    }
}

type Stamp = [Option<(SystemTime, u64)>; 2];
struct Loaded {
    config: Arc<ServerConfig>,
    /// Only a successful read changes the stamp of the served pair.
    stamp: Stamp,
    failed: Option<(Stamp, Instant)>,
}

/// Serves a renewed certificate without a restart.
pub struct Tls {
    files: Files,
    loaded: Arc<AsyncMutex<Loaded>>,
    here: Waiting,
    others: Waiting,
}

/// A connection ready for HTTP.
pub enum Admitted {
    Plain(TcpStream),
    Secure(Box<TlsStream<TcpStream>>),
}

impl Tls {
    /// Blocking.
    pub fn load(files: Files) -> Result<Self, Problem> {
        let stamp = files.stamp();
        let config = files.read()?;
        Ok(Self {
            files,
            loaded: Arc::new(AsyncMutex::new(Loaded {
                config,
                stamp,
                failed: None,
            })),
            here: Waiting::default(),
            others: Waiting::default(),
        })
    }

    /// Wait outside the blocking pool. The job owns the lock even if the
    /// connection times out during a read, so an older result cannot win.
    async fn current(&self) -> Option<Arc<ServerConfig>> {
        let mut loaded = self.loaded.clone().lock_owned().await;
        let files = self.files.clone();
        spawn_blocking(move || {
            let stamp = files.stamp();
            let cooling = loaded
                .failed
                .is_some_and(|(bad, until)| stamp == bad && Instant::now() < until);
            if stamp != loaded.stamp && !cooling {
                match files.read() {
                    Ok(config) => {
                        loaded.config = config;
                        loaded.stamp = stamp;
                        loaded.failed = None;
                    }
                    Err(problem) => {
                        loaded.failed = Some((stamp, Instant::now() + RETRY));
                        moepie_core::termsafe::diagnostic(format_args!(
                            "gateway: {}. Still serving the certificate read before",
                            moepie_core::termsafe::line(&problem.to_string())
                        ));
                    }
                }
            }
            loaded.config.clone()
        })
        .await
        .ok()
    }

    /// Runs on a task of the connection's own, so a client that connects and
    /// says nothing holds up nobody else. None closes the connection.
    pub async fn admit(self: &Arc<Self>, stream: TcpStream, here: bool) -> Option<Admitted> {
        let waiting = if here { &self.here } else { &self.others };
        let evicted = waiting.enter(stream.peer_addr().ok()?.ip());
        tokio::select! {
            biased;
            _ = evicted => None,
            ready = timeout(HANDSHAKE, self.greet(stream, here)) => ready.ok().flatten(),
        }
    }
    async fn greet(&self, stream: TcpStream, here: bool) -> Option<Admitted> {
        const TLS_RECORD: u8 = 0x16;
        let mut first = [0];
        let peek = stream.peek(&mut first);
        let count = if here {
            timeout(FIRST_BYTE, peek).await.ok()?
        } else {
            peek.await
        };
        if count.ok()? == 0 {
            return None;
        }
        if first[0] != TLS_RECORD {
            if here {
                return Some(Admitted::Plain(stream));
            }
            let _ = timeout(FIRST_BYTE, refuse(stream, first[0])).await;
            return None;
        }
        let hello = LazyConfigAcceptor::new(Acceptor::default(), stream)
            .await
            .ok()?;
        let secure = hello.into_stream(self.current().await?).await.ok()?;
        Some(Admitted::Secure(secure.into()))
    }
}

/// As 0.1.17 says it, to a program that spoke plain HTTP from another computer.
async fn refuse(mut stream: TcpStream, first: u8) -> io::Result<()> {
    if !first.is_ascii_uppercase() {
        return Ok(());
    }
    const REPLY: &[u8] = b"HTTP/1.0 400 Bad Request\r\nConnection: close\r\n\r\n\
        Client sent an HTTP request to an HTTPS server.\n";
    stream.write_all(REPLY).await?;
    stream.shutdown().await?;
    // Closing with its request unread would reset the connection and could
    // take the reply with it.
    let mut rest = [0; 1024];
    for _ in 0..64 {
        if stream.read(&mut rest).await? == 0 {
            break;
        }
    }
    Ok(())
}

struct Entry {
    source: IpAddr,
    hold: oneshot::Sender<()>,
}

/// Oldest first. An entry is over once its receiver is gone.
#[derive(Default)]
struct Waiting(Mutex<VecDeque<Entry>>);
impl Waiting {
    /// Resolves when this connection has to make room for a newer one.
    fn enter(&self, peer: IpAddr) -> oneshot::Receiver<()> {
        // IPv6 privacy addresses on one /64 share their count.
        let source = match peer.to_canonical() {
            IpAddr::V6(ip) => IpAddr::V6((ip.to_bits() & (u128::MAX << 64)).into()),
            ip => ip,
        };
        let (hold, evicted) = oneshot::channel();
        let mut queue = self.0.lock().unwrap();
        if queue.len() >= WAITING {
            queue.retain(|entry| !entry.hold.is_closed());
        }
        if queue.len() >= WAITING {
            // Include the arrival. Break ties in queue order, never hash order.
            let mut counts = HashMap::from([(source, 1usize)]);
            for entry in queue.iter() {
                *counts.entry(entry.source).or_default() += 1;
            }
            let most = counts.values().max().unwrap();
            let oldest = queue
                .iter()
                .position(|e| counts[&e.source] == *most)
                .unwrap();
            queue.remove(oldest);
        }
        queue.push_back(Entry { source, hold });
        evicted
    }
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/serving/queue.rs"]
mod queue;
