//! Read the optional release binaries from the pinned Windows opener directory.
use moepie_core::{fs_store, proc::wsl_wire as wire};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWrite};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_wsl_companion.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Companions {
    amd64: Option<Companion>,
    arm64: Option<Companion>,
    _directory: Option<File>,
}

impl Companions {
    pub(super) fn from_opener(opener: &Path) -> Self {
        let Ok(opener) = opener.canonicalize() else {
            return Self::default();
        };
        if super::dos_path(&opener).is_err() {
            return Self::default();
        }
        let Some(directory) = opener.parent() else {
            return Self::default();
        };
        let Ok(pin) = fs_store::pin_directory_for_read(directory) else {
            return Self::default();
        };
        Self {
            amd64: Companion::open(
                &directory.join("moepie-cli-linux-amd64"),
                wire::COMPANION_AMD64,
            )
            .ok(),
            arm64: Companion::open(
                &directory.join("moepie-cli-linux-arm64"),
                wire::COMPANION_ARM64,
            )
            .ok(),
            _directory: Some(pin),
        }
    }

    pub(super) fn args(&self) -> [&str; 4] {
        let [size_amd, digest_amd] = manifest(self.amd64.as_ref());
        let [size_arm, digest_arm] = manifest(self.arm64.as_ref());
        [size_amd, digest_amd, size_arm, digest_arm]
    }

    pub(super) fn get(&self, machine: u8) -> Option<&Companion> {
        match machine {
            wire::COMPANION_AMD64 => self.amd64.as_ref(),
            wire::COMPANION_ARM64 => self.arm64.as_ref(),
            _ => None,
        }
    }
}

fn manifest(companion: Option<&Companion>) -> [&str; 2] {
    companion.map_or(["0", "-"], |file| [&file.size_arg, &file.digest])
}

pub(super) struct Companion {
    file: File,
    size: u64,
    size_arg: String,
    digest: String,
}

impl Companion {
    fn open(path: &Path, machine: u8) -> io::Result<Self> {
        let mut file = fs_store::pin_immutable_file(path)?;
        if path.canonicalize()? != path {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let size = file.metadata()?.len();
        let digest = hash(&mut file, size, machine)?;
        file.rewind()?;
        Ok(Self {
            file,
            size,
            size_arg: size.to_string(),
            digest,
        })
    }

    pub(super) fn digest(&self) -> &str {
        &self.digest
    }

    pub(super) async fn write(&self, output: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        let mut file = tokio::fs::File::from_std(self.file.try_clone()?);
        file.seek(SeekFrom::Start(0)).await?;
        let sent = tokio::io::copy(&mut file.take(self.size), output).await?;
        if sent != self.size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

fn hash(file: &mut File, size: u64, machine: u8) -> io::Result<String> {
    if !(20..=wire::MAX_COMPANION).contains(&size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut header = [0; 20];
    file.read_exact(&mut header)?;
    if !wire::companion_elf(&header, machine) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut hasher = Sha256::new();
    hasher.update(header);
    let mut remaining = size - 20;
    let mut block = [0; 8192];
    let mut tail = 0;
    let mut matched = false;
    let version = wire::VERSION.as_bytes();
    while remaining != 0 {
        let count = remaining.min((block.len() - tail) as u64) as usize;
        let used = tail + count;
        file.read_exact(&mut block[tail..used])?;
        hasher.update(&block[tail..used]);
        remaining -= count as u64;
        if !matched {
            matched = block[..used]
                .windows(version.len())
                .any(|part| part == version);
            tail = (version.len() - 1).min(used);
            block.copy_within(used - tail..used, 0);
        }
    }
    if !matched {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(format!("{:x}", hasher.finalize()))
}
