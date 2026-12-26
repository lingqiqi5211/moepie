//! A replacement commits when the PID check passes and its recovery copy is durable.
use super::*;

// launchd scans the entire directory. No recovery record may parse as a plist.
const SAVED: &str = "\0saved\n";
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
    pub(super) fn read(user: &User<'_>, legacy: bool) -> io::Result<Self> {
        let original = || user.ops.read(&file(user, CURRENT)).map(Self::Original);
        let Some(record) = user.ops.read(&backup(user))? else {
            return original();
        };
        if record == ABSENT {
            // An interrupted first switch has no fallback once magpie is gone.
            return if legacy { Ok(Self::Absent) } else { original() };
        }
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Invalid service backup. Inspect {} before retrying installation.",
                    backup(user).display()
                ),
            )
        };
        let end = record.find('\n').ok_or_else(invalid)? + 1;
        let (tag, body) = record.split_at(end);
        if body.is_empty() || body.contains('\0') {
            return Err(invalid());
        }
        match tag {
            SAVED => Ok(Self::Saved(body.to_owned())),
            CONFIRMED => Ok(Self::Confirmed(body.to_owned())),
            _ => Err(invalid()),
        }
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
    if name == CURRENT {
        let body = previous.ok_or_else(|| io::Error::other("Missing moepie recovery unit"))?;
        user.ops.write(&path, body, Mode::Private)?;
        stopped?;
    } else {
        // A plist in LaunchAgents is itself a login item. Only the tagged
        // copy may retain moepie's settings while magpie is the fallback.
        stopped.and_then(|()| user.ops.remove(&path)).map_err(|e| {
            io::Error::other(format!(
                "{e}. An unfinished moepie service file remains at {}. Retry moepie daemon install. For manual recovery, stop and disable moepie before removing that file and starting magpie",
                path.display()
            ))
        })?;
        user.ops.sync_parent(&path)?;
    }
    manage(user, name, action)?;
    if service_pid(&manage(user, name, &Daemon::Status)?).is_none() {
        return Err(io::Error::other("No service PID reported"));
    }
    // With both names present, retain either the original TLS settings or
    // the last confirmed moepie unit until a successful handover.
    if !legacy || previous.is_none() {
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
        let record = previous.map_or_else(|| ABSENT.to_owned(), |unit| format!("{SAVED}{unit}"));
        user.ops.write(&copy, &record, Mode::Private)?;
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
            Ok(()) if legacy && name == CURRENT => io::Error::other(format!(
                "{reason} Restored moepie. The old magpie service file remains. Retry moepie daemon install to remove it."
            )),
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
        user.ops.remove(&copy)
    };
    finish().map_err(|e| {
        io::Error::other(format!(
            "Service installed. Cleanup failed: {e}. Retry moepie daemon install."
        ))
    })?;
    Ok(answers)
}
