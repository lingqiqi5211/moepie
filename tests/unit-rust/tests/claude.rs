use moepie_core::accounts::claude::{account_dir, directory_service};
#[path = "claude/accounts.rs"]
mod accounts;
#[cfg(unix)]
#[path = "claude/bridge.rs"]
mod bridge;
#[cfg(unix)]
#[path = "claude/bridge_native.rs"]
mod bridge_native;
#[cfg(unix)]
#[path = "claude/bridge_tools.rs"]
mod bridge_tools;
#[path = "claude/concurrent.rs"]
mod concurrent;
#[path = "claude/legacy.rs"]
mod legacy;
#[cfg(unix)]
#[path = "claude/locking.rs"]
mod locking;
#[cfg(unix)]
#[path = "claude/login.rs"]
mod login;
#[cfg(unix)]
#[path = "claude/proxy.rs"]
mod proxy;
#[path = "claude/proxy_env.rs"]
mod proxy_env;
#[cfg(unix)]
#[path = "claude/proxy_probe.rs"]
mod proxy_probe;
#[path = "claude/readings.rs"]
mod readings;
#[path = "claude/refresh.rs"]
mod refresh;
#[path = "claude/removal.rs"]
mod removal;
#[path = "claude/routing.rs"]
mod routing;
#[path = "claude/runtime.rs"]
mod runtime;
#[path = "claude/usage.rs"]
mod usage;

use std::path::Path;

#[test]
fn saved_directory_and_nfc_service_match_legacy_hashes() {
    let root = Path::new("sandbox");
    assert_eq!(
        account_dir(root, " Me@EXAMPLE.invalid · Acme "),
        root.join("claude-accounts").join("c8fd11b571129da0")
    );
    for name in ["/tmp/Café", "/tmp/Cafe\u{301}"] {
        assert_eq!(directory_service(name), "Claude Code-credentials-c5d313be");
    }
}
