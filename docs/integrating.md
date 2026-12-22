# Integrate with the development gateway

Start the [CLI](guide/cli.md) on a private test machine. The listener defaults
to `127.0.0.1:3425`. It accepts direct loopback clients. Any such client can use
the configured provider key. Do not forward the port.

| Method and paths | Result |
| --- | --- |
| `GET /`, `/v1`, `/v1/` | Gateway name `magpie`, version, PID, served APIs and model count |
| `GET /api/hello` | Name and version for discovery |
| `GET /v1/models`, `/models` | Catalog in configuration order, with qualified IDs |
| `GET /v1/models/{id}` | One qualified model, e.g. `/v1/models/local/m1` |
| `POST /v1/chat/completions`, `/chat/completions` | JSON or a [Chat event stream](contracts/sse-events.md) |

Both Chat paths require a single `Content-Type: application/json` header.
Missing, repeated or non-JSON media types return 415 before the gateway
contacts a provider. The body needs a nonblank string `model`. Use
`provider/model` to choose a provider explicitly. A bare name selects the
first matching provider. The
request limit is 16 MiB. The gateway builds fresh upstream headers and sends
only the selected provider's bearer key. Client credentials, cookies and
internal headers stay local. An upstream HTTP error keeps its 4xx or 5xx
status and gets a local JSON error body. Redirects are disabled. Unexpected
response types and connection failures return 502. A provider timeout before
the response starts returns 504.
