use super::WAIT;
use moepie_core::{accounts::claude, proc::wsl_wire::LOCK_DIR};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    pin::pin,
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::{Instant, timeout, timeout_at},
};

const GRACE: Duration = Duration::from_secs(5);
const SWEEP: Duration = Duration::from_secs(10);
static BURST: [u8; 256 * 1024] = [b'.'; 256 * 1024];
const ADDRESS: &str = "SYNTHETIC_D2_FLOOD";
const REFRESH_LOCK: &str = ".oauth_refresh.lock";

pub(super) struct Flood(TcpListener);

impl Flood {
    pub(super) async fn bind() -> Self {
        let flood = Self(TcpListener::bind("127.0.0.1:0").await.unwrap());
        assert!(!matches!(flood.address().port(), 3425 | 3430));
        flood
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.0.local_addr().unwrap()
    }

    pub(super) async fn verify<T>(&self, root: &Path, reply: impl Future<Output = T>) -> T {
        let mut reply = pin!(reply);
        let peers = async {
            let (writer, _) = self.0.accept().await.unwrap();
            let (descendant, _) = self.0.accept().await.unwrap();
            (writer, descendant)
        };
        let (mut writer, mut descendant) = tokio::select! {
            peers = timeout(WAIT, peers) => peers.expect("terminal writer and descendant did not start"),
            _ = &mut reply => panic!("gateway finished before the terminal was released"),
        };
        let config = claude::account_dir(root, "me@example.invalid");
        let lock = config.join(REFRESH_LOCK);
        assert!(lock.is_dir(), "the CLI must hold its refresh lock");
        let marks: Vec<_> = fs::read_dir(config.join(LOCK_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("run-")
            })
            .collect();
        assert_eq!(
            marks.len(),
            1,
            "the running CLI must hold its account lease"
        );

        // Allow the CLI to finish its transcript only after both processes have
        // connected. The gateway drops the two pipes before signaling SIGTERM.
        let released = Instant::now();
        writer.write_all(b"G").await.unwrap();
        let deadline = released + GRACE + SWEEP;
        assert_eq!(
            timeout_at(deadline, writer.read_u8())
                .await
                .unwrap()
                .unwrap(),
            b'T',
            "the terminal writer must receive the supervisor's SIGTERM"
        );
        let mut bursts = [0; 2];
        let progress = timeout(GRACE, writer.read_exact(&mut bursts)).await;
        let (writer_gone, reply) = timeout_at(deadline, async {
            let writer_exit = async {
                writer.read_to_end(&mut Vec::new()).await.unwrap();
                Instant::now()
            };
            let descendant_exit = async {
                assert_eq!(descendant.read(&mut [0]).await.unwrap(), 0);
            };
            let (writer_gone, (), reply) = tokio::join!(writer_exit, descendant_exit, reply);
            (writer_gone, reply)
        })
        .await
        .expect("the gateway did not reap the terminal writer and descendant within 5s + 10s");

        assert!(
            matches!(progress, Ok(Ok(2))) && bursts == *b"WW",
            "terminal writer did not complete two post-SIGTERM bursts: {progress:?}, {bursts:?}"
        );
        assert!(
            writer_gone >= released + GRACE,
            "terminal writer was cut off during the 5s grace period"
        );
        assert!(
            !lock.try_exists().unwrap(),
            "the CLI did not clear its refresh lock"
        );
        assert!(
            !marks[0].try_exists().unwrap(),
            "Claude account run mark survived group reaping"
        );
        reply
    }
}

pub(super) struct Writer {
    control: TcpStream,
    lock: PathBuf,
}

impl Writer {
    pub(super) fn enabled() -> bool {
        env::var_os(ADDRESS).is_some()
    }

    #[expect(
        clippy::zombie_processes,
        reason = "the gateway supervisor must reap the whole group"
    )]
    pub(super) fn before_shutdown(config: &Path) -> Option<Self> {
        let address = env::var_os(ADDRESS)?;
        let lock = config.join(REFRESH_LOCK);
        fs::create_dir(&lock).unwrap();
        let mut line = TcpStream::connect(address.to_str().unwrap()).unwrap();
        line.set_read_timeout(Some(WAIT)).unwrap();
        // The group supervisor must reap this process as well as the CLI.
        let _descendant = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", "bridge_native::drain::hold_descendant"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut go = [0];
        line.read_exact(&mut go).unwrap();
        assert_eq!(go, *b"G");
        Some(Self {
            control: line,
            lock,
        })
    }

    pub(super) fn write_through_shutdown(mut self) -> ! {
        self.control.write_all(b"T").unwrap();
        let mut output = io::stderr().lock();
        for _ in 0..2 {
            output.write_all(&BURST).unwrap();
            output.flush().unwrap();
            self.control.write_all(b"W").unwrap();
        }
        fs::remove_dir(self.lock).unwrap();
        loop {
            output.write_all(&BURST).unwrap();
            output.flush().unwrap();
            thread::sleep(Duration::from_millis(25));
        }
    }
}

#[test]
fn hold_descendant() {
    let Ok(address) = env::var(ADDRESS) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let _terminate = signal(SignalKind::terminate()).unwrap();
    let _hangup = signal(SignalKind::hangup()).unwrap();
    let _line = TcpStream::connect(address).unwrap();
    loop {
        thread::park();
    }
}
