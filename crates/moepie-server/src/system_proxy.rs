//! One cached system setting per automatic connection pool. The reader runs
//! independently of requests. A bounded channel coalesces concurrent misses.
use super::{Url, parse_proxy};
use std::time::Duration;
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, timeout, timeout_at},
};

#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/live_outbound/system.rs"]
mod tests;

const SET: Duration = Duration::from_secs(15);
const EMPTY: Duration = Duration::from_secs(2);
const WAIT: Duration = Duration::from_secs(2);
const READ: Duration = Duration::from_secs(10);
const PROBE: Duration = Duration::from_millis(300);

// Both the address and exception list can contain private data. Never Debug.
#[derive(Default)]
struct Setting {
    address: String,
    bypass: Vec<String>,
}

pub(super) fn bypassed(name: &str, list: &[String]) -> bool {
    list.iter().any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        if entry == "<local>" {
            return !name.contains('.');
        }
        if entry.starts_with("*.") || entry.starts_with('.') {
            let suffix = entry.strip_prefix('*').unwrap_or(&entry);
            return name.ends_with(suffix) || name == &suffix[1..];
        }
        name == entry
    })
}

#[cfg(any(test, windows))]
fn windows(enabled: u64, server: &str, exceptions: &str) -> Setting {
    let server = server.trim();
    if enabled == 0 || server.is_empty() {
        return Setting::default();
    }
    let mut address = server;
    let mut scheme = "http";
    if server.contains('=') {
        let mut entries = [""; 3];
        for (name, value) in server.split(';').filter_map(|s| s.split_once('=')) {
            let index = match name.trim().to_ascii_lowercase().as_str() {
                "https" => 0,
                "http" => 1,
                "socks" => 2,
                _ => continue,
            };
            entries[index] = value.trim();
        }
        let Some(index) = entries.iter().position(|s| !s.is_empty()) else {
            return Setting::default();
        };
        address = entries[index];
        if index == 2 {
            scheme = "socks5";
        }
    }
    Setting {
        address: if address.contains("://") {
            address.to_owned()
        } else {
            format!("{scheme}://{address}")
        },
        bypass: exceptions.split(';').map(str::to_owned).collect(),
    }
}

#[cfg(any(test, target_os = "macos"))]
fn scutil(output: &str) -> Setting {
    let mut fields = std::collections::HashMap::new();
    let mut bypass = Vec::new();
    let mut in_list = false;
    for line in output.lines().map(str::trim) {
        if line == "}" {
            in_list = false;
        } else if let Some((key, value)) = line.split_once(" : ") {
            if in_list {
                bypass.push(value.to_owned());
            } else if key == "ExceptionsList" {
                in_list = true;
            } else {
                fields.insert(key, value);
            }
        }
    }
    let field = |key: &str| fields.get(key).copied().unwrap_or_default();
    for (key, scheme) in [("HTTPS", "http"), ("HTTP", "http"), ("SOCKS", "socks5")] {
        let host = field(&format!("{key}Proxy"));
        if field(&format!("{key}Enable")) != "1" || host.is_empty() {
            continue;
        }
        let port = field(&format!("{key}Port"));
        let authority = if port.is_empty() {
            host.to_owned()
        } else if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        return Setting {
            address: format!("{scheme}://{authority}"),
            bypass,
        };
    }
    Setting::default()
}

#[cfg(any(windows, test))]
fn registry_value<T: Default>(result: Result<T, u32>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND).
        Err(0x8007_0002 | 0x8007_0003) => Some(T::default()),
        // Permission, data type, decoding and other IO errors keep the cache.
        Err(_) => None,
    }
}

#[cfg(windows)]
fn registry() -> Option<Setting> {
    const KEY_QUERY_VALUE: u32 = 1;
    let key = windows_registry::CURRENT_USER
        .options()
        .access(KEY_QUERY_VALUE)
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let Some(key) = registry_value(key.map(Some).map_err(|e| e.code().0 as u32))? else {
        return Some(Setting::default());
    };
    let enabled = registry_value(key.get_u64("ProxyEnable").map_err(|e| e.code().0 as u32))?;
    if enabled == 0 {
        return Some(Setting::default());
    }
    let server = registry_value(key.get_string("ProxyServer").map_err(|e| e.code().0 as u32))?;
    // As in 0.1.17 an unreadable optional override means no exceptions.
    let exceptions = key.get_string("ProxyOverride").unwrap_or_default();
    Some(windows(enabled, &server, &exceptions))
}

#[cfg(windows)]
async fn read() -> Option<Setting> {
    tokio::task::spawn_blocking(registry).await.ok().flatten()
}

