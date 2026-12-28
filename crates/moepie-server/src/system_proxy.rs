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

#[cfg(windows)]
#[path = "system_proxy_windows.rs"]
mod internet_options;
#[cfg(windows)]
use internet_options::{manual_settings, registry_value};
#[cfg(target_os = "macos")]
#[path = "system_proxy_scutil.rs"]
mod network_settings;
#[cfg(target_os = "macos")]
use network_settings::scutil;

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
    manual_settings(
        enabled,
        key.get_string("ProxyServer").map_err(|e| e.code().0 as u32),
        key.get_string("ProxyOverride")
            .map_err(|e| e.code().0 as u32),
    )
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
                // A port probe can cross read_at. Finish that read under the
                // original shared wait budget before going back to sleep.
                while updates.borrow().due() {
                    updates.send_modify(|s| {
                        s.started.get_or_insert_with(Instant::now);
                    });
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
                            if !s.due() {
                                s.started = None;
                            }
                        });
                    };
                    tokio::select! {
                        () = updates.closed() => return,
                        () = refresh => (),
                    }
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

    fn status(&self) -> watch::Ref<'_, State> {
        let state = self.status.borrow();
        if state.due() {
            let _ = self.wake.try_send(());
        }
        state
    }

    /// The host applies these exceptions to the actual URL a plugin fetches.
    pub(super) fn plugin_source(&self) -> (String, Vec<String>) {
        let state = self.status();
        if state.down {
            return Default::default();
        }
        (state.setting.address.clone(), state.setting.bypass.clone())
    }

    pub(super) fn current(
        &self,
        name: &str,
    ) -> Result<Option<Url>, moepie_core::catalog::FetchError> {
        let state = self.status();
        let p = &state.setting;
        if state.down || p.address.is_empty() || bypassed(name, &p.bypass) {
            return Ok(None);
        }
        super::proxy_url(&p.address).map(Some)
    }
}
