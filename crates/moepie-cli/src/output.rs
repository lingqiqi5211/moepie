use moepie_core::termsafe;
use std::{
    fmt,
    io::{self, Write},
    process::ExitCode,
};

/// Human-readable output. Machine formats escape controls before this point.
pub fn output(text: impl fmt::Display) -> io::Result<()> {
    let value = text.to_string();
    let mut stream = io::stdout().lock();
    stream.write_all(termsafe::text(&value).as_bytes())?;
    stream.flush()
}

#[derive(Debug)]
enum Failure {
    Command(u8, String),
    Signal(u8, &'static str),
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(_, message) => f.write_str(message),
            Self::Signal(_, message) => f.write_str(message),
        }
    }
}
impl std::error::Error for Failure {}

/// Commands with additional exit codes can carry one through io::Result.
pub fn failure(code: u8, message: impl Into<String>) -> io::Error {
    io::Error::other(Failure::Command(code, message.into()))
}

pub(crate) fn stopped(code: u8, message: &'static str) -> io::Error {
    io::Error::other(Failure::Signal(code, message))
}

pub(crate) fn is_signal(error: &io::Error) -> bool {
    matches!(
        error.get_ref().and_then(|e| e.downcast_ref::<Failure>()),
        Some(Failure::Signal(..))
    )
}

pub fn finish(result: io::Result<()>) -> ExitCode {
    let Err(error) = result else {
        return ExitCode::SUCCESS;
    };
    let _ = writeln!(
        io::stderr().lock(),
        "{}",
        termsafe::text(&error.to_string())
    );
    exit_code(&error)
}

pub fn finish_serve(result: io::Result<()>) -> ExitCode {
    let Err(error) = result else {
        return ExitCode::SUCCESS;
    };
    termsafe::diagnostic(format_args!("{}", termsafe::line(&error.to_string())));
    exit_code(&error)
}

fn exit_code(error: &io::Error) -> ExitCode {
    match error.get_ref().and_then(|e| e.downcast_ref::<Failure>()) {
        Some(Failure::Signal(code, _)) => {
            #[cfg(unix)]
            let _ = moepie_core::proc::resend_signal(*code);
            ExitCode::from(*code)
        }
        Some(Failure::Command(code, _)) => ExitCode::from(*code),
        None => ExitCode::FAILURE,
    }
}
