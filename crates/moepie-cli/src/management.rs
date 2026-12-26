//! Management runs synchronously. Only explicit network actions start Tokio.
use crate::{failure, output, paths};
use moepie_core::{
    clock::{SystemClock, Timestamp},
    fs_store,
    providers::ProviderSet,
};
use std::{
    fmt,
    io::{self, BufRead, Read},
    path::Path,
    sync::Arc,
    time::Duration,
};

mod keys;
mod limits;

#[derive(clap::Subcommand)]
pub enum Commands {
    /// Manage gateway credentials, scopes and spending limits.
    GatewayKey {
        #[command(subcommand)]
        action: Option<keys::Action>,
    },
}

// Command arguments include credentials and private import links.
impl fmt::Debug for Commands {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Management(..)")
    }
}

impl Commands {
    pub fn run(self) -> io::Result<()> {
        output(self.execute(&paths()?.data_root()?, Timestamp::now())?)
    }

    /// Use an already selected root. Never search for an alternative directory.
    pub fn execute(self, root: &Path, now: Timestamp) -> io::Result<String> {
        if !root.is_absolute() || !root.join("v2").is_dir() {
            return Err(failure(
                1,
                "Moepie data directory is missing. Run moepie serve first.",
            ));
        }
        let ctx = Context { root, now };
        match self {
            Self::GatewayKey { action } => action.unwrap_or(keys::Action::List).run(&ctx),
        }
    }
}

struct Context<'a> {
    root: &'a Path,
    now: Timestamp,
}
impl Context<'_> {
    fn providers(&self) -> io::Result<ProviderSet> {
        let bytes = fs_store::read(&self.root.join("v2/providers.json"))?
            .ok_or_else(|| failure(1, "Missing providers file"))?;
        ProviderSet::parse(&bytes).map_err(|_| failure(1, "Invalid providers file"))
    }
    fn frame(&self) -> io::Result<Arc<moepie_server::live::Frame>> {
        moepie_server::live::Runtime::open(self.root, Arc::new(SystemClock))
            .map(|r| r.pin())
            .map_err(|_| failure(1, "Cannot read gateway configuration"))
    }
}

fn invalid() -> io::Error {
    failure(1, "Invalid management arguments. See --help.")
}
fn safe(s: &str) -> String {
    s.replace(char::is_control, " ")
}
fn secret(value: &str) -> io::Result<String> {
    if value != "-" {
        return Ok(value.to_owned());
    }
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(65537)
        .read_line(&mut line)
        .map_err(|_| invalid())?;
    if line.len() > 65536 || line.trim().is_empty() {
        return Err(failure(1, "No key on stdin"));
    }
    Ok(line.trim().to_owned())
}
fn tokens(value: &str) -> io::Result<i64> {
    let raw = value.replace('_', "").trim().to_ascii_lowercase();
    let (num, scale) = match raw.as_bytes().last() {
        Some(b'k') => (&raw[..raw.len() - 1], 1e3),
        Some(b'm') => (&raw[..raw.len() - 1], 1e6),
        _ => (raw.as_str(), 1.),
    };
    let n = num.parse::<f64>().map_err(|_| invalid())? * scale;
    if !(0.0..i64::MAX as f64).contains(&n) {
        return Err(invalid());
    }
    Ok(n as i64)
}
fn duration(value: &str) -> io::Result<Duration> {
    let mut rest = value.strip_prefix('+').unwrap_or(value);
    let mut secs = 0.;
    while !rest.is_empty() {
        let n = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .ok_or_else(invalid)?;
        let number = rest[..n].parse::<f64>().map_err(|_| invalid())?;
        let (unit, scale) = [
            ("h", 3600.),
            ("ms", 1e-3),
            ("m", 60.),
            ("s", 1.),
            ("us", 1e-6),
            ("µs", 1e-6),
            ("μs", 1e-6),
            ("ns", 1e-9),
        ]
        .into_iter()
        .find(|(unit, _)| rest[n..].starts_with(unit))
        .ok_or_else(invalid)?;
        secs += number * scale;
        rest = &rest[n + unit.len()..];
    }
    Duration::try_from_secs_f64(secs).map_err(|_| invalid())
}
