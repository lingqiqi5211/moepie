use super::*;

impl Guest {
    pub(in crate::claude_bridge) async fn fixture(root: &Path) -> io::Result<Option<Self>> {
        if !allowed(root) {
            return Ok(None);
        }
        const DISTRO: &str = "Ubuntu-26.04";
        const BOOT: &str = r#"
            set -efu
            uid=$(/usr/bin/id -u)
            [ "$uid" != 0 ]
            root=/var/tmp/moepie-d2-guest/fixture
            for path in "${root%/*}" "$root" "$root/moepie" "$root/claude"; do
                [ ! -L "$path" ]
                [ "$(/usr/bin/stat -c '%u %a' -- "$path")" = "$uid 700" ]
            done
            [ -f "$root/moepie" ] && [ -f "$root/claude" ]
            exec "$root/moepie" --claude-wsl-supervisor "$1" "$root/claude"
        "#;
        let system = system_program()?;
        let nonce = logins::nonce().map_err(|_| invalid())?;
        if !list(&system, true).await?.iter().any(|name| name == DISTRO) {
            return Err(invalid());
        }
        let command = wsl(&system)?.args([
            "--distribution",
            DISTRO,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "/bin/sh",
            "-c",
            BOOT,
            "moepie-test-guest",
            &nonce,
        ]);
        Self::connect(command, DISTRO.into(), nonce, Arc::default()).await
    }
}
