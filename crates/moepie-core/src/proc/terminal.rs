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
    let input_pump = thread::Builder::new().spawn(move || {
        let _ = pump(&mut io::stdin().lock(), &mut input);
        // ConPTY closes the console when it loses the last input writer.
        // Keep the writer in the thread result until the supervised child
        // exits, even if the gateway has already closed its end of stdin.
        #[cfg(windows)]
        input
    })?;
    let (done, received) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let result = pump(&mut output, &mut io::stdout().lock());
        // The gateway can close both pipes as soon as it has the transcript.
        // Keep draining so a final write cannot block ConPTY or lose the last
        // Unix PTY master and send SIGHUP during account cleanup. The outer
        // supervisor still enforces the process tree's shutdown deadline.
        let result = match result {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                pump(&mut output, &mut io::sink())
            }
            other => other,
        };
        let _ = done.send(result);
    })?;
    let code = wait()?;
    // Never join a pump that can still be blocked reading the parent pipe.
    drop(input_pump);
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
