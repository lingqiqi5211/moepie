use moepie_cli::{
    Command,
    args::Daemon,
    finish, output, parse, paths, platform, serve,
    services::{Os, System, User, autostart, daemon, uninstall},
    signals,
    startup::{Console, Installation},
};
use moepie_core::migrate::{SystemHost, standard_steps};
#[cfg(windows)]
use moepie_core::proc::Command as Tool;
use moepie_core::termsafe;
use std::{env, io, process::ExitCode};

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Err(error) = moepie_core::proc::restrict_dll_search() {
        return finish(Err(io::Error::other(format!(
            "Could not restrict DLL search directories: {error}"
        ))));
    }
    let args: Vec<_> = env::args_os().skip(1).collect();
    #[cfg(target_os = "linux")]
    if let Some(result) = moepie_core::proc::claude_wsl_child(&args) {
        return ExitCode::from(result.unwrap_or(1));
    }
    if let Some(result) = moepie_core::proc::terminal_child(&args) {
        return match result {
            Ok(code) => ExitCode::from(code),
            Err(error) => finish(Err(error)),
        };
    }
    if let Some(result) = moepie_server::claude_tool_child(&args) {
        return if result.is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let Some(accepted) = moepie_core::accounts::claude::browser(&args) {
        return if accepted {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    #[cfg(windows)]
    if args == ["--background", autostart::START] || args == ["--login-child", autostart::START] {
        let result = if args[0] == "--background" {
            env::current_exe().and_then(|exe| {
                Tool::new(exe)
                    .args(["--login-child", autostart::START])
                    .launch_at_login()
            })
        } else {
            parse::parse(vec![autostart::START.into()])
                .map_err(|_| io::Error::other("Invalid login action"))
                .and_then(|cli| run(cli.command))
        };
        if let Err(error) = &result
            && let Ok(paths) = paths()
            && let Ok(root) = paths.data_root()
        {
            let _ = System { paths: &paths }.login_failure(&root, error);
        }
        return finish(result);
    }
    match parse::parse(args) {
        Ok(cli) if matches!(cli.command, Command::Serve(_)) => {
            moepie_cli::finish_serve(run(cli.command))
        }
        Ok(cli) => finish(run(cli.command)),
        Err(early) => {
            if early.code == 0 {
                return finish(output(early.text));
            }
            use std::io::Write;
            let _ = io::stderr()
                .lock()
                .write_all(termsafe::text(&early.text).as_bytes());
            early.code.into()
        }
    }
}

fn run_gateway(start: impl Future<Output = io::Result<()>>) -> io::Result<()> {
    // Migration, platform queries and signal probes run under the inherited
    // limit before the serving runtime is created.
    #[cfg(unix)]
    let _limit = platform::gateway_file_limit().inspect_err(|error| {
        termsafe::diagnostic(format_args!("Could not raise the open file limit: {error}"));
    });
    tokio::runtime::Runtime::new()?.block_on(start)
}

fn run(cmd: Command) -> io::Result<()> {
    match cmd {
        Command::Version => output(concat!("moepie ", env!("CARGO_PKG_VERSION"), "\n")),
        Command::Licenses => output(concat!(
            include_str!("../../../LICENSE"),
            "\n此版本尚未附带第三方组件公告\n"
        )),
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
                return run_gateway(signals::watch(true, |stop| {
                    moepie_server::serve(addr, Some(path), async {
                        let _ = stop.await;
                    })
                }));
            }
            let env = serve::environment(opts.tls, platform::system(), serve::variables)?;
            let (runtime, _lease) = installation(|i| i.open_production())?;
            let paths = paths()?;
            let root = paths.data_root()?;
            let user = User {
                paths: &paths,
                root: &root,
                os: Os::current(),
                ops: &System { paths: &paths },
            };
            // The plugin child does not inherit the CLI's environment or
            // proxy secrets. Routing is selected per operation by the host.
            let vars = [
                "PATH",
                "HOME",
                "USERPROFILE",
                "SystemRoot",
                "TEMP",
                "TMP",
                "TMPDIR",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "MAGPIE_BUN",
                // Only the downloader sees these. Environment::command strips
                // them before creating any child process.
                "GITHUB_TOKEN",
                "GH_TOKEN",
                "npm_config_registry",
                "NPM_CONFIG_REGISTRY",
                "BUN_CONFIG_REGISTRY",
                "SSL_CERT_FILE",
                "SSL_CERT_DIR",
                "NODE_EXTRA_CA_CERTS",
                "NODE_USE_SYSTEM_CA",
            ]
            .into_iter()
            .filter_map(|name| env::var_os(name).map(|value| (name.into(), value)))
            .collect();
            #[cfg(windows)]
            let cache = user.prepare_cache()?;
            #[cfg(not(windows))]
            let cache = user.cache();
            runtime.configure_plugins(cache, vars)?;
            run_gateway(serve::run(runtime, env))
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
        Command::Log(_)
        | Command::Daemon { .. }
        | Command::Autostart { .. }
        | Command::Uninstall { .. } => service(cmd),
    }
}

fn service(cmd: Command) -> io::Result<()> {
    use std::io::{IsTerminal, Write};
    if let Command::Daemon {
        action: Some(Daemon::Install(ref opts)),
    } = cmd
        && (opts.web || opts.page.addr.is_some() || opts.page.lan)
    {
        return Err(io::Error::other(
            "The web page is not available in this build.",
        ));
    }
    let paths = paths()?;
    let root = paths.data_root()?;
    let user = User {
        paths: &paths,
        root: &root,
        os: Os::current(),
        ops: &System { paths: &paths },
    };
    match cmd {
        Command::Log(opts) => moepie_cli::log::run(&user, opts),
        Command::Daemon { action } => {
            let env = if matches!(action, Some(Daemon::Install(_))) {
                daemon::environment(serve::variables)?
            } else {
                Default::default()
            };
            output(daemon::run(&user, action.unwrap_or_default(), env)?)
        }
        Command::Autostart { action } => output(autostart::run(&user, action)?),
        Command::Uninstall { yes } => {
            eprintln!("{}", uninstall::WARNING);
            let data =
                moepie_cli::xdg_home(&paths.home, env::var_os("XDG_DATA_HOME"), ".local/share");
            output(uninstall::run(&user, &data, |dirs| {
                if yes {
                    return Ok(true);
                }
                if !io::stdin().is_terminal() {
                    return Err(io::Error::other(
                        "Use --yes to remove services, settings, keys and usage without a prompt.",
                    ));
                }
                for dir in dirs {
                    eprintln!("Delete {}", termsafe::line(&dir.to_string_lossy()));
                }
                eprint!(
                    "Uninstall moepie and delete its data (except Library and backups)? [y/N] "
                );
                io::stderr().flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                Ok(matches!(
                    answer.trim().to_ascii_lowercase().as_str(),
                    "y" | "yes"
                ))
            })?)
        }
        _ => unreachable!(),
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
