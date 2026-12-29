use super::*;
use std::{env, fs, path::PathBuf};
use tokio::io::{AsyncReadExt, duplex};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = env::temp_dir().join(format!(
            "d2-wsl-companion-{}",
            moepie_core::logins::nonce().unwrap()
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn payload(machine: u8, version: &str) -> Vec<u8> {
    let mut bytes = vec![0; 20 + 8190];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16] = 3;
    bytes[18] = machine;
    bytes.extend_from_slice(version.as_bytes());
    bytes
}

#[tokio::test]
async fn immutable_pin_streams_the_same_bytes_checked_across_read_boundaries() {
    let root = Scratch::new();
    let opener = root.0.join("moepie.exe");
    fs::write(&opener, b"synthetic Windows opener").unwrap();
    let path = root.0.join("moepie-cli-linux-amd64");
    let expected = payload(wire::COMPANION_AMD64, wire::VERSION);
    fs::write(&path, &expected).unwrap();
    let companions = Companions::from_opener(&opener);
    let pinned = companions.get(wire::COMPANION_AMD64).unwrap();
    assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
    assert!(fs::rename(&path, root.0.join("replaced")).is_err());
    let (mut input, mut output) = duplex(1024);
    let receive = async {
        let mut copied = vec![0; expected.len()];
        input.read_exact(&mut copied).await.unwrap();
        copied
    };
    let (sent, copied) = tokio::join!(pinned.write(&mut output), receive);
    sent.unwrap();
    assert_eq!(copied, expected);
    assert_eq!(pinned.digest(), format!("{:x}", Sha256::digest(&expected)));
}

#[test]
fn stale_version_and_wrong_machine_are_rejected_before_transfer() {
    let root = Scratch::new();
    let path = root.0.join("moepie-cli-linux-amd64");
    for input in [
        payload(wire::COMPANION_AMD64, "moepie-claude-wsl/3@0.2.0-alpha.0"),
        payload(wire::COMPANION_ARM64, wire::VERSION),
    ] {
        fs::write(&path, input).unwrap();
        assert!(Companion::open(&path, wire::COMPANION_AMD64).is_err());
    }
}
