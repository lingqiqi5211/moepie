use std::{
    fmt,
    io::{self, Write},
    process::ExitCode,
};

/// Write exactly the command's output, including any final newline.
pub fn output(text: impl fmt::Display) -> io::Result<()> {
    let mut stream = io::stdout().lock();
    write!(stream, "{text}")?;
    stream.flush()
}

#[derive(Debug)]
struct Failure(u8, String);
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for Failure {}

/// Commands with additional exit codes can carry one through io::Result.
pub fn failure(code: u8, message: impl Into<String>) -> io::Error {
    io::Error::other(Failure(code, message.into()))
}

pub fn finish(result: io::Result<()>) -> ExitCode {
    let Err(error) = result else {
        return ExitCode::SUCCESS;
    };
    let _ = writeln!(io::stderr().lock(), "{error}");
    error
        .get_ref()
        .and_then(|e| e.downcast_ref::<Failure>())
        .map_or(ExitCode::FAILURE, |e| ExitCode::from(e.0))
}
