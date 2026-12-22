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
