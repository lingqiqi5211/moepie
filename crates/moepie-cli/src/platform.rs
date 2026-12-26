//! Host facts are read separately from user-controlled gateway variables.
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Facts {
    pub hostname: String,
    pub memory: usize,
}

fn field(bytes: &str, key: &str) -> Option<usize> {
    bytes.lines().find_map(|line| {
        line.strip_prefix(key)?
            .split_whitespace()
            .next()?
            .parse::<usize>()
            .ok()?
            .checked_mul(1024)
    })
}

fn limit(path: PathBuf) -> Option<usize> {
    fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<isize>()
        .ok()
        .filter(|n| *n > 0)
        .map(|n| n as usize)
}

pub fn linux(root: &Path) -> Facts {
    let read = |file| fs::read_to_string(root.join(file)).unwrap_or_default();
    let mut memory = field(&read("proc/meminfo"), "MemTotal:").filter(|n| *n > 0);
    let mut least = |value: Option<usize>| {
        if let Some(n) = value {
            memory = Some(memory.map_or(n, |v| v.min(n)));
        }
    };
    let cgroups = root.join("sys/fs/cgroup");
    for line in read("proc/self/cgroup").lines() {
        let mut fields = line.splitn(3, ':');
        let (Some(id), Some(controllers), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let mut relative = PathBuf::new();
        for name in path.split('/') {
            match name {
                "" | "." => (),
                ".." => {
                    relative.pop();
                }
                s if !s.contains(['\\', ':']) => relative.push(s),
                _ => (),
            }
        }
        if id == "0" && controllers.is_empty() {
            for dir in relative.ancestors() {
                for name in ["memory.max", "memory.high"] {
                    least(limit(cgroups.join(dir).join(name)));
                }
            }
        } else if controllers.split(',').any(|name| name == "memory") {
            let dir = cgroups.join("memory");
            least(
                limit(dir.join(relative).join("memory.limit_in_bytes"))
                    .or_else(|| limit(dir.join("memory.limit_in_bytes"))),
            );
        }
    }
    Facts {
        hostname: read("proc/sys/kernel/hostname"),
        memory: memory.unwrap_or(0),
    }
}

#[cfg(any(windows, target_os = "macos"))]
use moepie_core::proc::Command as Tool;

#[cfg(any(windows, target_os = "macos"))]
fn query(command: Tool) -> String {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .and_then(|rt| {
            rt.block_on(command.output(std::time::Duration::from_secs(5)))
                .ok()
        })
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

#[cfg(windows)]
pub fn powershell(system: &Path, script: &str) -> Tool {
    Tool::new(system.join("System32/WindowsPowerShell/v1.0/powershell.exe")).args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ])
}

#[cfg(unix)]
pub fn gateway_file_limit() -> std::io::Result<impl Drop> {
    crate::signals::inherited();
    #[cfg(target_os = "macos")]
    let cap = Some(
        query(Tool::new("/usr/sbin/sysctl").args(["-n", "kern.maxfilesperproc"]))
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| std::io::Error::other("cannot read kern.maxfilesperproc"))?,
    );
    #[cfg(not(target_os = "macos"))]
    let cap = None;
    moepie_server::serve::raise_file_limit(cap)
}

pub fn system() -> Facts {
    #[cfg(windows)]
    let text = system_root().map(|root| query(powershell(&root, "[Environment]::MachineName; Add-Type -AssemblyName Microsoft.VisualBasic; (New-Object Microsoft.VisualBasic.Devices.ComputerInfo).TotalPhysicalMemory"))).unwrap_or_default();
    #[cfg(target_os = "macos")]
    let text = query(Tool::new("/usr/sbin/sysctl").args(["-n", "kern.hostname", "hw.memsize"]));
    #[cfg(any(windows, target_os = "macos"))]
    {
        let mut values = text.lines();
        Facts {
            hostname: values.next().unwrap_or_default().into(),
            memory: values
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or_default(),
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    linux(Path::new("/"))
}

#[cfg(windows)]
pub fn system_root() -> std::io::Result<PathBuf> {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| std::io::Error::other("missing SystemRoot"))
}

pub fn rss(pid: u32) -> Option<usize> {
    #[cfg(windows)]
    return query(
        powershell(
            &system_root().ok()?,
            "(Get-Process -Id ([int]$env:M_QUERY_PID)).WorkingSet64",
        )
        .env("M_QUERY_PID", pid.to_string()),
    )
    .trim()
    .parse()
    .ok();
    #[cfg(target_os = "macos")]
    return query(Tool::new("/bin/ps").args(["-o", "rss=", "-p", &pid.to_string()]))
        .trim()
        .parse::<usize>()
        .ok()?
        .checked_mul(1024);
    #[cfg(not(any(windows, target_os = "macos")))]
    field(
        &fs::read_to_string(format!("/proc/{pid}/status")).ok()?,
        "VmRSS:",
    )
}
