//! The command line. Parse all arguments before reading settings or starting IO.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Every agent's model, one local gateway.
#[derive(Debug, Parser)]
#[command(name = "moepie", version, arg_required_else_help = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the local gateway in the foreground (MAGPIE_ADDR, default 127.0.0.1:3425).
    Serve {
        /// Read Chat and Responses endpoints from this file. Without it the catalog is empty.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Exit successfully when the local gateway answers.
    Healthcheck,
    /// Upgrade 0.1.x data in place and keep a verified, private snapshot.
    ImportLegacy {
        /// Inspect the data and available space without writing or stopping anything.
        #[arg(long)]
        check: bool,
    },
    /// Restore the permanent snapshot and keep the current tree alongside it.
    Rollback,
}

/// Both commands finish synchronously, before starting the gateway runtime.
pub fn migration(
    command: &Command,
    job: &dyn moepie_core::migrate::Upgrade,
) -> Option<moepie_core::migrate::Result<String>> {
    match command {
        Command::ImportLegacy { check } => Some(job.import_legacy(*check)),
        Command::Rollback => Some(job.rollback()),
        _ => None,
    }
}
