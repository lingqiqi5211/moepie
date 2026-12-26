//! A replacement is committed only once the manager and the gateway agree on a PID.
use super::*;

pub(super) fn backup(user: &User<'_>) -> PathBuf {
    file(user, CURRENT).with_added_extension("previous")
}

fn park(user: &User<'_>, legacy: bool) -> io::Result<()> {
    // A previous attempt may have loaded the candidate before being interrupted.
    if user.os == Os::Linux {
        // systemd may not know the newly written unit yet.
        systemctl(user, &["daemon-reload"])?;
    }
    for name in NAMES {
        if user.os == Os::Mac {
            launchd(user, name, &Daemon::Stop)?;
        } else if name == CURRENT || legacy {
            systemctl(user, &["disable", "--now", &format!("{name}.service")])?;
        }
    }
    let folders = [user.root.to_owned()];
    let _idle = user
        .ops
        .exclusive(user.root, &folders, Duration::from_secs(45))?;
    Ok(())
}

fn recovery(user: &User<'_>, name: &str) -> String {
    if user.os == Os::Mac {
        format!(
            "launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.yetone.{name}.serve.plist"
        )
    } else {
        format!("systemctl --user daemon-reload && systemctl --user enable --now {name}.service")
    }
}

fn restore(user: &User<'_>, previous: Option<&str>, name: &str, action: &Daemon) -> io::Result<()> {
    // Never start a fallback while the candidate might still be draining.
    let stopped = park(user, name == "magpie");
    let path = file(user, CURRENT);
    if let Some(body) = previous {
        user.ops.write(&path, body, Mode::Private)?;
    }
    stopped?;
    if previous.is_none() {
        user.ops.remove(&path)?;
    }
    manage(user, name, action)?;
    if service_pid(&manage(user, name, &Daemon::Status)?).is_none() {
        return Err(io::Error::other("No service PID reported"));
    }
    if previous.is_some() {
        user.ops.remove(&backup(user))?;
    }
    Ok(())
}

pub(super) fn replace(
    user: &User<'_>,
    before: Option<&str>,
    legacy: bool,
    body: &str,
    action: &Daemon,
) -> io::Result<bool> {
    let path = file(user, CURRENT);
    let copy = backup(user);
    // Keep the first snapshot across retries, never back up a half-installed unit over it.
    let saved = user.ops.read(&copy)?;
    if saved.is_none()
        && let Some(original) = before
    {
        user.ops.write(&copy, original, Mode::Private)?;
    }
    let previous = saved.as_deref().or(before);
    user.ops.write(&path, body, Mode::Private)?;
    let replacing = legacy || previous.is_some();
    let start = || {
        if replacing || user.os == Os::Mac {
            park(user, legacy)?;
        }
        manage(user, CURRENT, action)?;
        let answers = answers(user);
        if replacing && !answers {
            return Err(io::Error::other(
                "Gateway did not answer with the new service PID",
            ));
        }
        Ok(answers)
    };
    let answers = start().map_err(|error| {
        let name = if legacy { "magpie" } else { CURRENT };
        let reason = format!("New service file written but moepie was not started or verified: {error}.");
        if !replacing {
            return io::Error::other(format!("{reason} Check moepie daemon status and retry moepie daemon install."));
        }
        match restore(user, previous, name, action) {
            Ok(()) => io::Error::other(format!("{reason} Restored {name}.")),
            Err(e) => io::Error::other(format!("{reason} The previous {name} service may be stopped. Recovery failed: {e}. Check moepie daemon status. Once both services have stopped and released the directory, run: {}",recovery(user,name))),
        }
    })?;
    // A cleanup failure must leave the verified replacement running. Retrying
    // install repeats the handover with both names stopped before any start.
    let finish = || -> io::Result<()> {
        user.ops.remove(&user.root.join("daemon-removed"))?;
        if legacy {
            user.ops.remove(&file(user, "magpie"))?;
            if user.os == Os::Linux {
                systemctl(user, &["daemon-reload"])?;
            }
        }
        if previous.is_some() {
            user.ops.remove(&copy)?;
        }
        Ok(())
    };
    finish().map_err(|e| {
        io::Error::other(format!(
            "Service installed. Cleanup failed: {e}. Retry moepie daemon install."
        ))
    })?;
    Ok(answers)
}
