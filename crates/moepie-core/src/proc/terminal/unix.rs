use super::{COLS, ROWS, relay};
use nix::{
    fcntl::{FcntlArg, FdFlag, OFlag, fcntl, open},
    poll::{PollFd, PollFlags, poll},
    pty::{Winsize, openpty},
    sys::stat::Mode,
    unistd::{getpgrp, getpid, getsid, tcgetpgrp, ttyname},
};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    os::{fd::AsFd, unix::process::ExitStatusExt},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn run(program: &OsStr, args: &[OsString]) -> io::Result<u8> {
    if getsid(None)? != getpid() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pseudo-terminal helper does not own its session",
        ));
    }
    let size = Winsize {
        ws_row: ROWS,
        ws_col: COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pair = openpty(&size, None)?;
    fcntl(&pair.master, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    // As session leader, opening the slave acquires its controlling terminal.
    let slave = File::from(open(
        &ttyname(&pair.slave)?,
        OFlag::O_RDWR | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?);
    let controlling = File::open("/dev/tty")?;
    if tcgetpgrp(&controlling)? != getpgrp() {
        return Err(io::Error::other(
            "pseudo-terminal is not the session's foreground terminal",
        ));
    }
    drop(controlling);
    drop(pair.slave);
    // Catch the supervisor's group-wide SIGTERM in the launcher so it keeps
    // the terminal open until the foreground child exits. Exec restores the
    // child disposition and the supervisor can still force-kill the group.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let _termination = {
        let _entered = runtime.enter();
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?
    };
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave)
        .spawn()?;
    let master = File::from(pair.master);
    let ended = Arc::new(AtomicBool::new(false));
    let output = Output {
        master: master.try_clone()?,
        ended: ended.clone(),
    };
    relay(master, output, move || {
        let status = child.wait()?;
        ended.store(true, Ordering::Release);
        let code = status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
        Ok(u8::try_from(code).unwrap_or(1))
    })
}

struct Output {
    master: File,
    ended: Arc<AtomicBool>,
}

impl Read for Output {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let ended = self.ended.load(Ordering::Acquire);
            let mut poll_fd = [PollFd::new(self.master.as_fd(), PollFlags::POLLIN)];
            let ready = poll(&mut poll_fd, if ended { 0_u8 } else { 50_u8 })?;
            if ready == 0 {
                // A controlling terminal or a descendant can keep the
                // slave open after the program ends. Drain queued data only.
                if ended {
                    return Ok(0);
                }
                continue;
            }
            return match self.master.read(buffer) {
                // Linux reports EIO from the last closed slave.
                Err(error) if error.raw_os_error() == Some(libc::EIO) => Ok(0),
                other => other,
            };
        }
    }
}
