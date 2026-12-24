# Server-sent events

## Native Chat completions

`POST /v1/chat/completions` and `/chat/completions` accept `"stream":true`.
The gateway recognizes `text/event-stream`. It also checks the first 4 KiB
for an initial `event:`, `data:` or comment after whitespace, even if the
media type is missing or says JSON or plain text. It replays the inspected
bytes once. For SSE the gateway sends `Cache-Control: no-cache` and forwards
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
the prefix limit, the remainder flows through unchanged. The gateway can
repair malformed tool-call indexes, missing IDs, empty fields, finish reasons,
content parts and cache counts within that prefix. A clean Chat EOF can end
the reply without `finish_reason` or `[DONE]`. The native path preserves this
ending. A translated Responses client receives its own completion event.

The relay waits for downstream demand and drops the upstream response when the
client disconnects. There is no automatic retry or replay of an inference request.

The [raw fixture](../../tests/fixtures/gateway-0.1.17/chat.sse) captures the
reference gateway's output. The test requires the first event to arrive before
the upstream sends its final event.

## Responses and translated streams

`POST /v1/responses` and `/responses` use `"stream":true` for SSE. A native
Responses stream keeps its events. The gateway restores `response.model`,
fills missing assistant phases when known and normalizes line endings to LF.
A message missing its phase in `response.output_item.done` can wait for one
following event. Text and argument deltas go out as they arrive.

When the two protocols differ, the gateway asks the provider for a stream.
It decodes complete SSE records across arbitrary TCP and UTF-8 splits, joins
multiple `data:` lines and sends the requested client format. For a Responses
client the gateway emits `response.created`, `response.in_progress`, indexed
output items and their deltas, then `response.completed` or
`response.incomplete`. For a Chat client it emits choice deltas, a finish
reason, usage and `[DONE]`. If the upstream returns one JSON object, the
same codecs can emit its events after the object arrives.

The last record is processed on clean EOF even without a final blank line.
Translation skips malformed JSON data, unknown frames and argument deltas
without a matching call. Responses requires a protocol terminal. A bare
`[DONE]` cannot complete a Responses generation.

## Responses WebSocket

Upgrade `GET /v1/responses` or `GET /responses`. The local access checks
apply to the handshake. When present, the Origin authority must match Host.
A plain GET returns 405 with `Allow: POST`. No compression is negotiated.

