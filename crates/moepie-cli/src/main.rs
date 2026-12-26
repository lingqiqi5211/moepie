use moepie_cli::{
    Command,
    args::Daemon,
    finish, output, parse, paths, platform, serve, signals,
    startup::{Console, Installation},
};
use moepie_core::migrate::{SystemHost, standard_steps};
use std::{env, io, process::ExitCode};

fn main() -> ExitCode {
    match parse::parse(env::args_os().skip(1).collect()) {
        Ok(cli) => finish(run(cli.command)),
        Err(early) => {
            if early.code == 0 {
                return finish(output(early.text));
            }
            eprint!("{}", early.text);
            early.code.into()
        }
    }
}

fn run(cmd: Command) -> io::Result<()> {
    match cmd {
        Command::Version => output(concat!("moepie ", env!("CARGO_PKG_VERSION"), "\n")),
        Command::Management(command) => command.run(),
        Command::Serve(opts) if opts.web.is_none() => {
            if let Some(path) = opts.config {
                let addr = match env::var("MAGPIE_ADDR") {
                    Ok(value) => moepie_server::local_addr(&value)?,
                    Err(env::VarError::NotPresent) => {
                        moepie_server::local_addr(moepie_server::DEFAULT_ADDR)?
                    }
                    Err(_) => return Err(io::Error::other("invalid MAGPIE_ADDR")),
                };
                return tokio::runtime::Runtime::new()?.block_on(signals::watch(true, |stop| {
                    moepie_server::serve(addr, Some(path), async {
                        let _ = stop.await;
                    })
                }));
            }
            let env = serve::environment(opts.tls, platform::system(), serve::variables)?;
            let (runtime, _lease) = installation(|i| i.open())?;
            tokio::runtime::Runtime::new()?.block_on(serve::run(runtime, env))
        }
        Command::ImportLegacy { .. } | Command::Rollback => installation(|i| i.explicit(&cmd)),
        Command::Healthcheck | Command::Heap { file: None } => probe(cmd),
        Command::Web(_)
        | Command::Serve(_)
        | Command::Daemon {
            action: Some(Daemon::Web { .. }),
        } => Err(io::Error::other(
            "The web page is not available in this build.",
        )),
        Command::App { .. } | Command::Tray | Command::Panel => Err(io::Error::other(
            "The desktop application is not available in this build.",
        )),
        Command::Cpu { .. } | Command::Heap { .. } | Command::Goroutines { .. } => Err(
            io::Error::other("Go profiles are unavailable. Use moepie heap for process memory."),
        ),
        _ => Err(io::Error::other(
            "This command is not available in this build.",
        )),
    }
}

fn installation<T>(run: impl FnOnce(Installation<'_>) -> io::Result<T>) -> io::Result<T> {
    let paths = paths()?.environment().map_err(io::Error::other)?;
    let host = SystemHost {
        paths: &paths,
        #[cfg(windows)]
        system_root: platform::system_root()?,
    };
    run(Installation {
        paths: &paths,
        host: &host,
        progress: &Console,
        steps: standard_steps(),
    })
}

fn probe(cmd: Command) -> io::Result<()> {
    let addr = serve::variables("MAGPIE_ADDR")?;
    let dir = if addr.is_empty() {
        Some(paths()?.data_root()?)
    } else {
        None
    };
    let at = serve::probe_addr(&addr, dir.as_deref())?;
    let pid = tokio::runtime::Runtime::new()?.block_on(moepie_server::serve::gateway_pid(at))?;
    if matches!(cmd, Command::Healthcheck) {
        return Ok(());
    }
    let bytes = pid
        .and_then(platform::rss)
        .ok_or_else(|| io::Error::other("Gateway memory statistics unavailable"))?;
    output(format_args!(
        "Gateway resident memory: {bytes} bytes (RSS). Go heap profiles are unavailable.\n"
    ))
}
