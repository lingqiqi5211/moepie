//! Plan first. An unconfirmed or busy installation must be unchanged.
use super::{Os, Registry, User, autostart, daemon};
use crate::args::{Daemon, Switch};
use std::{
    io,
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub fn folders(user: &User<'_>, data: &Path) -> io::Result<Vec<PathBuf>> {
    user.validate()?;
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
    for dir in &folders {
        if !dir.is_absolute()
            || dir.file_name().is_none()
            || dir.components().any(|c| c == Component::ParentDir)
            || [
                &p.home,
                &p.program,
                &p.config,
                &p.state,
                &p.app_data,
                &p.local,
                &p.cache,
            ]
            .iter()
            .any(|base| base.starts_with(dir))
            || (dir != user.root && (dir.starts_with(user.root) || user.root.starts_with(dir)))
        {
            return Err(io::Error::other(
                "Unsafe removal path. Nothing was changed.",
            ));
        }
    }
    folders.dedup();
    Ok(folders)
}

fn service_owner(user: &User<'_>, pid: u32) -> io::Result<bool> {
    if pid == 0 || !matches!(user.os, Os::Linux | Os::Mac) {
        return Ok(false);
    }
    let status = daemon::run(user, Daemon::Status, Default::default())?;
    Ok(status
        .lines()
        .any(|line| line == format!("MainPID={pid}") || line == format!("pid = {pid}")))
}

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
    if !confirm(&folders)? {
        return Err(io::Error::other("Nothing was changed."));
    }
    if let Some(pid) = user.ops.gateway(user.root, Duration::ZERO)?
        && !service_owner(user, pid)?
    {
        return Err(io::Error::other(
            "A gateway is running. Quit it first. Nothing was changed.",
        ));
    }
    if matches!(user.os, Os::Linux | Os::Mac) {
        daemon::run(user, Daemon::Uninstall, Default::default())?;
    }
    let mut out = autostart::run(user, Some(Switch::Off))?;
    shortcuts(user, data)?;
    user.ops.erase(user.root, &folders)?;
    out.push_str(&format!("Removed services and application data. Kept any Library and migration backups. Remove {} manually to finish.\n",user.paths.program.display()));
    Ok(out)
}