Send `response.create` as a JSON text message with the Responses POST fields.
`generate: false` returns `response.created` and a zero-usage
`response.completed` locally. Each connection retains its last two handles,
including warmups and turns with `store: false`. A missing or foreign socket
handle produces a 400 `error` frame with `previous_response_not_found`.
The client can still send a full turn. The gateway expands the input, removes
`type`, `generate` and `previous_response_id`, then runs the ordinary HTTP
path. Stored POST replies also enter the [HTTP cache](../subsystems/protocol-ir.md#responses-history).

Each SSE data object becomes one text message. Keep its `sequence_number`
when present. Local control frames have no synthetic sequence. A complete
JSON reply yields `response.created`, one `response.output_item.done` per
item and a terminal event. HTTP errors carry `type: error`, `status`, an
`error` object and any safe retry delay. A failed stream cannot be resumed.

`response.interrupt` names a running `response_id`. A mismatch receives
`response.interrupt.failed`. Acceptance cancels the HTTP request and sends
`response.interrupt.accepted` followed by `response.incomplete` with reason
`interrupted` and empty output. Reusing that ID restores the input, delivered
tool calls with call IDs and the reasoning through the last such call.
Partial text, unfinished calls and later reasoning are discarded.

There is no idle expiry. Incoming messages, expanded requests and the pending
request queue each have a 512 MiB limit. Writes have a 30 second deadline.
A stalled write stops reading upstream. Disconnecting drops the HTTP request.
Binary messages close with 1003, oversized messages with 1009, malformed
UTF-8 with 1007 and protocol violations with 1002. A stream ending without
a terminal event closes with 1011. Shutdown refuses upgrades with 503 and
closes idle sockets with 1001. Active turns can finish within the server's
two-second shutdown window before closing.

## Messages

`POST /v1/messages` and `/messages` use `stream: true`. A native relay
respects the provider's response format even when a non-streaming client
receives SSE. Preserve the event name, unknown records and the provider's
opaque fields. Restore `message_start.message.model` and repair a missing
or non-string signature at the start of a thinking block. Record separators
are normalized to LF. A native stream finishes at `message_stop` or `[DONE]`.
A stop reason alone is insufficient on this path, as in 0.1.17.
An upstream Messages `event: error` indicates failure even without a JSON
`type`. Chat and Responses continue to check the data payload for errors.

During translation, `message_stop` completes the response immediately.
A `message_delta` with a nonempty `stop_reason` also completes it at clean
EOF. A read error after that delta still fails. A standalone `[DONE]` has
no terminal meaning on this path. On clean EOF, process even a final record
without its blank line. After a read error, deliver a complete nonterminal
JSON record without a separator, then report the failure. Never accept an
unterminated terminal or partial JSON after a read error.

When reading Messages, associate `input_json_delta` by block index. Ignore
unknown and closed indexes. A missing index works only when exactly one
call is open. When writing Messages, emit `message_start`, then sequential
`content_block_start`, delta and stop events. The first call streams
immediately. If text or a second call arrives while its argument object
is incomplete, wait to open the next block until the first object closes.
End with `message_delta`
and `message_stop`. `message_start.usage` reports any prompt counts known
on the first event and zero output. The last delta includes output tokens.

## Gemini

`POST /v1beta/models/{model}:streamGenerateContent` returns SSE with or
without `?alt=sse`. The body consists of `data:` records separated by a
blank line. There is no named event and no `[DONE]` terminal. A minimal
successful sequence looks like this.

```text
data: {"candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]}}]}

data: {"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":1,"totalTokenCount":5}}

```

Native relay keeps provider extensions, candidate layout and JSON number
spelling. It rewrites an existing top-level `modelVersion` to the requested
model. A first native block with `promptFeedback.blockReason` and no
candidate fails with HTTP 400. A native stream can carry usage alone or a
stopped thought-only candidate. A candidate without any `finishReason`
before EOF is an interrupted reply. Neither usage nor `[DONE]` can supply
the missing reason. Once a complete native finish record has reached the
client a later disconnect cannot retract it.

A translated Gemini upstream may send a separate final usage record.
Complete the translation at clean EOF. A normal stop with no visible
answer, calls, image or search is an empty reply even if thoughts or
positive counters arrived. A length limit or refusal remains meaningful.
`generateContent` buffers the translated result, including when both ends
speak Gemini. For a streaming Gemini client, send text and thoughts as
they arrive. Buffer interleaved tool arguments per call until each object
can be emitted whole. Emit the finish reason and usage on the last record.

## Google Interactions

With `stream: true`, `POST /v1beta/interactions` returns UTF-8 SSE. Each
JSON event has an `event_type` matching its `event` field. An interaction
starts with `interaction.created` and `interaction.status_update`, both in
progress. Step indices start at zero. `step.start` identifies a model output,
thought or function call. `step.delta` carries text, an image, a thought
summary, a thought signature or argument text. `step.stop` closes the current
index before the next starts. For example, one text step looks like this.

```text
event: step.start
data: {"event_type":"step.start","index":0,"step":{"type":"model_output"}}

event: step.delta
data: {"event_type":"step.delta","index":0,"delta":{"type":"text","text":"hi"}}

event: step.stop
data: {"event_type":"step.stop","index":0}

```

A function call starts with `id`, `name`, empty `arguments` and an optional
signature. Its `arguments_delta.arguments` is a JSON string. The buffered
response instead includes the object on the step. The final
`interaction.completed` carries status and usage. A normal stop gives
`completed`, or `requires_action` for calls. A token limit gives `incomplete`.
A model refusal gives `failed` with `errors`. All these endings have an
`event: done` with `data: [DONE]`.

A provider rejection before commitment keeps the Gemini HTTP error. After
commitment a broken generation closes any open step and sends `event: error`
with an error code and message. It has no completion or done event. A client
disconnect drops the upstream read. Buffered failures never return partial steps.

## Calls written in text

Only requests offering named tools enable recognition. Forward ordinary
records immediately with their existing wire formatting. A possible tag can
span records. Send its preceding text immediately, then keep the undecided
suffix. Release false prefixes as text as soon as they stop matching. A
candidate call waits for the provider's stop so that an actual call can take
precedence. On interruption release pending text once before reporting failure.
Thinking and tool argument fragments are outside the text scanner.

| Native stream | How a confirmed call is sent |
| --- | --- |
| Chat | Emit indexed `delta.tool_calls` before the `tool_calls` finish. Keep the provider's sentinel. |
| Responses | Keep the visible prefix consistent in text, part, item and completed snapshots. Emit item added, argument delta, argument done and item done events. Continue the stream's sequence numbering. |
| Messages | Finish the text block, emit `tool_use` blocks with `input_json_delta` and close them before the `tool_use` stop reason. |
| Gemini | Track candidates independently. Add `functionCall` parts to the finishing candidate. |

Translated streams use the same recognition rules and the client's normal
tool representation. See the [conversion rules](../subsystems/protocol-ir.md).

## Inference failures

A read failure, a provider error or a missing required terminal ends an
open stream with a failure event. The HTTP body closes normally so that
previous deltas survive even when the same read also carried the error.

- Chat gets `data: {"error":…}`. Only native Chat adds `data: [DONE]` after
  a transport read error, following 0.1.17. No successful finish is generated.
- Gemini gets one `data:` record carrying `error.code`, `error.status`
  and `error.message`. A missing finish produces 502 `UNAVAILABLE` in
  that record. Never append a successful candidate after an error.
- Messages gets `event: error` with a `type: error` envelope. There is no
  synthetic `message_stop` on failure.
- Responses gets `response.failed` with the response ID, creation time,
  requested model, failed status, output array, error and next sequence
  number. A failure before the first event has a fallback ID and timestamp.

Cross-protocol Messages and Responses upstreams fail an empty generation
only if it has no text, call, search or image, all input, output and cache
counts are absent or zero and the stop is neither a limit nor a refusal.
Thinking alone does not count as output. A counted `end_turn` after a tool
result succeeds. This check excludes native routes and Chat upstreams.

For buffered translation a broken read or failure after partial output
returns 502. The gateway can report an initial context overflow as 400,
insufficient funds as 402 and quota exhaustion as 429. Diagnostics use the
same filtering as HTTP errors. Unsafe or oversized messages are discarded.
See [IR and limits](../subsystems/protocol-ir.md).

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
