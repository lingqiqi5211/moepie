# Server-sent events

## Chat completions

`POST /v1/chat/completions` and `/chat/completions` accept `"stream":true`.
The provider's `Content-Type` determines how the reply is relayed. For
`text/event-stream`, the gateway sends `Cache-Control: no-cache` and forwards
lines incrementally. A typical ending is

```text
data: {"id":"c1","model":"local/m1","choices":[{"index":0,"delta":{"content":"hi"}}]}

data: [DONE]

```

A `data:` line containing a JSON object can have its top-level string `model`
restored to the name requested by the client. The gateway looks only in the
first 64 KiB of each line. It preserves LF or CRLF, comments, event fields,
unknown data, nested fields and the provider's `[DONE]` marker. It does not
combine multi-line JSON or invent a completion marker. If a record exceeds
the prefix limit, the remainder flows through unchanged.

The relay waits for downstream demand and drops the upstream response when the
client disconnects. A read error after headers have gone out interrupts the
stream. There is no automatic retry or replay of an inference request.

The [raw fixture](../../tests/fixtures/gateway-0.1.17/chat.sse) captures the
reference gateway's output. The test requires the first event to arrive before
the upstream sends its final event.

## Management events

These streams are part of the [management contract](management.md). They are
not mounted by the development CLI. Subscribe with the management session
cookie using `GET` and `Accept: text/event-stream`. Responses use UTF-8,
`Content-Type: text/event-stream` and `Cache-Control: no-store`. Disable proxy
buffering. A blank line terminates each event. A line beginning with `:` is a
keepalive and never changes state.

| Stream | JSON schema | Allowed `resource` names |
| --- | --- | --- |
| `/api/v2/gateway/events` | `GatewayEvent` | `gateway`, `keys`, `providers`, `allowances`, `groups`, `attempts`, `usage`, `settings`, `modules` |
| `/api/v2/local/events` | `LocalEvent` | `agents`, `library`, `sessions`, `settings`, `modules` |

The event name matches `data.type`. Each `data` line contains a single JSON
object. `id:` is an opaque stream cursor. The optional `data.id` identifies the
changed resource. Never include credentials, prompts, file paths or response
bodies. For example, a reset followed by a change to provider `p1` looks like

```text
id: g-107
event: reset
data: {"type":"reset"}

id: g-108
event: changed
data: {"type":"changed","resource":"providers","id":"p1"}

: keepalive

```

On `changed`, invalidate the affected collection and, if supplied, the named
item. Fetch current values via HTTP. Changes can be coalesced or repeated. On
`reset`, discard cached state for this stream and fetch fresh snapshots. Keep
the subscription open during the fetch so a racing change causes another read.

Reconnect with `Last-Event-ID` only for the same origin, session and stream.
Replay subsequent changes in order if the cursor is valid. Send `reset` on a
new subscription or whenever a gap cannot be filled, including after restart
or buffer overflow. Discard a slow connection before its queue grows unbounded.
On 401 or 403 stop reconnecting until access is restored. Switching gateways
closes the old gateway stream and discards its cursor. The local stream stays
on the local machine. None of these replay rules apply to Chat.
