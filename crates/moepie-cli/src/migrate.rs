use moepie_cli::{Command, beside, config_home, migration, plain};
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
    fn checkpoint(&self, operation: &'static str) -> Result<()> {
        if operation == "snapshot.cleanup.warning" {
            eprintln!("migration: failed snapshot cleanup incomplete, check private backups");
        }
        Ok(())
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
    let config = config_home(&home, env::var_os("XDG_CONFIG_HOME"));
    let app_data = if cfg!(windows) {
        required("APPDATA")?
    } else {
        config.clone()
    };
    // The program itself, also when it was started through a link.
    let exe = env::current_exe()?;
    let exe = plain(exe.canonicalize().unwrap_or(exe));
    let of_image = |key: &str| {
        cfg!(target_os = "linux")
            .then(|| env::var_os(key).map(PathBuf::from))
            .flatten()
    };
    let (image, mount) = (of_image("APPIMAGE"), of_image("APPDIR"));
    let beside = beside(&exe, image.as_deref(), mount.as_deref()).ok_or(Error::Environment)?;
    let docker =
        (cfg!(target_os = "linux") && config == Path::new("/config")).then(|| config.clone());
    let paths = Environment {
        home,
        app_data,
        config,
        beside,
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
