//! A replacement commits when the PID check passes and its recovery copy is durable.
use super::*;

// A raw backup predates verification. Neither a unit nor a plist can start
// with NUL. A confirmed copy supersedes even a leftover magpie service.
const CONFIRMED: &str = "\0moepie\n";
const ABSENT: &str = "\0absent\n";

// Distinguish an interrupted first switch from a reinstall of an existing unit.
// A file written by an interrupted installer is never itself a recovery copy.
pub(super) enum Previous {
    Original(Option<String>),
    Saved(String),
    Absent,
    Confirmed(String),
}

impl Previous {
    pub(super) fn read(user: &User<'_>) -> io::Result<Self> {
        let Some(record) = user.ops.read(&backup(user))? else {
            return Ok(Self::Original(user.ops.read(&file(user, CURRENT))?));
        };
        Ok(if record == ABSENT {
            Self::Absent
        } else if let Some(body) = record.strip_prefix(CONFIRMED) {
            Self::Confirmed(body.to_owned())
        } else {
            Self::Saved(record)
        })
    }

    pub(super) fn confirmed(&self) -> bool {
        matches!(self, Self::Confirmed(_))
    }

    pub(super) fn unit(&self) -> Option<&str> {
        match self {
            Self::Original(body) => body.as_deref(),
            Self::Absent => None,
            Self::Saved(body) | Self::Confirmed(body) => Some(body),
        }
    }
}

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

fn restore(
    user: &User<'_>,
    previous: Option<&str>,
    name: &str,
    legacy: bool,
    action: &Daemon,
) -> io::Result<()> {
    // Never start a fallback while the candidate might still be draining.
    let stopped = park(user, legacy);
    let path = file(user, CURRENT);
    if let Some(body) = previous {
        user.ops.write(&path, body, Mode::Private)?;
    }
    stopped?;
    if previous.is_none() {
        user.ops.remove(&path)?;
        user.ops.sync_parent(&path)?;
    }
    manage(user, name, action)?;
    if service_pid(&manage(user, name, &Daemon::Status)?).is_none() {
        return Err(io::Error::other("No service PID reported"));
    }
    // While the retired file exists the record is also our choice of service.
    if !(legacy && name == CURRENT) {
        user.ops.remove(&backup(user))?;
    }
    Ok(())
}

pub(super) fn replace(
    user: &User<'_>,
    before: Previous,
    legacy: bool,
    body: &str,
    action: &Daemon,
) -> io::Result<bool> {
    let path = file(user, CURRENT);
    let copy = backup(user);
    let previous = before.unit();
    let replacing = legacy || previous.is_some();
    if replacing && matches!(before, Previous::Original(_)) {
        user.ops
            .write(&copy, previous.unwrap_or(ABSENT), Mode::Private)?;
        user.ops.sync_parent(&copy)?;
    }
    user.ops.write(&path, body, Mode::Private)?;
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
        if replacing {
            // Commit both the service name and the exact verified bytes in one
            // atomic replacement. No cleanup may precede this write.
            user.ops
                .write(&copy, &format!("{CONFIRMED}{body}"), Mode::Private)?;
        }
        Ok(answers)
    };
    let answers = start().map_err(|error| {
        let name = if legacy && !before.confirmed() { "magpie" } else { CURRENT };
        let reason = format!("New service file written but moepie was not started or verified: {error}.");
        if !replacing {
            return io::Error::other(format!("{reason} Check moepie daemon status and retry moepie daemon install."));
        }
        match restore(user, previous, name, legacy, action) {
            Ok(()) => io::Error::other(format!("{reason} Restored {name}.")),
            Err(e) => io::Error::other(format!("{reason} The previous {name} service may be stopped. Recovery failed: {e}. Check moepie daemon status. Once both services have stopped and released the directory, run: {}",recovery(user,name))),
        }
    })?;
    // A cleanup failure must leave the verified replacement running. Retrying
    // install repeats the handover with both names stopped before any start.
    let finish = || -> io::Result<()> {
        if replacing {
            user.ops.sync_parent(&copy)?;
        }
        user.ops.remove(&user.root.join("daemon-removed"))?;
        if legacy {
            user.ops.remove(&file(user, "magpie"))?;
            // Persist retirement before dropping the only evidence that
            // magpie must no longer be restored after a power loss.
            user.ops.sync_parent(&copy)?;
            if user.os == Os::Linux {
                systemctl(user, &["daemon-reload"])?;
            }
        }
        if replacing {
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
