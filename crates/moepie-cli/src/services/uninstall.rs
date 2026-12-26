//! Plan first. An unconfirmed or busy installation must be unchanged.
use super::{Os, Registry, User, autostart, daemon};
use crate::args::{Daemon, Switch};
use std::{
    io,
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub fn folders(user: &User<'_>, data: &Path) -> io::Result<Vec<PathBuf>> {
    let p = user.paths;
    let mut folders = vec![user.root.to_owned()];
    if !user.portable() {
        folders.push(user.cache());
        match user.os {
            Os::Mac => folders.push(p.home.join("Library/Caches/moepie")),
            Os::Windows => folders.extend([
                p.local.join("moepie/cache"),
                p.local.join("moepie/webview2"),
            ]),
            Os::Linux => folders.push(data.join("magpie")),
            Os::Android => (),
        }
    }
    checked(user, &folders)
}

pub(super) fn checked(user: &User<'_>, folders: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    user.validate()?;
    let mut plan: Vec<PathBuf> = Vec::new();
    for dir in folders {
        if plan.iter().any(|p| user.os.same(p, dir)) {
            continue;
        }
        if !dir.is_absolute()
            || dir.file_name().is_none()
            || dir.components().any(|c| c == Component::ParentDir)
            || user.protected(dir)
            || plan
                .iter()
                .any(|p| user.os.within(p, dir) || user.os.within(dir, p))
        {
            return Err(io::Error::other(
                "Unsafe removal path. Nothing was changed.",
            ));
        }
        plan.push(dir.clone());
    }
    if plan.first().is_none_or(|path| path != user.root) {
        return Err(io::Error::other(
            "Removal plan does not start at the data directory.",
        ));
    }
    Ok(plan)
}

const RELEASE_LIMIT: Duration = Duration::from_secs(45);

fn shortcuts(user: &User<'_>, data: &Path) -> io::Result<()> {
    match user.os {
        Os::Windows => {
            user.ops
                .registry("magpie", Registry::Cleanup(&user.paths.program))?;
        }
        Os::Linux => {
            let desktop = data.join("applications/moepie.desktop");
            if let Some(contents) = user.ops.read(&desktop)? {
                let exe = user.executable()?;
                if contents.lines().any(|l| {
                    l.strip_prefix("Exec=")
                        .is_some_and(|s| s.trim_end_matches(" %u").trim_matches('"') == exe)
                }) {
                    user.ops.remove(&desktop)?;
                    for icon in ["moepie.png", "magpie.png"] {
                        user.ops
                            .remove(&data.join("icons/hicolor/256x256/apps").join(icon))?;
                    }
                }
            }
        }
        _ => (),
    }
    Ok(())
}

pub const WARNING: &str = "Agent settings will NOT be disconnected or restored by this build. Disconnect agents manually before uninstalling.";
pub fn run(
    user: &User<'_>,
    data: &Path,
    confirm: impl FnOnce(&[PathBuf]) -> io::Result<bool>,
) -> io::Result<String> {
    let folders = folders(user, data)?;
    // Probe availability is advisory. The directory lease and offline lock
    // are mandatory even when discovery or local interface lookup fails.
    let pid = user.ops.gateway(user.root, Duration::ZERO).ok().flatten();
    let active = daemon::running(user)?;
    if pid.is_some_and(|pid| !active.iter().any(|(_, owner)| pid == *owner))
        || (user.ops.leased(user.root)? && active.is_empty())
    {
        return Err(io::Error::other(
            "A gateway is running. Quit it first. Nothing was changed.",
        ));
    }
    if !confirm(&folders)? {
        return Err(io::Error::other("Nothing was changed."));
    }
    let wait = if active.is_empty() {
        Duration::ZERO
    } else {
        daemon::run(user, Daemon::Stop, Default::default())?;
        RELEASE_LIMIT
    };
    let erase = user.ops.exclusive(user.root, &folders, wait).map_err(|e| {
        if active.is_empty() {return e;}
        let restart = if active.iter().any(|(name, _)| *name == "moepie") {
            "moepie daemon start"
        } else if user.os == Os::Mac {
            "launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.yetone.magpie.serve.plist"
        } else { "systemctl --user start magpie.service" };
        io::Error::other(format!("Service stopped but the directory could not be locked. Nothing removed. Restart with {restart}. {e}"))
    })?;
    daemon::remove_all(user)?;
    let mut out = autostart::run(user, Some(Switch::Off))?;
    shortcuts(user, data)?;
    erase()?;
    out.push_str(&format!("Removed services and application data. Kept any Library and migration backups. Remove {} manually to finish.\n",user.paths.program.display()));
    Ok(out)
}
