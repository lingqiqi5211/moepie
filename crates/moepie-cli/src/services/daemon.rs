//! systemd --user and launchd, with one explicit argument per command word.
use super::{Mode, Os, User, autostart, xml};
use crate::args::{Daemon, Install};
use moepie_server::tls::Files;
use std::{collections::BTreeMap, io, path::PathBuf, time::Duration};

const CURRENT: &str = "moepie";
const NAMES: [&str; 2] = [CURRENT, "magpie"];
const CARRY: &str = "PATH HTTP_PROXY HTTPS_PROXY ALL_PROXY NO_PROXY http_proxy https_proxy all_proxy no_proxy XDG_CONFIG_HOME XDG_CACHE_HOME XDG_STATE_HOME XDG_DATA_HOME MAGPIE_ADDR MAGPIE_ALLOW_IPS MAGPIE_PUBLIC_URL MAGPIE_TRUST_PROXY MAGPIE_BUN MAGPIE_WEB_URL MAGPIE_TLS_CERT MAGPIE_TLS_KEY";

type Vars = BTreeMap<String, String>;
pub fn environment(get: impl Fn(&str) -> io::Result<String>) -> io::Result<Vars> {
    let mut env = Vars::new();
    for key in CARRY.split_whitespace() {
        let value = get(key)?;
        if !value.is_empty() {
            env.insert(key.to_owned(), value);
        }
    }
    Ok(env)
}

pub fn file(user: &User<'_>, name: &str) -> PathBuf {
    if user.os == Os::Mac {
        user.paths.home.join(format!(
            "Library/LaunchAgents/com.yetone.{name}.serve.plist"
        ))
    } else {
        user.paths
            .config
            .join(format!("systemd/user/{name}.service"))
    }
}
pub fn logs(user: &User<'_>, name: &str) -> String {
    if user.os == Os::Mac {
        user.paths
            .home
            .join("Library/Logs/moepie/serve.log")
            .display()
            .to_string()
    } else {
        format!("journalctl --user -u {name} -f")
    }
}
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
}
fn unit(exe: &str, env: &Vars) -> String {
    let exe = quote(exe).replace('$', "$$");
    let mut body = format!(
        "[Unit]\nDescription=moepie gateway\nWants=network-online.target\nAfter=network-online.target\n\n[Service]\nType=simple\nExecStart=\"{exe}\" serve\nRestart=on-failure\nSuccessExitStatus=129 130 143\nRestartSec=5\n"
    );
    for (name, value) in env {
        body.push_str(&format!("Environment=\"{name}={}\"\n", quote(value)));
    }
    body.push_str("\n[Install]\nWantedBy=default.target\n");
    body
}
fn plist(exe: &str, env: &Vars, log: &str) -> String {
    let exe = xml(exe);
    let log = xml(log);
    let mut body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>com.yetone.moepie.serve</string>\n<key>ProgramArguments</key><array><string>{exe}</string><string>serve</string></array>\n<key>RunAtLoad</key><true/>\n<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n<key>ThrottleInterval</key><integer>5</integer>\n<key>ProcessType</key><string>Background</string>\n<key>StandardOutPath</key><string>{log}</string>\n<key>StandardErrorPath</key><string>{log}</string>\n<key>EnvironmentVariables</key><dict>\n"
    );
    for (name, value) in env {
        body.push_str(&format!(
            "<key>{name}</key><string>{}</string>\n",
            xml(value)
        ));
    }
    body.push_str("</dict></dict></plist>\n");
    body
}

fn previous(text: &str, name: &str) -> io::Result<Option<String>> {
    for line in text.lines().map(str::trim) {
        if let Some(tail) = line.strip_prefix(&format!("Environment=\"{name}=")) {
            let value = tail
                .strip_suffix('"')
                .ok_or_else(|| io::Error::other("malformed unit"))?;
            return Ok(Some(
                value
                    .replace("%%", "%")
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\"),
            ));
        }
        if let Some(tail) = line.strip_prefix(&format!("<key>{name}</key><string>")) {
            let value = tail
                .split_once("</string>")
                .ok_or_else(|| io::Error::other("malformed plist"))?
                .0;
            return Ok(Some(
                value
                    .replace("&quot;", "\"")
                    .replace("&#34;", "\"")
                    .replace("&apos;", "'")
                    .replace("&#39;", "'")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&"),
            ));
        }
    }
    Ok(None)
}

