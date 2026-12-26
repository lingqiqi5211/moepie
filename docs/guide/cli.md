# Command reference

`moepie serve` opens the persistent gateway. Use `serve --config PATH` to
try a catalog without opening any installation. Keep using 0.1.x for a desktop
installation. The web page and tray are still under development.

## Try it from source

Build with `cargo build --locked -p moepie-cli`. The executable is
`target/debug/moepie` (`moepie.exe` on Windows). These examples assume the
executable is on `PATH`.

Save the following as `gateway.json` outside the repository. The example
assumes a Chat-compatible server on `127.0.0.1:8080` serving `m1`. Replace
both values with those of your own test server.

```json
{
  "providers": [
    {
      "id": "local",
      "name": "Local server",
      "chat": "http://127.0.0.1:8080/v1",
      "models": ["m1"]
    }
  ]
}
```

```sh
moepie serve --config gateway.json
```

In a second terminal, run the following with the same `MAGPIE_ADDR` if set.

```sh
moepie healthcheck
curl -sS http://127.0.0.1:3425/v1/models
curl -N http://127.0.0.1:3425/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"local/m1","messages":[{"role":"user","content":"hi"}],"stream":true}'
curl -sS http://127.0.0.1:3425/v1/responses \
  -H 'Content-Type: application/json' \
  -d '{"model":"local/m1","input":"hi"}'
```

The second inference request uses the same Chat upstream. Set `responses`
in place of `chat` to try a Responses server. With both keys present each
request uses its own protocol. See [translation limits](../subsystems/protocol-ir.md).

## `serve`

With no arguments the gateway uses the data folder selected by the 0.1.x
mode file, portable marker or installed configuration. The installed default
is `$XDG_CONFIG_HOME/moepie` or `.config/moepie` under the user's home.
A portable copy keeps `data` beside the program, its app bundle or AppImage.
The old `magpie` folder remains discoverable. Resolve a broken selection or
an unfinished data move before starting the gateway.

First use creates `v2` with an empty catalog, routing groups, gateway settings,
keys and a usage ledger. If setup stops partway through, the next start fills
in missing files and keeps the bytes already saved. Later starts reopen the
existing files. Invalid stores stop startup. A second gateway cannot write the
same installation, even on a different port. Each running gateway holds a
`run-*` lock in `.moepie-runtime`.

An interrupted migration is recovered before opening the stores. Start again
after a successful recovery. `import-legacy --check` previews the legacy data
without stopping a service or changing files. On 0.1.x data, `serve` runs
the standard migration and prints a report before starting the gateway.
Use `import-legacy` for the same upgrade without starting the gateway.
`rollback` restores a verified migration
snapshot and retains the displaced tree alongside it.

The gateway runs in the foreground. On the first interrupt it stops accepting
requests, drains connections and closes the ledger. A second signal forces
exit and can interrupt saves. On Unix the gateway releases its directory lock
before re-raising SIGINT, SIGTERM or SIGHUP. It preserves signals ignored by
the launching shell. If `/bin/sh` cannot run, it exits with 130, 143 or 129,
respectively. Windows also accepts console close, break,
logoff and shutdown notifications. The OS may limit the time available.

| Setting | Effect |
| --- | --- |
| `MAGPIE_ADDR` | Overrides the saved address. The default is `127.0.0.1:3425`. Use `127.0.0.1:0` for an OS-assigned test port. Read the bound address from stderr. |
| `MAGPIE_ALLOW_IPS` | Supplies the gateway IP allowlist. |
| `MAGPIE_PUBLIC_URL` | Advertises a public address. Invalid URLs are ignored with a warning. |
| `MAGPIE_TRUST_PROXY` | Enables forwarded address handling for `1`, `t`, `T`, `true`, `True` or `TRUE`. Enable only behind a trusted proxy. |
| `MAGPIE_TLS_CERT`, `MAGPIE_TLS_KEY` | PEM files. `--tls-cert` and `--tls-key` override the corresponding variables. Supply both. Remote clients use HTTPS. Local HTTP remains available. |

## `serve --config PATH`

