//! Parse first. Never include a supplied argument in an error message.
use crate::{Cli, management};
use clap::{Parser, Subcommand, error::ErrorKind};
use std::ffi::OsString;

/// An early exit with a fixed diagnostic or generated help text.
#[derive(Debug)]
pub struct Early {
    pub code: u8,
    pub text: String,
}

pub fn parse(mut args: Vec<OsString>) -> Result<Cli, Early> {
    let first = args
        .first()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let link = ["magpie://", "moepie://", "https://usemagpie.ai/import#"]
        .iter()
        .any(|prefix| first.starts_with(prefix));
    let managed = link || management::Commands::has_subcommand(&first);
    if link {
        args.insert(0, "import".into());
    }
    if managed
        && (args.iter().any(|a| a == "-h" || a == "--help")
            || args.get(1).is_some_and(|a| a == "help"))
    {
        args.truncate(1);
        args.push("--help".into());
    }
    args.insert(0, "moepie".into());
    Cli::try_parse_from(args).map_err(|error| match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => Early {
            code: 0,
            text: error.to_string(),
        },
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand if !managed => Early {
            code: 2,
            text: error.to_string(),
        },
        _ => Early {
            code: if managed { 1 } else { 2 },
            text: "Invalid arguments. Run moepie --help for usage.\n".into(),
        },
    })
}