fn options(user: &User<'_>, opts: Install, mut env: Vars, units: [&str; 2]) -> io::Result<Vars> {
    let cert = "MAGPIE_TLS_CERT";
    let key = "MAGPIE_TLS_KEY";
    env.retain(|k, _| CARRY.split_whitespace().any(|s| s == k));
    moepie_server::listen::Place::new(env.get("MAGPIE_ADDR").map_or("", String::as_str), None)?;
    if !opts.no_web && units.iter().any(|text| text.contains("--web=")) {
        return Err(io::Error::other(
            "Web pages are unavailable. Pass --no-web to remove the existing page.",
        ));
    }
    if opts.no_tls {
        env.remove(cert);
        env.remove(key);
    } else {
        if let Some(v) = opts.tls.tls_cert {
            env.insert(cert.into(), v);
        }
        if let Some(v) = opts.tls.tls_key {
            env.insert(key.into(), v);
        }
        // An explicit setting or the current unit wins. Never mix TLS pairs.
        for before in units {
            if env.contains_key(cert) || env.contains_key(key) {
                break;
            }
            for name in [cert, key] {
                if let Some(v) = previous(before, name)? {
                    env.insert(name.into(), v);
                }
            }
        }
        let value = |k: &str| env.get(k).map_or("", String::as_str);
        if let Some(files) = Files::given(value(cert), value(key)).map_err(io::Error::other)? {
            user.ops.validate_tls(files)?;
            for name in [cert, key] {
                let path = std::path::absolute(env[name].trim())?;
                env.insert(
                    name.into(),
                    path.into_os_string()
                        .into_string()
                        .map_err(|_| io::Error::other("invalid TLS path"))?,
                );
            }
        }
    }
    if env.values().any(|v| v.contains(['\n', '\r', '\0'])) {
        return Err(io::Error::other("invalid service environment"));
    }
    Ok(env)
}

fn systemctl(user: &User<'_>, args: &[&str]) -> io::Result<String> {
    user.ops
        .command("systemctl", &[&["--user"][..], args].concat())?
        .require()
}
fn reachable(user: &User<'_>) -> io::Result<()> {
    let state = user
        .ops
        .command("systemctl", &["--user", "is-system-running"])?;
    if state.success || matches!(state.text.trim(), "degraded" | "starting" | "initializing") {
        Ok(())
    } else {
        Err(io::Error::other(
            "Cannot reach systemd --user. Log in directly and check XDG_RUNTIME_DIR.",
        ))
    }
}
fn systemd(user: &User<'_>, name: &str, action: &Daemon) -> io::Result<String> {
    let unit = format!("{name}.service");
    let call = |op| systemctl(user, &[op, &unit]);
    match action {
        Daemon::Start => call("start"),
        Daemon::Stop => call("stop"),
        Daemon::Restart => call("restart"),
        Daemon::Install(_) => {
            systemctl(user, &["daemon-reload"])?;
            call("enable")?;
            call("restart")
        }
        Daemon::Uninstall => {
            reachable(user)?;
            systemctl(user, &["disable", "--now", &unit])?;
            user.ops.remove(&file(user, name))?;
            systemctl(user, &["daemon-reload"])
        }
        Daemon::Status => {
            let mut text = systemctl(
                user,
                &[
                    "show",
                    &unit,
                    "--property=ActiveState,SubState,MainPID,UnitFileState,ExecMainStatus",
                ],
            )?;
            if let Ok(out) = user
                .ops
                .command("loginctl", &["show-user", "--property=Linger", "--value"])
                && out.success
                && out.text.trim() == "no"
            {
                text.push_str(
                    "\nStarts at login. For startup at boot run loginctl enable-linger.\n",
                );
            }
            Ok(text)
        }
        Daemon::Web { .. } => unreachable!(),
    }
}

// launchctl reports ESRCH or the launchd-specific service-not-found code.
// A denied query cannot establish that another writer is gone.
fn loaded(reply: super::Reply) -> io::Result<Option<String>> {
    if matches!(reply.code, Some(3 | 113)) {
        return Ok(None);
    }
    reply.require().map(Some)
}

