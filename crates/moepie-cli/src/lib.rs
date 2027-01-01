//! The command line. Parse all arguments before reading settings or starting IO.

use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
};

use clap::{Parser, Subcommand};

pub mod args;
pub mod log;
pub mod management;
pub mod parse;
mod paths;
pub mod platform;
pub mod serve;
pub mod services;
pub mod signals;
pub mod startup;
pub use paths::{Paths, paths};
mod output;
pub use output::{failure, finish, finish_serve, output};

/// Every agent's model, one local gateway.
#[derive(Debug, Parser)]
#[command(name = "moepie", version, arg_required_else_help = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the local gateway in the foreground (MAGPIE_ADDR, default 127.0.0.1:3425).
    Serve(args::Serve),
    /// Show the version.
    #[command(short_flag = 'v')]
    Version,
    /// Print the project license and third-party notice availability.
    Licenses,
    /// Locate, tail or follow the application log.
    #[command(alias = "logs")]
    Log(args::Log),
    /// Manage the current user's background gateway.
    Daemon {
        #[command(subcommand)]
        action: Option<args::Daemon>,
    },
    /// Inspect or change startup at login or boot.
    Autostart {
        action: Option<args::Switch>,
    },
    /// Remove the service and files. Agent settings are not restored yet.
    Uninstall {
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// Browser page (unavailable in this build).
    Web(args::Web),
    #[command(alias = "gui")]
    App {
        tab: Option<String>,
    },
    Tray,
    Panel,
    /// Report process memory. Go profiles are unavailable.
    Heap {
        #[arg(value_parser = args::filename)]
        file: Option<PathBuf>,
    },
    Cpu {
        #[arg(value_parser = args::filename)]
        file: Option<PathBuf>,
        #[arg(long, value_parser = clap::value_parser!(u8).range(5..=120))]
        seconds: Option<u8>,
    },
    Goroutines {
        #[arg(value_parser = args::filename)]
        file: Option<PathBuf>,
    },
    #[command(flatten)]
    Management(management::Commands),
    /// Exit successfully when the local gateway answers.
    Healthcheck,
    /// Upgrade 0.1.x data in place and keep a verified, private snapshot.
    ImportLegacy {
        /// Inspect the data and available space without writing or stopping anything.
        #[arg(long)]
        check: bool,
    },
    /// Restore the permanent snapshot and keep the current tree alongside it.
    Rollback,
}

/// Both commands finish synchronously, before starting the gateway runtime.
pub fn migration(
    command: &Command,
    job: &dyn moepie_core::migrate::Upgrade,
) -> Option<moepie_core::migrate::Result<String>> {
    match command {
        Command::ImportLegacy { check } => Some(job.import_legacy(*check)),
        Command::Rollback => Some(job.rollback()),
        _ => None,
    }
}

/// The configuration folder of 0.1.x. An empty or relative variable is unset.
pub fn config_home(home: &Path, xdg: Option<OsString>) -> PathBuf {
    xdg_home(home, xdg, ".config")
}

pub fn xdg_home(home: &Path, xdg: Option<OsString>, fallback: &str) -> PathBuf {
    xdg.map(PathBuf::from)
        .filter(|path| path.has_root())
        // A drive-less Windows root is on the current drive, even `/c/...`.
        .map(|path| std::path::absolute(&path).unwrap_or(path))
        .map_or_else(|| followed(home.join(fallback)), followed)
}

/// A folder of the user's, past any link on the way to it. A home on another
/// disk or a linked `~/.config` is ordinary, and 0.1.x followed both, while the
/// data folder and all below it must hold no link. A path without one stays as
/// written: resolving it could turn a mapped Windows drive into its share.
pub fn followed(path: PathBuf) -> PathBuf {
    let linked = |part: &Path| {
        std::fs::symlink_metadata(part).is_ok_and(|meta| {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes() & 0x400 != 0
            }
            #[cfg(not(windows))]
            meta.is_symlink()
        })
    };
    if path.components().any(|c| c == Component::ParentDir) || !path.ancestors().any(linked) {
        return path;
    }
    real(&path)
}

/// The one name of a place that several may lead to: a link, a short name or a
/// mapped drive on Windows. What does not exist yet is added as written.
fn real(path: &Path) -> PathBuf {
    for part in path.ancestors() {
        if let (Ok(real), Ok(rest)) = (part.canonicalize(), path.strip_prefix(part)) {
            let mut out = plain(real);
            out.extend(rest);
            return out;
        }
    }
    path.to_owned()
}

/// Where 0.1.x keeps portable data: beside the program, its `.app` or its
/// AppImage. Every program that an AppImage starts inherits `image` and
/// `mount`, so they count only for one that runs from inside the mount.
pub fn beside(exe: &Path, image: Option<&Path>, mount: Option<&Path>) -> Option<PathBuf> {
    if let (Some(image), Some(mount)) = (image, mount)
        && !image.as_os_str().is_empty()
        && mount.is_absolute()
        && exe.starts_with(mount)
    {
        return std::path::absolute(image)
            .ok()?
            .parent()
            .map(Path::to_owned);
    }
    let dir = exe.parent()?;
    if dir.ends_with("Contents/MacOS")
        && let Some(app) = dir.ancestors().nth(2)
        && app
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return app.parent().map(Path::to_owned);
    }
    Some(dir.to_owned())
}

/// Resolving a link on Windows gives a `\\?\` path, unlike every other path
/// that the result is compared with.
pub fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            let start = match prefix.kind() {
                Prefix::VerbatimDisk(letter) => format!("{}:", char::from(letter)).into(),
                Prefix::VerbatimUNC(server, share) => {
                    let mut start = OsString::from(r"\\");
                    start.push(server);
                    start.push(r"\");
                    start.push(share);
                    start
                }
                _ => return path,
            };
            let mut out = PathBuf::from(start);
            out.extend(path.components().skip(1));
            return out;
        }
    }
    path
}
