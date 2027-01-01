//! Follow the open file through rotations. The application log is separate
//! from service stdout on every platform.
use crate::{
    args::Log,
    services::{Os, User, daemon},
};
use moepie_core::termsafe;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::Path,
    time::Duration,
};

fn rotated(old: &File, path: &Path) -> io::Result<bool> {
    let before = old.metadata()?;
    let Ok(current) = fs::metadata(path) else {
        return Ok(false);
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(before.dev() != current.dev() || before.ino() != current.ino())
    }
    #[cfg(not(unix))]
    {
        // Append-only: the length at the path falls between the two handle
        // observations. Equal-size replacements become visible on growth.
        let after = old.metadata()?;
        Ok(!(before.len()..=after.len()).contains(&current.len()))
    }
}

pub fn last(bytes: &[u8], n: usize) -> &[u8] {
    if n == 0 {
        return &[];
    }
    let mut end = bytes.strip_suffix(b"\n").unwrap_or(bytes).len();
    for _ in 0..n {
        let Some(i) = bytes[..end].iter().rposition(|b| *b == b'\n') else {
            return bytes;
        };
        end = i;
    }
    &bytes[end + 1..]
}

// Keep at most the incomplete trailing UTF-8 sequence between polls. Report
// raw byte counts to io::copy even when control characters were removed.
struct Printable<'a, W> {
    out: &'a mut W,
    partial: &'a mut Vec<u8>,
}
impl<W: Write> Write for Printable<'_, W> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let mut bytes = std::mem::take(self.partial);
        let data = if bytes.is_empty() {
            input
        } else {
            bytes.extend_from_slice(input);
            &bytes
        };
        let mut chunks = data.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            self.out
                .write_all(termsafe::text(chunk.valid()).as_bytes())?;
            if let Err(error) = std::str::from_utf8(chunk.invalid()) {
                if error.error_len().is_none() && chunks.peek().is_none() {
                    self.partial.extend_from_slice(chunk.invalid());
                } else {
                    self.out.write_all("�".as_bytes())?;
                }
            }
        }
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[derive(Default)]
pub struct Tail {
    file: Option<File>,
    at: u64,
    partial: Vec<u8>,
}
impl Tail {
    pub fn start(path: &Path, n: usize, follow: bool, w: &mut impl Write) -> io::Result<Self> {
        let mut file = match File::open(path) {
            Ok(f) => f,
            Err(e) if follow && e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let mut partial = Vec::new();
        Printable {
            out: w,
            partial: &mut partial,
        }
        .write_all(last(&bytes, n))?;
        w.flush()?;
        Ok(Self {
            file: Some(file),
            at: bytes.len() as u64,
            partial,
        })
    }
    pub fn poll(&mut self, path: &Path, w: &mut impl Write) -> io::Result<()> {
        let reopen = match &self.file {
            Some(old) => rotated(old, path)?,
            None => true,
        };
        let mut writer = Printable {
            out: w,
            partial: &mut self.partial,
        };
        // A missing path or a sharing violation during rename is transient.
        if reopen && let Ok(next) = File::open(path) {
            if let Some(mut old) = self.file.replace(next) {
                io::copy(&mut old, &mut writer)?;
            }
            writer.partial.clear();
            self.at = 0;
        }
        if let Some(file) = &mut self.file {
            if file.metadata()?.len() < self.at {
                file.rewind()?;
                writer.partial.clear();
                self.at = 0;
            }
            self.at += io::copy(file, &mut writer)?;
            writer.flush()?;
        }
        Ok(())
    }
}

pub fn run(user: &User<'_>, args: Log) -> io::Result<()> {
    let path = user.logs().join("app.log");
    if args.path {
        return crate::output(format_args!("{}\n", path.display()));
    }
    if args.follow || args.lines.is_some() {
        let mut out = io::stdout().lock();
        let mut tail = Tail::start(&path, args.lines.unwrap_or(100), args.follow, &mut out)?;
        if !args.follow {
            return Ok(());
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        return rt.block_on(async {
            let mut stop = crate::signals::subscribe()?;
            if tail.file.is_none() {
                eprintln!("Waiting for {}", termsafe::line(&path.to_string_lossy()));
            }
            loop {
                tokio::select! {
                    code = stop.recv() => return Err(crate::output::stopped(code.unwrap_or(1), "log stopped")),
                    _ = tokio::time::sleep(Duration::from_millis(300)) => tail.poll(&path, &mut out)?,
                }
            }
        });
    }
    let mut text = format!(
        "{}\n  Application log{}\n",
        path.display(),
        if path.exists() { "" } else { " (nothing yet)" }
    );
    for (file, what) in [
        (user.logs().join("app.old.log"), "Previous log"),
        (user.cache().join("serve.log"), "Background gateway"),
    ] {
        if file.exists() {
            text.push_str(&format!("{}\n  {what}\n", file.display()));
        }
    }
    if matches!(user.os, Os::Linux | Os::Mac) {
        for name in ["moepie", "magpie"] {
            if let Ok(Some(_)) = user.ops.read(&daemon::file(user, name)) {
                text.push_str(&format!(
                    "{}\n  Gateway service\n",
                    daemon::logs(user, name)
                ));
            }
        }
    }
    crate::output(text)
}
