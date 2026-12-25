use std::{env, io, process::ExitCode};

use clap::Parser;
use moepie_cli::{Cli, Command};
use moepie_server::{DEFAULT_ADDR, healthcheck, local_addr, serve};

mod migrate;

fn main() -> ExitCode {
    let cli = Cli::parse();
    if matches!(
        cli.command,
        Command::ImportLegacy { .. } | Command::Rollback
    ) {
        return migrate::run(&cli.command);
    }
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run(command: Command) -> io::Result<()> {
    let addr = match env::var("MAGPIE_ADDR") {
        Ok(value) => local_addr(&value)?,
        Err(env::VarError::NotPresent) => local_addr(DEFAULT_ADDR)?,
        Err(_) => return Err(io::Error::other("invalid MAGPIE_ADDR")),
    };
    match command {
        Command::Serve { config } => serve(addr, config, shutdown()).await,
        Command::Healthcheck => healthcheck(addr).await,
        Command::ImportLegacy { .. } | Command::Rollback => {
            unreachable!("handled before runtime startup")
        }
    }
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(mut term) = signal(SignalKind::terminate()) else {
            return;
        };
        tokio::select! {
            _ = term.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
