use clap::{Args, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Args, Debug, Default, Clone)]
pub struct Tls {
    /// PEM certificate chain. May also come from MAGPIE_TLS_CERT.
    #[arg(long)]
    pub tls_cert: Option<String>,
    /// PEM private key. May also come from MAGPIE_TLS_KEY.
    #[arg(long)]
    pub tls_key: Option<String>,
}

#[derive(Args, Debug)]
pub struct Serve {
    /// Use an isolated read-only catalog on loopback, without opening the data directory.
    #[arg(long, conflicts_with_all = ["tls_cert", "tls_key"])]
    pub config: Option<PathBuf>,
    #[arg(long, require_equals = true, num_args = 0..=1, default_missing_value = "127.0.0.1:3430", value_parser = address)]
    pub web: Option<String>,
    #[command(flatten)]
    pub tls: Tls,
}

fn address(input: &str) -> Result<String, String> {
    moepie_server::listen::Place::new(input, None)
        .ok()
        .filter(|_| !input.is_empty())
        .map(|_| input.to_owned())
        .ok_or_else(|| "expected host:port".to_owned())
}

#[derive(Args, Debug, Clone)]
pub struct Page {
    #[arg(long)]
    pub lan: bool,
    #[arg(long, value_parser = address)]
    pub addr: Option<String>,
}

#[derive(Args, Debug)]
pub struct Web {
    #[command(flatten)]
    pub page: Page,
    #[command(flatten)]
    pub tls: Tls,
    #[arg(long)]
    pub no_open: bool,
    #[arg(long)]
    pub gateway: bool,
}

#[derive(Args, Debug, Clone)]
pub struct Install {
    #[command(flatten)]
    pub tls: Tls,
    #[arg(long, conflicts_with_all = ["tls_cert", "tls_key"])]
    pub no_tls: bool,
    #[arg(long)]
    pub web: bool,
    #[arg(long, conflicts_with_all = ["web", "addr", "lan"])]
    pub no_web: bool,
    #[command(flatten)]
    pub page: Page,
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum PageAction {
    On,
    Off,
    Status,
}

#[derive(Debug, Default, Subcommand)]
pub enum Daemon {
    Install(Install),
    #[command(alias = "remove")]
    Uninstall,
    Start,
    Stop,
    Restart,
    #[default]
    Status,
    Web {
        action: Option<PageAction>,
        #[command(flatten)]
        page: Page,
    },
}

#[derive(Debug, Args)]
pub struct Log {
    #[arg(long, conflicts_with_all = ["lines", "follow"])]
    pub path: bool,
    #[arg(short = 'n', long)]
    pub lines: Option<usize>,
    #[arg(short, long)]
    pub follow: bool,
}

pub fn filename(input: &str) -> Result<PathBuf, String> {
    if input.trim().is_empty() || input.starts_with('-') {
        Err("expected a file name".into())
    } else {
        Ok(input.into())
    }
}