#[cfg(target_os = "macos")]
async fn read() -> Option<Setting> {
    use moepie_core::proc::Command as Tool;
    let out = Tool::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output(READ)
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(scutil(std::str::from_utf8(&out.stdout).ok()?))
}

// 0.1.17 system_other.go relies exclusively on *_PROXY, including on Linux.
#[cfg(not(any(windows, target_os = "macos")))]
async fn read() -> Option<Setting> {
    Some(Setting::default())
}

fn loopback(address: &str) -> Option<(String, u16)> {
    let proxy = parse_proxy(address).ok()?;
    let name = proxy.host_str()?.trim_matches(['[', ']']);
    if name != "localhost"
        && !name.ends_with(".localhost")
        && !name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
    {
        return None;
    }
    Some((
        name.to_owned(),
        proxy.port_or_known_default().unwrap_or(1080),
    ))
}

#[derive(Default)]
struct State {
    setting: Setting,
    read_at: Option<Instant>,
    probe_at: Option<Instant>,
    failed: bool,
    down: bool,
    started: Option<Instant>,
}

impl State {
    fn due(&self) -> bool {
        self.read_at.is_none_or(|at| Instant::now() >= at)
            || self.probe_at.is_some_and(|at| Instant::now() >= at)
    }
}

pub(super) struct Monitor {
    wake: mpsc::Sender<()>,
    status: watch::Receiver<State>,
}

impl Monitor {
    pub(super) fn automatic() -> Option<Self> {
        if !cfg!(any(windows, target_os = "macos")) {
            return None;
        }
        let (monitor, task) = Self::worker(read, |addr| async move {
            tokio::net::TcpStream::connect(addr).await.is_ok()
        });
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(task);
        } else {
            // Runtime::open can also be called before the listener has a runtime.
            std::thread::Builder::new()
                .name("system-proxy".into())
                .spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        rt.block_on(task);
                    }
                })
                .ok()?;
        }
        Some(monitor)
    }

    fn worker<R, P>(
        mut read: impl FnMut() -> R,
        mut probe: impl FnMut((String, u16)) -> P,
    ) -> (Self, impl Future<Output = ()>)
    where
        R: Future<Output = Option<Setting>>,
        P: Future<Output = bool>,
    {
        let (wake, mut demand) = mpsc::channel(1);
        let (updates, status) = watch::channel(State::default());
        let run = async move {
            while demand.recv().await.is_some() {
                if !updates.borrow().due() {
                    continue;
                }
                updates.send_modify(|s| s.started = Some(Instant::now()));
                let refresh = async {
                    let due = updates
                        .borrow()
                        .read_at
                        .is_none_or(|at| Instant::now() >= at);
                    let next = if due {
                        timeout(READ, read()).await.ok().flatten()
                    } else {
                        None
                    };
                    let addr = {
                        let old = updates.borrow();
                        loopback(&next.as_ref().unwrap_or(&old.setting).address)
                    };
                    let checked = if let Some(addr) = addr {
                        Some(timeout(PROBE, probe(addr)).await.unwrap_or(false))
                    } else {
                        None
                    };
                    updates.send_modify(|s| {
                        if due {
                            s.failed = next.is_none();
                            if let Some(setting) = next {
                                s.setting = setting;
                            }
                            let keep = if s.setting.address.is_empty() {
                                EMPTY
                            } else {
                                SET
                            };
                            s.read_at = Some(Instant::now() + keep);
                        }
                        s.down = checked == Some(false);
                        s.probe_at =
                            checked.map(|up| Instant::now() + if up { SET } else { EMPTY });
                        s.started = None;
                    });
                };
                tokio::select! {
                    () = updates.closed() => break,
                    () = refresh => (),
                }
            }
        };
        (Self { wake, status }, run)
    }

    pub(super) async fn ready(&self) {
        let mut status = self.status.clone();
        let limit = {
            let state = status.borrow_and_update();
            if !state.due() {
                return;
            }
            let _ = self.wake.try_send(());
            if state.failed {
                return;
            }
            state.started.unwrap_or_else(Instant::now) + WAIT
        };
        let _ = timeout_at(limit, status.wait_for(|s| !s.due())).await;
    }

    pub(super) fn current(
        &self,
        name: &str,
    ) -> Result<Option<Url>, moepie_core::catalog::FetchError> {
        let state = self.status.borrow();
        if state.due() {
            let _ = self.wake.try_send(());
        }
        let p = &state.setting;
        if state.down || p.address.is_empty() || bypassed(name, &p.bypass) {
            return Ok(None);
        }
        parse_proxy(&p.address).map(Some)
    }
}
