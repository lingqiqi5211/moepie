//! Explicit local icon selection. An icon from a saved record or an import
//! link must never be interpreted as a path on the administrator's machine.
use super::{ProviderError as Error, ProviderSettings};
use crate::fs_store::{Access, write_atomic};
use sha2::{Digest, Sha256};
use std::{fs, io::Read, path::Path};

const MAX: usize = 1 << 20;

fn extension(data: &[u8]) -> Result<&'static str, Error> {
    Ok(match data {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => "png",
        [255, 216, 255, ..] => "jpg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "gif",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            b'V',
            b'P',
            ..,
        ] => "webp",
        [0, 0, 1 | 2, 0, ..] => "ico",
        b if b[..b.len().min(1024)]
            .windows(4)
            .any(|s| s.eq_ignore_ascii_case(b"<svg")) =>
        {
            "svg"
        }
        _ => return Err(Error::Invalid),
    })
}
impl ProviderSettings {
    /// Run after all argument edits. Validate before creating the first file.
    pub fn select_icon(&mut self, dir: &Path, value: &str) -> Result<(), Error> {
        self.validate()?;
        self.check_project_save()?;
        let path = Path::new(value);
        let icon = if let Some(name) = value.strip_prefix("file:") {
            let (digest, ext) = name.split_once('.').ok_or(Error::Invalid)?;
            if digest.len() != 16
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !matches!(ext, "png" | "jpg" | "gif" | "webp" | "ico" | "svg")
            {
                return Err(Error::Invalid);
            }
            value.into()
        } else if path.is_file() {
            let mut data = Vec::new();
            fs::File::open(path)
                .and_then(|f| f.take((MAX + 1) as u64).read_to_end(&mut data))
                .map_err(|_| Error::Io)?;
            if data.len() > MAX {
                return Err(Error::Invalid);
            }
            let ext = extension(&data)?;
            let digest = format!("{:x}", Sha256::digest(&data));
            let name = format!("{}.{ext}", &digest[..16]);
            let folder = dir.join("icons");
            let file = folder.join(&name);
            if !dir.is_dir() || folder.is_symlink() || file.is_symlink() {
                return Err(Error::Io);
            }
            fs::create_dir_all(&folder).map_err(|_| Error::Io)?;
            write_atomic(&file, &data, Access::Private).map_err(|_| Error::Io)?;
            format!("file:{name}")
        } else {
            value.into()
        };
        self.display.insert(
            "icon".into(),
            serde_json::value::to_raw_value(&icon).map_err(|_| Error::Invalid)?,
        );
        Ok(())
    }
}
