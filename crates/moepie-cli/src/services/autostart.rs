use super::{Mode, Os, Registry, User, xml};
use crate::args::Switch;
use std::{io, path::PathBuf};

/// Restore `tray` here once a desktop application is shipped.
pub const START: &str = "serve";
const CURRENT: &str = "moepie";
const OLD: &str = "magpie";

fn entry(user: &User<'_>, name: &str) -> PathBuf {
    match user.os {
        Os::Android => user.paths.home.join(".termux/boot").join(name),
        Os::Mac => user
            .paths
            .home
            .join(format!("Library/LaunchAgents/com.yetone.{name}.plist")),
        Os::Linux => user.paths.config.join(format!("autostart/{name}.desktop")),
        Os::Windows => unreachable!("Run uses the registry"),
    }
}

fn plist_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.split_once(&format!("<key>{key}</key>"))?
        .1
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")
        .map(|v| v.0)
}

fn associated(user: &User<'_>, exe: &str) -> Option<String> {
    let dir = std::path::Path::new(exe).parent()?;
    if !dir.ends_with("MacOS") {
        return None;
    }
    let info = user.ops.read(&dir.parent()?.join("Info.plist")).ok()??;
    let id = plist_value(&info, "CFBundleIdentifier")?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    Some(format!(
        "<key>AssociatedBundleIdentifiers</key><array><string>{id}</string></array>\n"
    ))
}

fn existing(user: &User<'_>, name: &str) -> io::Result<Option<String>> {
    if user.os == Os::Windows {
        let cmd = user.ops.registry(name, Registry::Read)?;
        return Ok((!cmd.is_empty()).then_some(cmd));
    }
    let path = entry(user, name);
    let Some(text) = user.ops.read(&path)? else {
        return Ok(None);
    };
    let command = match user.os {
        Os::Linux if text.lines().any(|line| line == "Type=Application") => {
            text.lines().find_map(|line| line.strip_prefix("Exec="))
        }
        Os::Mac if plist_value(&text, "Label") == Some(format!("com.yetone.{name}").as_str()) => {
            let args = text
                .split_once("<key>ProgramArguments</key>")
                .and_then(|(_, s)| s.trim_start().strip_prefix("<array>"))
                .and_then(|s| s.split_once("</array>"))
                .map(|(a, _)| a);
            return Ok(args.and_then(|s| {
                let mut words = s
                    .trim()
                    .split("<string>")
                    .skip(1)
                    .filter_map(|v| v.split_once("</string>").map(|(v, _)| v));
                let exe = words.next().filter(|v| !v.trim().is_empty())?;
                let arg = words.next().filter(|v| matches!(*v, "tray" | START))?;
                Some(format!("{exe} {arg}"))
            }));
        }
        Os::Android if user.ops.executable(&path)? => {
            text.lines().find(|line| line.starts_with("exec "))
        }
        _ => None,
    };
    Ok(command.filter(|s| !s.trim().is_empty()).map(str::to_owned))
}

pub fn enabled(user: &User<'_>) -> io::Result<bool> {
    Ok(existing(user, CURRENT)?.is_some() || existing(user, OLD)?.is_some())
}

fn enable(user: &User<'_>) -> io::Result<()> {
    let exe = &user.startup_program()?;
    let (body, mode) = match user.os {
        Os::Windows => {
            let command = format!("\"{exe}\" --background {START}");
            return user
                .ops
                .registry(CURRENT, Registry::Set(&command))
                .map(drop);
        }
        Os::Linux => {
            let q = exe
                .replace('\\', r"\\")
                .replace('"', "\\\"")
                .replace('`', "\\`")
                .replace('$', "\\$")
                .replace('%', "%%");
            (
                format!(
                    "[Desktop Entry]\nType=Application\nName=moepie\nExec=\"{q}\" {START}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
                ),
                Mode::Private,
            )
        }
        Os::Android => {
            let q = exe.replace('\'', "'\"'\"'");
            (
                format!("#!/system/bin/sh\nexec '{q}' {START} </dev/null >/dev/null 2>&1 &\n"),
                Mode::Executable,
            )
        }
        Os::Mac => (
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>com.yetone.moepie</string>\n<key>ProgramArguments</key><array><string>{}</string><string>{START}</string></array>\n<key>RunAtLoad</key><true/><key>LimitLoadToSessionType</key><string>Aqua</string>\n<key>ProcessType</key><string>Background</string>\n<key>AbandonProcessGroup</key><true/>\n{}</dict></plist>\n",
                xml(exe),
                associated(user, exe).unwrap_or_default()
            ),
            Mode::Private,
        ),
    };
    user.ops.write(&entry(user, CURRENT), &body, mode)
}

fn remove(user: &User<'_>, name: &str) -> io::Result<()> {
    if user.os == Os::Windows {
        user.ops.registry(name, Registry::Remove).map(drop)
    } else {
        user.ops.remove(&entry(user, name))
    }
}

pub fn run(user: &User<'_>, action: Option<Switch>) -> io::Result<String> {
    user.validate()?;
    let prior = if action.is_some() && user.os == Os::Windows {
        let cmd = user.ops.registry(OLD, Registry::ReadStored)?;
        (!cmd.is_empty()).then_some(cmd)
    } else {
        existing(user, OLD)?
    };
    let mut out = String::new();
    if let Some(switch) = action {
        match switch {
            Switch::On => {
                out.push_str(&user.login_notice(None)?);
                enable(user)?;
            }
            Switch::Off => remove(user, CURRENT)?,
        }
        remove(user, OLD).map_err(|_| {
            io::Error::other(
                "Failed to remove the old magpie startup entry. Check both startup entries.",
            )
        })?;
        if let Some(cmd) = prior.as_ref() {
            out.push_str(&format!(
                "Removed old startup command: {}\n",
                cmd.escape_debug()
            ));
        }
    }
    let new = existing(user, CURRENT)?;
    if new.is_none()
        && action.is_none()
        && prior
            .as_ref()
            .is_some_and(|cmd| cmd.trim_end().ends_with(" tray"))
    {
        out.push_str("Old magpie startup entry. This build has no tray. Run moepie autostart on to update it.\n");
    } else if new.is_some() || (action.is_none() && prior.is_some()) {
        out.push_str(if user.os == Os::Android {
            "Gateway starts in the background at boot (requires Termux:Boot). No tray icon.\n"
        } else {
            "Gateway starts in the background at login. No tray icon.\n"
        });
    } else {
        out.push_str("Gateway autostart is off.\n");
    }
    Ok(out)
}
