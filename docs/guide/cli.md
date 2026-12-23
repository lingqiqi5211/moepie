# Command reference

The development CLI serves a local Chat and Responses gateway. Keep using 0.1.x for a full
installation. There is no migration, account login, desktop UI or background
service in this build.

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

## `serve [--config PATH]`

Runs in the foreground until Ctrl+C or, on Unix, SIGTERM. The CLI stops
accepting connections, gives active requests up to two seconds to finish and
closes any remaining streams on exit. `MAGPIE_ADDR`
defaults to `127.0.0.1:3425`. Use a loopback IP and port, for example
`127.0.0.1:13425` for an isolated test. Port `0` lets the OS choose a free
port. The startup message reports the bound address.

Without `--config`, discovery works and the catalog is empty. An explicit
file must be readable and valid. It is read once and left unchanged. See
[provider fields](../subsystems/03-providers-and-accounts.md). The CLI does
not automatically open the 0.1.x data directory.

**Any local process that can reach the listener can spend the configured
provider's quota.** Use a private test machine and a separate test key. Keep
the file private and never expose the listener through a tunnel or proxy.

## `healthcheck`

Sends `GET /` to `MAGPIE_ADDR` with a three-second timeout. A successful
probe requires HTTP 200 and a JSON body of at most 4096 bytes identifying
`magpie`. It makes no request to a provider. It can succeed with zero models.

Exit codes are `0` on success, `1` for a failed probe, startup or runtime
error, and `2` for command-line errors. `--help` and `--version` exit before
opening a file or socket.
