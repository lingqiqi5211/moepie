use super::*;

const DISTRO: &str = "Ubuntu-26.04";

impl Guest {
    pub(in crate::claude_bridge) async fn fixture(
        root: &Path,
        companion: Option<PathBuf>,
    ) -> io::Result<Option<Self>> {
        if !allowed(root) {
            return Ok(None);
        }
        const CHECK: &str = r#"
            set -efu
            uid=$(/usr/bin/id -u)
            [ "$uid" != 0 ]
            root=/var/tmp/moepie-d2-guest/fixture
            for path in "${root%/*}" "$root" "$root/moepie" "$root/claude"; do
                [ ! -L "$path" ]
                [ "$(/usr/bin/stat -c '%u %a' -- "$path")" = "$uid 700" ]
            done
            [ -f "$root/moepie" ] && [ -f "$root/claude" ]
        "#;
        let (boot, companions) = if let Some(opener) = companion {
            let companions = tokio::task::spawn_blocking(move || Companions::from_opener(&opener))
                .await
                .map_err(io::Error::other)?;
            // Keep the production transfer and cleanup, with no lookup of installed CLIs.
            let definitions = BOOTSTRAP
                .trim_end()
                .strip_suffix("main \"$@\"")
                .ok_or_else(invalid)?;
            const STAGE: &str = r#"
                find_claude() { printf '%s\n' "$root/claude"; }
                find_helper() { return 1; }
                expected=$(/usr/bin/sha256sum -- "$root/moepie")
                case "$(/usr/bin/uname -m)" in
                    x86_64) [ "${expected%% *}" = "$4" ] ;;
                    aarch64) [ "${expected%% *}" = "$6" ] ;;
                    *) exit 44 ;;
                esac
                main "$@"
            "#;
            (format!("{CHECK}\n{definitions}\n{STAGE}"), companions)
        } else {
            let launch = r#"exec "$root/moepie" --claude-wsl-supervisor "$1" "$root/claude""#;
            (format!("{CHECK}\n{launch}"), Companions::default())
        };
        let system = system_program()?;
        let nonce = logins::nonce().map_err(|_| invalid())?;
        if !list(&system, true).await?.iter().any(|name| name == DISTRO) {
            return Err(invalid());
        }
        let command = wsl(&system)?
            .args([
                "--distribution",
                DISTRO,
                "--cd",
                "/",
                "--exec",
                "/usr/bin/env",
                "-i",
                "/bin/sh",
                "-c",
                &boot,
                "moepie-test-guest",
                &nonce,
                wire::VERSION,
            ])
            .args(companions.args());
        Self::connect(command, DISTRO.into(), nonce, &companions)
            .await?
            .map(Some)
            .map_err(|_| invalid())
    }

    // Interactive teardown can legitimately signal the CLI. Check the directories
    // after shutdown independently of the CLI's exit code and the account fence.
    pub(in crate::claude_bridge) async fn assert_snapshots_removed(
        requests: std::collections::BTreeSet<String>,
    ) {
        let system = system_program().unwrap();
        assert!(
            list(&system, true)
                .await
                .unwrap()
                .iter()
                .any(|name| name == DISTRO)
        );
        let paths = requests.iter().map(|nonce| {
            assert!(wire::valid_nonce(nonce));
            wire::snapshot_dir(nonce)
        });
        let output = wsl(&system)
            .unwrap()
            .args([
                "--distribution",
                DISTRO,
                "--cd",
                "/",
                "--exec",
                "/usr/bin/env",
                "-i",
                "/bin/sh",
                "-c",
                r#"for path do [ ! -e "$path" ] && [ ! -L "$path" ] || exit 1; done"#,
                "moepie-test-cleanup",
            ])
            .args(paths)
            .output(WAIT)
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "a private snapshot survived shutdown"
        );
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