fn wait_for_bootout(user: &User<'_>, label: &str) -> io::Result<()> {
    // Versions before 0.1.4 have no run-* lease. Confirm their departure
    // through the service manager even if the directory is already idle.
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if loaded(
            user.ops
                .timed_command("launchctl", &["print", label], left)?,
        )?
        .is_none()
        {
            return Ok(());
        }
        std::thread::sleep(
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(Duration::from_millis(100)),
        );
    }
}

fn launchd(user: &User<'_>, name: &str, action: &Daemon) -> io::Result<String> {
    let uid = user
        .ops
        .command("id", &["-u"])?
        .require()?
        .trim()
        .parse::<u32>()
        .map_err(io::Error::other)?;
    let domain = format!("gui/{uid}");
    let label = format!("{domain}/com.yetone.{name}.serve");
    let file = file(user, name);
    let path = file
        .to_str()
        .ok_or_else(|| io::Error::other("invalid service path"))?;
    let print = loaded(user.ops.command("launchctl", &["print", &label])?)?;
    let call = |args: &[&str]| user.ops.command("launchctl", args)?.require();
    if matches!(action, Daemon::Status) {
        let Some(text) = print else {
            return Ok("not loaded\n".into());
        };
        // launchctl print includes environment secrets. Report only these fields.
        let mut out = String::new();
        for line in text.lines().map(str::trim) {
            if matches!(
                line.split_once(" = "),
                Some(("state" | "pid" | "last exit code", _))
            ) {
                out.push_str(line);
                out.push('\n');
            }
        }
        return Ok(out);
    }
    if print.is_some() {
        match action {
            Daemon::Start => return call(&["kickstart", &label]),
            Daemon::Restart => return call(&["kickstart", "-k", &label]),
            _ => {
                call(&["bootout", &label])?;
                wait_for_bootout(user, &label)?;
            }
        }
    }
    match action {
        Daemon::Stop => Ok(String::new()),
        Daemon::Uninstall => user.ops.remove(&file).map(|_| String::new()),
        _ => call(&["bootstrap", &domain, path]),
    }
}

fn manage(user: &User<'_>, name: &str, action: &Daemon) -> io::Result<String> {
    if user.os == Os::Mac {
        launchd(user, name, action)
    } else {
        systemd(user, name, action)
    }
}

fn service_pid(status: &str) -> Option<u32> {
    status.lines().find_map(|line| {
        line.strip_prefix("MainPID=")
            .or_else(|| line.strip_prefix("pid = "))?
            .parse()
            .ok()
            .filter(|pid| *pid != 0)
    })
}

fn retire(user: &User<'_>) -> io::Result<()> {
    if user.os == Os::Mac {
        // bootout returns before the process finishes draining. Both names may
        // be loaded after an interrupted reinstall. Keep the plist until the
        // previous writer is gone and the directory gate is held.
        for name in NAMES {
            launchd(user, name, &Daemon::Stop)?;
        }
        let folders = [user.root.to_owned()];
        let _guard = user
            .ops
            .exclusive(user.root, &folders, Duration::from_secs(45))?;
        user.ops.remove(&file(user, "magpie"))
    } else {
        systemd(user, "magpie", &Daemon::Uninstall).map(drop)
    }
}

fn install(user: &User<'_>, opts: Install, env: Vars) -> io::Result<()> {
    let exe = &user.startup_program()?;
    let path = file(user, CURRENT);
    let before = user.ops.read(&path)?.unwrap_or_default();
    let old = user.ops.read(&file(user, "magpie"))?;
    let env = options(
        user,
        opts,
        env,
        [&before, old.as_deref().unwrap_or_default()],
    )?;
    if autostart::enabled(user)? {
        return Err(io::Error::other(
            "Run moepie autostart off before installing a service.",
        ));
    }
    let body = if user.os == Os::Mac {
        user.ops
            .directory(&user.paths.home.join("Library/Logs/moepie"))?;
        plist(exe, &env, &logs(user, CURRENT))
    } else {
        reachable(user)?;
        unit(exe, &env)
    };
    user.ops.write(&path, &body, Mode::Private)?;
    if old.is_some() || user.os == Os::Mac {
        retire(user).map_err(|e| io::Error::other(format!(
            "New service file written but moepie was not started. Could not confirm that moepie and magpie stopped and released the directory: {e}. Check moepie daemon status, then retry moepie daemon install."
        )))?;
    }
    Ok(())
}

