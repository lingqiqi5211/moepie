//! Command families maintained by the configuration CLI.
#[derive(Debug, clap::Subcommand)]
pub enum Commands {}

impl Commands {
    pub fn run(self) -> std::io::Result<()> {
        match self {}
    }
}