This mode reads the catalog once and leaves it unchanged. It accepts a
loopback IP and port through `MAGPIE_ADDR`. The default is `127.0.0.1:3425`.
A normal signal shutdown in this mode exits successfully. See
[provider fields](../subsystems/03-providers-and-accounts.md).

**Any local process that can reach the listener can spend the configured
provider's quota.** Use a private test machine and a separate test key. Keep
the file private and never expose the listener through a tunnel or proxy.

## `healthcheck`

Sends `GET /` to the local gateway with a three-second timeout. The probe uses
`MAGPIE_ADDR` or the discovery port in `settings.json`. A successful
probe requires HTTP 200 and a JSON body of at most 4096 bytes identifying
`magpie`. It makes no request to a provider. It can succeed with zero models.

## Background services

Run `moepie daemon install` from the copy you intend to keep. On Linux it
creates the `moepie.service` user unit. On macOS it creates the
`com.yetone.moepie.serve` launch agent. The service runs `serve` and inherits
selected environment values, including proxy settings. Treat the service
file as private. Reinstall to refresh the executable and environment. The
existing TLS pair is kept unless replaced or removed with `--no-tls`.
The installer stops the previous service and waits for it to release the data
folder. It keeps the old `magpie` file until the responding gateway's process
ID matches the new service. If startup fails, it tries to restore the previous
configuration and service. Check `daemon status` and follow the recovery
instructions if the service manager refuses. Retry `daemon install` after an
interruption to finish the replacement. Retries inherit TLS settings and check
for an existing web page using the last confirmed service configuration.
Before the first successful switch from `magpie`, a rollback removes the
unfinished `moepie` service file. If both files existed, the installer keeps
its original settings in a private `.previous` file for the next attempt.
A successful install removes that backup. If the installer cannot recognize
its format, inspect the file before retrying. Keep its contents private.

- `daemon` and `daemon status` show the installed services and log locations.
- `daemon start` and `daemon restart` operate on the new service.
- `daemon stop` and `daemon uninstall` also recognize the old `magpie.service`
  and `com.yetone.magpie.serve` names. Removing a service keeps application data.

Use `moepie autostart` to check login startup. `autostart on` starts the gateway
in the background without a tray icon. Both startup methods prefer a `moepie`
link on `PATH` when it resolves to the running executable. Windows may briefly
show the launcher. If the launcher or gateway fails, check `serve.log` in the
cache directory for the error category and run `moepie serve` for details.
Linux uses an XDG desktop entry, macOS a login agent and Android a Termux:Boot
script that runs at boot. A successful update replaces the old `magpie` entry.
`autostart off` removes both names. Turn login startup off before installing a
service so only one gateway starts.

## Logs, diagnostics and removal

- `log` or `logs` lists log locations. `log --path` prints the application log
  path alone. `log -n 20` prints its last 20 lines. `log -f` follows new lines
  through rotation, starting with the last 100 lines unless `-n` is given.
  On Windows, if the replacement has exactly the same size as the old file,
  its contents appear when it next grows.
- `heap` reports the local gateway's resident memory in bytes when the process
  can be identified. Go heap dumps, CPU profiles and goroutine dumps are unavailable.
- `version`, `--version` and `-v` print the build version. `licenses` prints the
  project license. This preview does not include third-party notices.
- `web`, `serve --web`, `daemon web`, `app`, `tray` and `panel` exit with an
  explanation until the corresponding interfaces are available.

**Disconnect agents manually before uninstalling.** `uninstall` cannot restore
agent settings in this build. Quit foreground gateways first. After confirmation
`uninstall` stops a running service and waits up to 45 seconds for exclusive
access. If the directory is still busy, the service stays stopped and the CLI
prints a restart command. Once locked, it removes services, login entries,
settings, credentials, usage and caches. It keeps the executable, Library and
migration backups. `--yes` skips confirmation and is required when stdin is
not a terminal.

`--help` and `moepie <command> help` exit before any command runs. Syntax errors in the commands above
exit 2. Operational failures, including failed health checks, exit 1. Ordinary
success exits 0.
