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

#[test]
fn serve_and_healthcheck_are_commands() {
    use moepie_cli::Command;
    assert!(matches!(
        Cli::try_parse_from(["moepie", "serve"]).unwrap().command,
        Command::Serve { config: None }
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
