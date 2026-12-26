use clap::{Parser, error::ErrorKind};
use moepie_cli::Cli;

fn parse(args: &[&str]) -> ErrorKind {
    Cli::try_parse_from(args)
        .expect_err("nothing should run")
        .kind()
}

#[test]
fn help_and_version_stop_before_anything_runs() {
    assert_eq!(parse(&["moepie", "--help"]), ErrorKind::DisplayHelp);
    assert_eq!(parse(&["moepie", "--version"]), ErrorKind::DisplayVersion);
}

#[test]
fn unknown_flags_and_values_are_refused() {
    assert_eq!(
        parse(&["moepie", "--no-such-flag"]),
        ErrorKind::UnknownArgument
    );
    assert_eq!(
        parse(&["moepie", "no-such-command"]),
        ErrorKind::InvalidSubcommand
    );
    assert_eq!(
        parse(&["moepie", "serve", "--unknown"]),
        ErrorKind::UnknownArgument
    );
    assert_eq!(
        parse(&["moepie", "serve", "--config", "--help"]),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        parse(&["moepie", "healthcheck", "extra"]),
        ErrorKind::UnknownArgument
    );
}

macro_rules! early_exit {
    ($($name:ident: [$($arg:literal),+]),+ $(,)?) => {
        $(#[test]
        fn $name() {
            let args = ["moepie", $($arg),+];
            assert_eq!(parse(&[&args[..], &["--help"]].concat()), ErrorKind::DisplayHelp);
            assert_eq!(parse(&[&args[..], &["--bad-option"]].concat()), ErrorKind::UnknownArgument);
        })+
    };
}

early_exit! {
    serve: ["serve"], health: ["healthcheck"], version: ["version"], licenses: ["licenses"],
    app: ["app"], gui: ["gui"], tray: ["tray"], panel: ["panel"], web: ["web"],
    log: ["log"], logs: ["logs"], heap: ["heap"], cpu: ["cpu"], goroutines: ["goroutines"],
    daemon: ["daemon"], install: ["daemon", "install"], remove: ["daemon", "remove"],
    service_uninstall: ["daemon", "uninstall"], start: ["daemon", "start"], stop: ["daemon", "stop"],
    restart: ["daemon", "restart"], status: ["daemon", "status"], page: ["daemon", "web"],
    autostart: ["autostart"], uninstall: ["uninstall"], import: ["import-legacy"], rollback: ["rollback"],
}

#[test]
fn conflicting_actions_and_malformed_values_never_dispatch() {
    for input in [
        "log --path -f",
        "log --path -n 2",
        "log -n -1",
        "serve --web=bad",
        "daemon install --addr bad",
        "daemon install --no-web --web",
        "daemon install --no-web --lan",
        "daemon install --no-tls --tls-key x",
        "daemon stop --web",
        "autostart status",
        "uninstall --data-after 1",
        "heap -",
        "goroutines a b",
        "cpu --seconds 4",
        "cpu --seconds 121",
        "cpu --seconds 5 --seconds 6",
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("moepie").chain(input.split_whitespace())).is_err(),
            "{input}"
        );
    }
    assert!(Cli::try_parse_from(["moepie", "serve", "--web="]).is_err());
    assert!(matches!(
        Cli::try_parse_from(["moepie", "serve", "--web=127.0.0.1:0"]).unwrap().command,
        moepie_cli::Command::Serve(opts) if opts.web.as_deref() == Some("127.0.0.1:0")
    ));
    assert!(matches!(
        Cli::try_parse_from(["moepie", "-v"]).unwrap().command,
        moepie_cli::Command::Version
    ));
    for value in ["5", "120"] {
        assert!(
            matches!(Cli::try_parse_from(["moepie", "cpu", "--seconds", value]).unwrap().command,
            moepie_cli::Command::Cpu { seconds: Some(n), .. } if n.to_string() == value)
        );
    }
}

#[test]
fn second_word_help_precedes_options_and_positional_arguments() {
    for command in [
        "serve",
        "version",
        "licenses",
        "log",
        "logs",
        "daemon",
        "autostart",
        "uninstall",
        "web",
        "gui",
        "app",
        "tray",
        "panel",
        "heap",
        "cpu",
        "goroutines",
        "healthcheck",
        "import-legacy",
        "rollback",
    ] {
        let parsed = moepie_cli::parse::parse(vec![
            command.into(),
            "help".into(),
            "--private-value".into(),
        ])
        .unwrap_err();
        assert_eq!(parsed.code, 0, "{command}");
        assert!(parsed.text.contains("Usage:"));
        assert!(!parsed.text.contains("private-value"));
    }
}

#[test]
fn early_diagnostics_never_reflect_arguments() {
    let parse =
        |args: &[&str]| moepie_cli::parse::parse(args.iter().copied().map(Into::into).collect());
    for prefix in [
        "magpie://",
        "moepie://",
        "MAGPIE://",
        "MoePie://",
        "https://usemagpie.ai/import#",
    ] {
        let link = format!("{prefix}private-test-marker");
        let failure = parse(&[&link, "--unknown"]).unwrap_err();
        assert_eq!(failure.code, 1);
        assert!(!failure.text.contains("private-test-marker"));
    }
    for args in [
        &["install", "private-test-marker"],
        &["--background", "private-test-marker"],
    ] {
        let failure = parse(args).unwrap_err();
        assert_eq!(failure.code, 2);
        assert!(!failure.text.contains("private-test-marker"));
    }
    let help = parse(&["--help"]).unwrap_err();
    assert_eq!(help.code, 0);
    assert!(!help.text.contains("--background"));
    assert!(help.text.contains("serve"));
}

#[test]
fn serve_and_healthcheck_are_commands() {
    use moepie_cli::Command;
    assert!(matches!(
        Cli::try_parse_from(["moepie", "serve"]).unwrap().command,
        Command::Serve(moepie_cli::args::Serve {
            config: None,
            web: None,
            ..
        })
    ));
    assert!(matches!(
        Cli::try_parse_from(["moepie", "healthcheck"])
            .unwrap()
            .command,
        Command::Healthcheck
    ));
    assert_eq!(
        parse(&["moepie", "serve", "--help"]),
        ErrorKind::DisplayHelp
    );
}
