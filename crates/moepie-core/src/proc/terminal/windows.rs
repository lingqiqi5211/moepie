use super::{COLS, ROWS, relay};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::Path,
    thread,
};

pub(super) fn run(program: &OsStr, args: &[OsString]) -> io::Result<u8> {
    let cwd = env::current_dir()?;
    let command = command(Path::new(program), args, &cwd, |name| env::var_os(name))?;
    let size = PtySize {
        rows: ROWS,
        cols: COLS,
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = native_pty_system()
        .openpty(size)
        .map_err(io::Error::other)?;
    let input = pair.master.take_writer().map_err(io::Error::other)?;
    let output = pair.master.try_clone_reader().map_err(io::Error::other)?;
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(io::Error::other)?;
    drop(pair.slave);
    relay(input, output, move || {
        let status = child.wait()?;
        // Closing ConPTY can wait for its output reader. The supervisor can
        // still kill this helper while the independent reader drains it.
        thread::Builder::new().spawn(move || drop(pair.master))?;
        Ok(u8::try_from(status.exit_code()).unwrap_or(1))
    })
}

const CHILD_ENV: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "PATH",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "TERM",
    "COLORTERM",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_OAUTH_TOKEN",
    crate::proc::CLAUDE_TOOL_CHANNEL_ENV,
    "ENABLE_CLAUDEAI_MCP_SERVERS",
    "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
    "DISABLE_TELEMETRY",
    "DISABLE_ERROR_REPORTING",
    "DISABLE_AUTOUPDATER",
];

fn command(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    environment: impl Fn(&str) -> Option<OsString>,
) -> io::Result<CommandBuilder> {
    if program
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("wsl"))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the Windows pseudo-terminal cannot supervise a process inside WSL",
        ));
    }
    if !program.is_absolute()
        || program
            .file_stem()
            .is_some_and(|name| name.eq_ignore_ascii_case("cmd"))
        || !program
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        || !program.is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the Windows pseudo-terminal needs an absolute path to a native executable",
        ));
    }
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the Windows pseudo-terminal needs an existing absolute working directory",
        ));
    }
    // Fixed serde layout of portable-pty 0.9.0. Its public constructors
    // read the registry environment before `env_clear` can be called.
    let mut command: CommandBuilder =
        serde_json::from_str(r#"{"args":[],"envs":{},"cwd":null,"controlling_tty":true}"#)
            .map_err(io::Error::other)?;
    command.get_argv_mut().push(program.as_os_str().to_owned());
    command.args(args);
    command.cwd(cwd);
    for name in CHILD_ENV {
        if let Some(value) = environment(name) {
            command.env(name, value);
        }
    }
    Ok(command)
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/terminal_windows.rs"]
mod tests;
