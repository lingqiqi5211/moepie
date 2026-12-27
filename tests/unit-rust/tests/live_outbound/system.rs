use super::*;
#[cfg(not(windows))]
#[path = "../../../../crates/moepie-server/src/system_proxy_windows.rs"]
mod internet_options;
#[cfg(not(windows))]
use internet_options::{manual_settings, registry_value};
#[cfg(not(target_os = "macos"))]
#[path = "../../../../crates/moepie-server/src/system_proxy_scutil.rs"]
mod network_settings;
#[cfg(not(target_os = "macos"))]
use network_settings::scutil;

use crate::outbound::{Clients, Proxies};
use std::{future::ready, net::SocketAddr, sync::Arc};
use tokio::time::advance;

fn windows(enabled: u64, server: &str, exceptions: &str) -> Setting {
    manual_settings(enabled, Ok(server.into()), Ok(exceptions.into())).unwrap()
}

#[test]
fn missing_registry_settings_clear_the_cache_but_errors_keep_it() {
    assert_eq!(registry_value(Ok(1_u64)), Some(1));
    assert_eq!(registry_value::<u64>(Err(0x8007_0002)), Some(0));
    assert_eq!(
        registry_value::<String>(Err(0x8007_0003)),
        Some(String::new())
    );
    assert_eq!(registry_value::<String>(Err(0x8007_0005)), None);
    assert_eq!(registry_value::<u64>(Err(0x8007_000d)), None);
    for code in [0x8007_0005, 0x8007_000d, 0x8000_4005] {
        assert!(manual_settings(1, Ok("relay:88".into()), Err(code)).is_none());
        assert!(manual_settings(1, Err(code), Ok(String::new())).is_none());
    }
    let missing = Err(0x8007_0002);
    let no_proxy = manual_settings(1, missing.clone(), missing.clone()).unwrap();
    assert!(no_proxy.address.is_empty());
    let proxy = manual_settings(1, Ok("relay:88".into()), missing).unwrap();
    assert_eq!(proxy.address, "http://relay:88");
    assert!(!bypassed("public.test", &proxy.bypass));
}

#[cfg(windows)]
#[tokio::test]
async fn windows_read_only_internet_settings_smoke() {
    // Access may be denied. Either outcome must complete without a panic or a dial.
    assert!(matches!(
        timeout(READ, tokio::task::spawn_blocking(registry)).await,
        Ok(Ok(_))
    ));
}

#[test]
fn internet_options_manual_servers_ignore_pac_and_split_exceptions() {
    for (enabled, server, expected) in [
        (0, "unused:9", ""),
        (1, "", ""),
        (1, "   ", ""),
        (1, "  relay:81  ", "http://relay:81"),
        (1, "socks5://relay:82", "socks5://relay:82"),
        (1, "http=a:1; HTTPS = b:2 ;socks=c:3", "http://b:2"),
        (1, "http=a:1;socks=c:3;https=", "http://a:1"),
        (1, "socks=a:3;socks=c:3", "socks5://c:3"),
        (1, "http=https://relay:4", "https://relay:4"),
        (1, "ftp=other:2", ""),
    ] {
        let p = windows(enabled, server, "*.Corp; <local> ;one.test;.internal");
        assert_eq!(p.address, expected);
        if !expected.is_empty() {
            for name in [
                "git.corp",
                "corp",
                "intranet",
                "one.test",
                "a.internal",
                "internal",
            ] {
                assert!(bypassed(name, &p.bypass));
            }
            for name in [
                "evilcorp.test",
                "git.evilcorp",
                "sub.one.test",
                "other.test",
            ] {
                assert!(!bypassed(name, &p.bypass));
            }
        }
    }
    assert!(bypassed("corp.test", &["*.corp.test".into()]));
    assert!(bypassed("corp.test", &[".corp.test".into()]));
    assert!(!bypassed("any.test", &["*".into(), "*.test:443".into()]));
}

