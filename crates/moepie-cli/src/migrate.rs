use moepie_cli::{Command, migration};
use moepie_core::migrate::{Environment, Error, Migration, Progress, Result, Stage, SystemHost};
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

struct Console;
impl Progress for Console {
    fn stage(&self, stage: Stage) {
        eprintln!("migration: {stage:?}");
    }
    fn usage(&self, bytes: u64, total: u64) {
        eprintln!("usage: {bytes}/{total} bytes");
    }
}

fn required(key: &str) -> Result<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(Error::Environment)
}
fn run_command(cmd: &Command) -> Result<String> {
    let home = required(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let config = match env::var_os("XDG_CONFIG_HOME") {
        None => home.join(".config"),
        Some(value) => PathBuf::from(value),
    };
    let app_data = if cfg!(windows) {
        required("APPDATA")?
    } else {
        config.clone()
    };
    let exe = if cfg!(target_os = "linux") && env::var_os("APPIMAGE").is_some() {
        required("APPIMAGE")?
    } else {
        env::current_exe()?
    };
    let mut beside = exe.parent().ok_or(Error::Environment)?;
    if cfg!(target_os = "macos")
        && beside.ends_with("Contents/MacOS")
        && let Some(bundle) = beside.ancestors().nth(2)
        && bundle.extension().is_some_and(|e| e == "app")
    {
        beside = bundle.parent().ok_or(Error::Environment)?;
    }
    let docker =
        (cfg!(target_os = "linux") && config == Path::new("/config")).then(|| config.clone());
    let paths = Environment {
        home,
        app_data,
        config,
        beside: beside.into(),
        docker,
    };
    let host = SystemHost {
        paths: &paths,
        #[cfg(windows)]
        system_root: required("SystemRoot")?,
    };
    let job = Migration {
        source: &paths,
        host: &host,
        progress: &Console,
        credentials: None,
        steps: &[],
    };
    migration(cmd, &job).ok_or(Error::Environment)?
}

pub fn run(cmd: &Command) -> ExitCode {
    match run_command(cmd) {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("migration: {error}");
            ExitCode::FAILURE
        }
    }
}
