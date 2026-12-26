//! Follow the open file through rotations. The application log is separate
//! from service stdout on every platform.
use crate::{
    args::Log,
    services::{Os, User, daemon},
};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

fn same(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        // NTFS can reuse the creation time for a replacement at the same
        // path. The old handle still reports the rotated file's own size.
        a.created().ok() == b.created().ok()
            && a.len() == b.len()
            && a.modified().ok() == b.modified().ok()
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

#[derive(Default)]
pub struct Tail {
    file: Option<File>,
    at: u64,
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
        w.write_all(last(&bytes, n))?;
        w.flush()?;
        Ok(Self {
            file: Some(file),
            at: bytes.len() as u64,
        })
    }
    pub fn poll(&mut self, path: &Path, w: &mut impl Write) -> io::Result<()> {
        if let Ok(now) = fs::metadata(path)
            && (now.len() < self.at
                || self.file.as_ref().is_none_or(|old| {
                    !old.metadata().is_ok_and(|m| {
                        // A concurrent append can change metadata between
                        // probes. Recheck the path before replaying any data.
                        same(&m, &now) || fs::metadata(path).is_ok_and(|next| same(&m, &next))
                    })
                }))
        {
            let next = File::open(path)?;
            if let Some(mut old) = self.file.replace(next) {
                io::copy(&mut old, w)?;
            }
            self.at = 0;
        }
        if let Some(file) = &mut self.file {
            self.at += io::copy(file, w)?;
            w.flush()?;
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
                eprintln!("Waiting for {}", path.display());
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
            if user.ops.read(&daemon::file(user, name))?.is_some() {
                text.push_str(&format!(
                    "{}\n  Gateway service\n",
                    daemon::logs(user, name)
                ));
            }
        }
    }
    crate::output(text)
}