pub(super) fn running(user: &User<'_>) -> io::Result<Vec<(&'static str, u32)>> {
    let mut active = Vec::new();
    if matches!(user.os, Os::Linux | Os::Mac) {
        for name in NAMES {
            if user.ops.read(&file(user, name))?.is_some()
                && let Some(pid) = service_pid(&manage(user, name, &Daemon::Status)?)
            {
                active.push((name, pid));
            }
        }
    }
    Ok(active)
}

pub(super) fn remove_all(user: &User<'_>) -> io::Result<()> {
    if matches!(user.os, Os::Linux | Os::Mac) {
        for name in NAMES {
            if user.ops.read(&file(user, name))?.is_some() {
                manage(user, name, &Daemon::Uninstall)?;
            }
        }
    }
    Ok(())
}

pub fn run(user: &User<'_>, action: Daemon, env: Vars) -> io::Result<String> {
    user.validate()?;
    if !matches!(user.os, Os::Linux | Os::Mac) {
        return Err(io::Error::other(
            "User services require systemd or launchd. Use moepie autostart instead.",
        ));
    }
    if matches!(action, Daemon::Web { .. }) {
        return Err(io::Error::other(
            "The web page is not available in this build.",
        ));
    }
    let mut result = String::new();
    if let Daemon::Install(ref opts) = action {
        if opts.web || opts.page.addr.is_some() || opts.page.lan {
            return Err(io::Error::other(
                "The web page is not available in this build.",
            ));
        }
        result.push_str(&user.login_notice(env.get("XDG_CONFIG_HOME").map(String::as_str))?);
        install(user, opts.clone(), env)?;
    }
    let mut owners = Vec::new();
    let both = matches!(action, Daemon::Status | Daemon::Stop | Daemon::Uninstall);
    for name in NAMES {
        if !both && name != CURRENT {
            continue;
        }
        let path = file(user, name);
        if user.ops.read(&path)?.is_none() {
            continue;
        }
        let info = manage(user, name, &action)?;
        result.push_str(&format!("{}\n", path.display()));
        if matches!(action, Daemon::Status) {
            owners.extend(service_pid(&info));
            result.push_str(&format!("{}\nLogs: {}\n", info.trim(), logs(user, name)));
        }
    }
    let mark = user.root.join("daemon-removed");
    match action {
        Daemon::Uninstall => {
            user.ops.write(&mark, "", Mode::Private)?;
            result.push_str("Service removed.\n");
        }
        Daemon::Status => {
            if result.is_empty() {
                return Ok("Service is not installed. Run moepie daemon install.\n".into());
            }
        }
        _ if result.is_empty() => {
            return Err(io::Error::other(
                "Service is not installed. Run moepie daemon install.",
            ));
        }
        Daemon::Install(_) => {
            user.ops.remove(&mark)?;
            result.push_str("Service installed.\n");
        }
        Daemon::Start => result.push_str("Service started.\n"),
        Daemon::Restart => result.push_str("Service restarted.\n"),
        Daemon::Stop => result.push_str("Service stopped.\n"),
        Daemon::Web { .. } => {
            return Err(io::Error::other(
                "The web page is not available in this build.",
            ));
        }
    }
    if !matches!(action, Daemon::Stop | Daemon::Uninstall) {
        let wait = if matches!(action, Daemon::Status) {
            Duration::ZERO
        } else {
            Duration::from_secs(5)
        };
        let answers = user
            .ops
            .gateway(user.root, wait)
            .ok()
            .flatten()
            .is_some_and(|pid| {
                if matches!(action, Daemon::Status) {
                    return owners.contains(&pid);
                }
                manage(user, CURRENT, &Daemon::Status)
                    .ok()
                    .and_then(|s| service_pid(&s))
                    == Some(pid)
            });
        result.push_str(if answers {
            "Gateway answers.\n"
        } else {
            "Gateway has not answered. Check service logs.\n"
        });
    }
    Ok(result)
}
