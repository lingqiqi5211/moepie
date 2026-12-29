//! The helper starts from `proc::Command` before opening the terminal. The
//! supervising `Child` retains the process group and waits for it to empty.
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    sync::mpsc,
    thread,
    time::Duration,
};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub(super) const ACTION: &str = "--terminal-child";
const DRAIN: Duration = Duration::from_secs(1);
const ROWS: u16 = 40;
const COLS: u16 = 120;

/// Dispatch the internal terminal helper before reading any application settings.
#[doc(hidden)]
pub fn terminal_child(args: &[OsString]) -> Option<io::Result<u8>> {
    let (action, rest) = args.split_first()?;
    (action == ACTION).then(|| {
        let (program, args) = rest.split_first().ok_or(io::ErrorKind::InvalidInput)?;
        if program.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(unix)]
        return unix::run(program, args);
        #[cfg(windows)]
        return windows::run(program, args);
        #[cfg(not(any(unix, windows)))]
        Err(io::ErrorKind::Unsupported.into())
    })
}

fn relay(
    mut input: impl Write + Send + 'static,
    mut output: impl Read + Send + 'static,
    wait: impl FnOnce() -> io::Result<u8>,
) -> io::Result<u8> {
    // Each direction can block independently. The outer process owns these
    // threads and can terminate the entire helper even if a pipe is full.
    thread::Builder::new().spawn(move || {
        let _ = pump(&mut io::stdin().lock(), &mut input);
    })?;
    let (done, received) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let result = pump(&mut output, &mut io::stdout().lock());
        // The gateway can close both pipes as soon as it has the transcript.
        // Dropping the last PTY master then sends SIGHUP to the foreground
        // group. Drain shutdown output until the CLI releases its locks and
        // exits. The supervisor still enforces the process group's deadline.
        #[cfg(unix)]
        let result = match result {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                pump(&mut output, &mut io::sink())
            }
            other => other,
        };
        let _ = done.send(result);
    })?;
    let code = wait()?;
    received.recv_timeout(DRAIN).map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "pseudo-terminal output did not close",
        )
    })??;
    Ok(code)
}

fn pump(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let count = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            read => read?,
        };
        if count == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..count])?;
        writer.flush()?;
    }
}
