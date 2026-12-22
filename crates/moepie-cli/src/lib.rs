//! The command line. Every argument is parsed here before anything runs, so an
//! unknown flag or `--help` can never be taken for a value and written to disk.

use clap::Parser;

/// Every agent's model, one local gateway.
#[derive(Debug, Parser)]
#[command(name = "moepie", version, arg_required_else_help = true)]
pub struct Cli {}
