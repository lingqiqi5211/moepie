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
| `POST /v1/responses`, `/responses` | JSON or a [Responses event stream](contracts/sse-events.md#responses-and-translated-streams) |

Use `messages` for Chat and `input` for Responses. Set `stream` to `true`
for SSE. Both APIs can use either [provider endpoint](subsystems/03-providers-and-accounts.md).
A native request keeps extension fields. [Translation](subsystems/protocol-ir.md)
can lose provider-specific fields and requires a self-contained history.
Responses WebSocket upgrades are still pending.

Send JSON with `Content-Type: application/json` to either API. This
header is required when `Origin` or any `Sec-Fetch-*` header is present.
For compatibility with CLI clients such as `curl -d`, other requests may
omit the media type or use `text/plain` or `application/x-www-form-urlencoded`.
Repeated or unsupported media types return 415. Actual form fields still fail
JSON parsing with 400. The body needs a nonblank string `model`. Use
`provider/model` to choose a provider explicitly. A bare name selects the
first matching provider. The request limit is 16 MiB. The gateway builds fresh upstream headers and sends
only the selected provider's bearer key. Client credentials, cookies and
internal headers stay local. Redirects are disabled. With no provider media
type the gateway accepts a JSON object starting within the first 4 KiB and
sets the JSON response type. The prefix check alone does not validate the rest
of a native Chat reply. A translated JSON reply needs a complete answer.
Unexpected response types and connection failures return 502.
A provider timeout before the response starts returns 504.

For a provider 4xx or 5xx response, the gateway keeps the status and a single
valid `Retry-After` value (seconds or HTTP date). It extracts the error message,
code, type and parameter from JSON. Numeric codes become strings. Plain text
may supply a message. The gateway masks the configured key, recognized key
values and authorization tokens in place. A header name alone or a model name
like `task-router` stays readable. Ambiguous credentials such as a Digest
header cause the field to be dropped. It reads at most 64 KiB for five seconds and
limits messages to 8 KiB. Missing or unusable messages get a generic error.
Cookies, redirects and additional diagnostic fields stay at the gateway.

## Listener and ownership

The [OpenAPI document](contracts/openapi.json) records `x-moepie-listener`
for the HTTP listener and `x-moepie-scope` for the backend the client should
address. Both are `gateway` for every operation above. `/api/hello` is a
discovery probe even though it has an `/api` prefix.

The [management contract](contracts/management.md) defines the planned
operations on port 3430. In a remote setup provider and usage operations target
the selected gateway, while agent wiring and sessions stay on the user's
machine. Check `x-moepie-implemented` before relying on an operation. The
management routes and [event streams](contracts/sse-events.md#management-events)
are not mounted in the development CLI.

## Generate and check the contracts

From the workspace root, install the locked dependencies with
`bun install --frozen-lockfile`. After a change to the Rust types or registry,
run `bun run contracts:generate`. This exports `utoipa`'s document to
`docs/contracts/openapi.json` and runs `openapi-typescript` to write
`web/src/api/openapi.ts`. The generator uses its own compatible TypeScript
version in the `scripts` workspace. Check in both outputs together.

`cargo test --locked -p moepie-unit-tests --test openapi` verifies the Rust
export, references, ownership, credential boundaries and wire examples.
`bun run contracts:check` compares the TypeScript output without writing it.
It also runs under `bun run check`. Use the [black-box tests](../tests/conformance/README.md)
for runtime behavior.
