use super::*;

impl Guest {
    pub(in crate::claude_bridge) async fn fixture(root: &Path) -> io::Result<Option<Self>> {
        if !allowed(root) {
            return Ok(None);
        }
        const DISTRO: &str = "Ubuntu-26.04";
        const BOOT: &str = r#"
            set -efu
            uid=$(/usr/bin/id -u)
            [ "$uid" != 0 ]
            root=/var/tmp/moepie-d2-guest/fixture
            for path in "${root%/*}" "$root" "$root/moepie" "$root/claude"; do
                [ ! -L "$path" ]
                [ "$(/usr/bin/stat -c '%u %a' -- "$path")" = "$uid 700" ]
            done
            [ -f "$root/moepie" ] && [ -f "$root/claude" ]
            exec "$root/moepie" --claude-wsl-supervisor "$1" "$root/claude"
        "#;
        let system = system_program()?;
        let nonce = logins::nonce().map_err(|_| invalid())?;
        if !list(&system, true).await?.iter().any(|name| name == DISTRO) {
            return Err(invalid());
        }
        let command = wsl(&system)?.args([
            "--distribution",
            DISTRO,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "/bin/sh",
            "-c",
            BOOT,
            "moepie-test-guest",
            &nonce,
        ]);
        Self::connect(command, DISTRO.into(), nonce, &Companions::default())
            .await?
            .map(Some)
            .map_err(|_| invalid())
    }
}

#[tokio::test]
async fn slow_mapping_does_not_expire_a_valid_loopback_probe() {
    use tokio::{io::duplex, net::TcpStream};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let challenge = "a".repeat(43);
    let (mut guest, mut host) = duplex(4096);
    let guest = async {
        sleep(Duration::from_millis(1050)).await;
        let mut peer = TcpStream::connect(address).await.unwrap();
        peer.write_all(challenge.as_bytes()).await.unwrap();
        let location = || wire::Locations {
            work: "/synthetic/work".into(),
            config: "/synthetic/config".into(),
        };
        let frame = wire::encode(&wire::Mapped {
            guest: location(),
            host: location(),
        })
        .unwrap();
        guest.write_all(&frame).await.unwrap();
    };
    let (mapped, ()) = tokio::join!(mapped_and_loopback(&mut host, listener, &challenge), guest);
    let (mapped, reachable) = mapped.unwrap();
    assert_eq!(mapped.guest.work, "/synthetic/work");
    assert!(reachable);
}

#[tokio::test]
async fn partial_bootstrap_frame_cannot_become_clean_eof() {
    let mut partial: &[u8] = &[7, 0, 0, 0, b'{'];
    assert!(read::<wire::Ready>(&mut partial).await.is_err());
    let mut empty: &[u8] = &[];
    assert!(read::<wire::Ready>(&mut empty).await.unwrap().is_none());
}