#[test]
fn scutil_uses_enabled_entries_only_and_never_fetches_pac() {
    let pac = "ProxyAutoConfigEnable : 1\nProxyAutoConfigURLString : https://pac.invalid/file\n";
    assert!(scutil(pac).address.is_empty());
    let mut text = format!(
        "{pac}ExceptionsList : <array> {{\n  0 : *.local\n  1 : a.test\n}}\nSOCKSEnable : 1\nSOCKSProxy : ::1\nSOCKSPort : 88\n"
    );
    let socks = scutil(&text);
    assert_eq!(socks.address, "socks5://[::1]:88");
    assert_eq!(socks.bypass, ["*.local", "a.test"]);
    text.push_str("HTTPEnable : 0\nHTTPProxy : off\nHTTPSEnable : 1\n");
    assert_eq!(scutil(&text).address, socks.address);
    text.push_str("HTTPEnable : 1\nHTTPProxy : fallback\n");
    assert_eq!(scutil(&text).address, "http://fallback");
    text.push_str("HTTPSProxy : main\nHTTPSPort : 89\n");
    assert_eq!(scutil(&text).address, "http://main:89");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_uses_only_environment() {
    let clients = Clients::with_proxies(
        "",
        Proxies {
            https: "env:82".into(),
            ..Default::default()
        },
    );
    let target = "https://public.test".parse().unwrap();
    assert_eq!(
        clients.proxy(&target, None, &[]).unwrap().unwrap().port(),
        Some(82)
    );
    assert!(
        Clients::default()
            .proxy(&target, None, &[])
            .unwrap()
            .is_none()
    );
    assert!(Monitor::automatic().is_none());
    assert!(read().await.unwrap().address.is_empty());
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn automatic_outside_runtime_stays_idle_and_exits_on_drop() {
    assert!(tokio::runtime::Handle::try_current().is_err());
    let monitor = Monitor::automatic().unwrap();
    let mut status = monitor.status.clone();
    drop(monitor);
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            assert!(timeout(WAIT, status.changed()).await.unwrap().is_err());
            assert!(status.borrow().read_at.is_none());
        });
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn cancelled_tool_leaves_no_process_or_zombie() {
    use moepie_core::proc::Command as Tool;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("group");
    let output = file.clone();
    let (monitor, task) = Monitor::worker(
        move || {
            let tool = Tool::new("/bin/sh")
                .env_clear()
                .arg("-c")
                .arg(r#"/bin/sleep 30 & echo $$ $! > "$1"; wait"#)
                .arg("fixture")
                .arg(&output);
            async move {
                // Make the outer read deadline win even on a very fast spawn.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = tool.output(READ).await;
                panic!("the outer timeout should cancel the tool future")
            }
        },
        |_| async { panic!() },
    );
    let worker = tokio::spawn(task);
    let mut status = monitor.status.clone();
    let start = Instant::now();
    monitor.ready().await;
    assert!(start.elapsed() < Duration::from_secs(4));
    let ids = std::fs::read_to_string(file).unwrap();
    let ids: Vec<u32> = ids
        .split_whitespace()
        .map(|id| id.parse().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    // Signal zero checks existence (including zombies) without sending a signal.
    let present = async || {
        let out = Tool::new("/bin/sh")
            .env_clear()
            .arg("-c")
            .arg(r#"kill -0 "$1" 2>/dev/null || kill -0 "$2" 2>/dev/null"#)
            .arg("fixture")
            .arg(ids[0].to_string())
            .arg(ids[1].to_string())
            .output(WAIT)
            .await
            .unwrap();
        out.status.success()
    };
    assert!(present().await);
    let _ = timeout(READ, status.wait_for(|s| s.failed))
        .await
        .unwrap()
        .unwrap();
    assert!(start.elapsed() >= READ);
    timeout(Duration::from_secs(2), async {
        while present().await {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("fixture group still present after cancellation");
    drop(monitor);
    worker.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn probe_crossing_read_expiry_refreshes_without_a_second_wake() {
    let mut settings = [windows(1, "127.0.0.1:91", ""), windows(1, "relay:82", "")].into_iter();
    let (monitor, task) =
        Monitor::worker(move || ready(settings.next()), |_| std::future::pending());
    let worker = tokio::spawn(task);
    monitor.ready().await;
    assert!(monitor.status.borrow().down);
    advance(Duration::from_millis(14_900)).await;
    let start = Instant::now();
    monitor.ready().await;
    assert_eq!(start.elapsed(), Duration::from_millis(300));
    assert_eq!(port(&monitor), Some(82));
    drop(monitor);
    worker.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn late_waiters_share_the_pre_probe_deadline() {
    let mut initial = Some(windows(1, "127.0.0.1:91", ""));
    let (monitor, task) = Monitor::worker(
        move || {
            let first = initial.take();
            async move {
                if first.is_none() {
                    std::future::pending::<()>().await;
                }
                first
            }
        },
        |_| std::future::pending(),
    );
    let worker = tokio::spawn(task);
    monitor.ready().await;
    advance(Duration::from_millis(14_900)).await;
    let start = Instant::now();
    tokio::join!(monitor.ready(), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(monitor.status.borrow().started, Some(start));
        monitor.ready().await;
    });
    assert_eq!(start.elapsed(), Duration::from_secs(2));
    drop(monitor);
    worker.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn oidc_waits_only_for_inherited_system_routes() {
    use moepie_gateway::live::Network;
    let mut settings = [windows(1, "first:81", ""), windows(1, "second:82", "")].into_iter();
    let (monitor, task) = Monitor::worker(
        move || {
            let setting = settings.next();
            async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                setting
            }
        },
        |_| async { panic!() },
    );
    let worker = tokio::spawn(task);
    let mut clients = Clients::with_proxies(
        "",
        Proxies {
            http: "env:83".into(),
            ..Default::default()
        },
    );
    clients.system = Some(monitor);
    let lookup = async |url: &str| {
        clients
            .oidc_proxy_ready(&url.parse().unwrap())
            .await
            .ok()
            .unwrap()
            .and_then(|p| p.port())
    };
    assert_eq!(lookup("http://public.test").await, Some(83));
    assert_eq!(lookup("https://localhost").await, None);
    tokio::task::yield_now().await;
    assert!(
        clients
            .system
            .as_ref()
            .unwrap()
            .status
            .borrow()
            .started
            .is_none()
    );
    let start = Instant::now();
    let target = "https://issuer.test";
    assert_eq!(
        tokio::join!(lookup(target), lookup(target)),
        (Some(81), Some(81))
    );
    assert_eq!(start.elapsed(), Duration::from_millis(50));
    advance(SET).await;
    assert_eq!(
        clients
            .proxy(&target.parse().unwrap(), None, &[])
            .unwrap()
            .unwrap()
            .port(),
        Some(81)
    );
    assert_eq!(lookup(target).await, Some(82));
    drop(clients);
    worker.await.unwrap();
}

#[test]
fn explicit_and_inherited_choices_precede_environment_and_system() {
    use moepie_core::providers::ProviderSettings;
    let mut p = ProviderSettings::new("relay");
    p.add_key("fake", None).unwrap();
    let env = || Proxies {
        https: "env:83".into(),
        system: "fallback:84".into(),
        ..Default::default()
    };
    let url = Url::parse("https://api.test").unwrap();
    for (key, provider, global, expected) in [
        ("key:80", "provider:81", "global:82", Some(80)),
        ("direct", "provider:81", "global:82", None),
        ("", "provider:81", "global:82", Some(81)),
        ("", "direct", "global:82", None),
        ("", "", "global:82", Some(82)),
        ("", "", "direct", None),
        ("", "", "", Some(83)),
    ] {
        p.keys[0].proxy = Some(key.into());
        p.proxy = Some(provider.into());
        let clients = Clients::with_proxies(global, env());
        let proxy = clients.proxy(&url, p.proxy_for(&p.keys[0]), &[]).unwrap();
        assert_eq!(proxy.and_then(|p| p.port_or_known_default()), expected);
    }
}

#[test]
fn only_local_system_ports_are_probed() {
    for (url, port) in [
        ("https://localhost", 443),
        ("http://app.localhost", 80),
        ("socks5://[::1]", 1080),
        ("127.0.0.2:1111", 1111),
    ] {
        assert_eq!(loopback(url).unwrap().1, port);
    }
    assert!(loopback("http://10.0.0.2:3128").is_none());
    assert!(loopback("http://notlocalhost").is_none());
    assert!(loopback("http://[").is_none());
}

fn port(monitor: &Monitor) -> Option<u16> {
    monitor
        .current("public.test")
        .unwrap()
        .and_then(|u| u.port())
}

#[tokio::test(start_paused = true)]
async fn read_deadlines_are_shared_and_previous_success_survives_failure() {
    let (send, mut replies) = mpsc::unbounded_channel();
    let (started, mut count) = mpsc::unbounded_channel();
    let (monitor, task) = Monitor::worker(
        move || {
            started.send(()).unwrap();
            let reply = replies.try_recv().ok();
            async move {
                match reply {
                    Some(v) => v,
                    None => std::future::pending().await,
                }
            }
        },
        |_| async { panic!("remote proxy was probed") },
    );
    let worker = tokio::spawn(task);
    let begin = Instant::now();
    tokio::join!(monitor.ready(), monitor.ready(), monitor.ready());
    assert_eq!(begin.elapsed(), Duration::from_secs(2));
    assert_eq!(count.len(), 1);
    assert_eq!(port(&monitor), None);
    monitor.ready().await;
    assert_eq!(begin.elapsed(), Duration::from_secs(2));
    advance(Duration::from_secs(8)).await;
    tokio::task::yield_now().await;
    assert!(monitor.status.borrow().failed);
    assert_eq!(count.try_recv(), Ok(()));
    send.send(Some(windows(1, "first:81", ""))).unwrap();
    advance(Duration::from_millis(1999)).await;
    monitor.ready().await;
    assert!(count.is_empty());
    advance(Duration::from_millis(1)).await;
    monitor.ready().await;
    assert_eq!(port(&monitor), None);
    tokio::task::yield_now().await;
    count.try_recv().unwrap();
    assert_eq!(port(&monitor), Some(81));
    advance(Duration::from_millis(14999)).await;
    monitor.ready().await;
    assert!(count.is_empty());
    advance(Duration::from_millis(1)).await;
    send.send(None).unwrap();
    monitor.ready().await;
    assert_eq!(port(&monitor), Some(81));
    assert!(monitor.status.borrow().failed);
    send.send(Some(windows(1, "second:82", ""))).unwrap();
    advance(SET).await;
    monitor.ready().await;
    assert_eq!(port(&monitor), Some(81));
    tokio::task::yield_now().await;
    assert_eq!(port(&monitor), Some(82));
    drop(monitor);
    worker.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn dead_loopback_is_rechecked_without_rereading_the_registry() {
    let mut reads = [
        windows(1, "127.0.0.1:91", "*.skip.test"),
        Setting::default(),
    ]
    .into_iter();
    let mut attempts = 0;
    let (monitor, task) = Monitor::worker(
        move || ready(reads.next()),
        move |addr| {
            assert_eq!(addr, ("127.0.0.1".into(), 91));
            attempts += 1;
            let n = attempts;
            async move {
                if n == 1 {
                    std::future::pending().await
                } else {
                    true
                }
            }
        },
    );
    let worker = tokio::spawn(task);
    let start = Instant::now();
    // The synchronous caller queues another wake while the port probe is
    // outstanding. A queued wake may not trigger a second, early probe.
    tokio::join!(monitor.ready(), async {
        tokio::task::yield_now().await;
        assert!(monitor.status.borrow().started.is_some());
        assert_eq!(port(&monitor), None);
    });
    tokio::task::yield_now().await;
    assert_eq!(start.elapsed(), Duration::from_millis(300));
    assert_eq!(port(&monitor), None);
    advance(Duration::from_millis(1999)).await;
    monitor.ready().await;
    assert_eq!(port(&monitor), None);
    advance(Duration::from_millis(1)).await;
    monitor.ready().await;
    assert_eq!(port(&monitor), Some(91));
    assert!(monitor.current("a.skip.test").unwrap().is_none());
    advance(Duration::from_secs(13)).await;
    monitor.ready().await;
    assert_eq!(port(&monitor), None);
    drop(monitor);
    worker.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn inherited_proxy_tracks_changes_and_credentials_stay_private() {
    let mut values = [
        Setting::default(),
        windows(1, "reader:private@relay:81", ""),
        windows(1, "relay:82", ""),
        windows(1, "reader:private@[:82", ""),
    ]
    .into_iter();
    let (monitor, task) = Monitor::worker(move || ready(values.next()), |_| async { panic!() });
    let worker = tokio::spawn(task);
    let mut clients = Clients::with_proxies(
        "",
        Proxies {
            https: "env:84".into(),
            all: "all:85".into(),
            no_proxy: "public.test".into(),
            ..Default::default()
        },
    );
    clients.system = Some(monitor);
    let url = Url::parse("https://public.test").unwrap();
    let resolve = || clients.resolve_with(&url, None, ready(Ok(std::iter::empty::<SocketAddr>())));
    for (target, choice, expected) in [
        ("https://env.test", None, Some(84)),
        ("http://env.test", None, Some(85)),
        ("https://public.test", Some("direct"), None),
        ("https://public.test", Some("own:86"), Some(86)),
    ] {
        let route = clients
            .resolve_with(
                &Url::parse(target).unwrap(),
                choice,
                ready(Ok(std::iter::empty::<SocketAddr>())),
            )
            .await
            .unwrap();
        assert_eq!(route.proxy.and_then(|p| p.port()), expected);
    }
    assert!(
        clients
            .system
            .as_ref()
            .unwrap()
            .status
            .borrow()
            .read_at
            .is_none()
    );
    assert!(resolve().await.unwrap().proxy.is_none());
    advance(EMPTY).await;
    let route = resolve().await.unwrap();
    let proxy = route.proxy.as_ref().unwrap();
    assert_eq!(proxy.username(), "reader");
    assert_eq!(proxy.password(), Some("private"));
    assert_eq!(proxy.port(), Some(81));
    let old = clients.cached(route).unwrap();
    let debug = format!("{:?}", old.as_ref().clone().into_client());
    assert!(!debug.contains("reader") && !debug.contains("private"));
    advance(SET).await;
    let next = resolve().await.unwrap();
    assert_eq!(next.proxy.as_ref().unwrap().port(), Some(82));
    assert!(!Arc::ptr_eq(&old, &clients.cached(next).unwrap()));
    advance(SET).await;
    let error = resolve().await.err().unwrap();
    let text = format!("{error:?} {error}");
    assert!(!text.contains("reader") && !text.contains("private"));
    drop(clients);
    worker.await.unwrap();
}
