# Translating Chat, Responses and Messages

The gateway chooses a configured endpoint before translation. With automatic
selection, a Claude model uses Messages when available. Endpoint selection
checks the last path component for a `claude` or `anthropic.claude` prefix
or an embedded `.anthropic.claude`. Without that preference, use
the client's protocol, then the first configured endpoint in the order
Chat, Responses, Messages. Only one endpoint gets the request. Retry and
fallback belong to batch 5. On a native route, edit only
routing fields and known compatibility defects in wire data. A round trip
through a common schema would change large numbers, discard extensions and
break opaque history. Neither endpoint selection nor HTTP belongs in
`moepie-protocol`.

## What crosses the boundary

- A request carries instructions, ordered turns, function definitions, tool
  selection and generation options. Turns contain ordered parts. Text, images,
  function calls, results and thinking have different payloads. A cache
  breakpoint can sit on a system block, message part or tool. A signature or
  a redacted block belongs to its issuing protocol and travels separately from
  readable reasoning. Never put
  opaque reasoning into a prompt for another protocol.
- Response events describe text, reasoning, indexed calls, argument fragments,
  usage, stop reasons and terminal outcomes. A provider's item ID, call ID and
  position serve different purposes. Map fragments by position or item ID and
  keep the call ID for the next tool result. Arguments stay strings through
  partial JSON and interleaving. Usage is a snapshot. Absent cache counts
  differ from a reported zero. Reasoning tokens are part of output tokens.
- The JSON and SSE paths share the decoder for the selected provider.
  Cross-protocol requests ask for a stream, including usage for Chat. JSON
  clients collect the events. SSE
  clients receive deltas immediately, retaining only the state needed for the
  final output and usage. The gateway owns backpressure and cancellation.
  A Chat provider may close cleanly without `finish_reason` or `[DONE]`.
  Process the last record at EOF even if it has no blank line. Responses
  requires `response.completed` or `response.incomplete`. A translated
  Messages upstream requires `message_stop` or a stop reason followed by
  clean EOF. A broken read is
  always a failure before completion. An error in the same chunk as a delta
  must leave that delta visible to the client.

## What changes on translation

| Input | Effect |
| --- | --- |
| System and developer turns | Join initial instructions. After an assistant reply, later Responses instructions stay at their position as a user reminder. |
| History | Group adjacent assistant items, associate results by call ID, omit empty assistant turns and keep readable content in order. An explicit Responses `input: null` maps to an empty user message. A missing input is invalid. |
| Continuations | Forward `previous_response_id` on native Responses. Before sending to Chat, reject a nonempty handle with HTTP 400 `previous_response_not_found` so the client can resend the history. Storing and replaying turns belongs to batch 3. |
| Images and files | Keep image URLs and data URLs inline. Responses defaults to `auto`, Chat maps `original` to `high`. Tool-result images follow the Chat tool messages. Reject a Responses image available only by file ID before sending to Chat. Chat audio and files become attachment descriptions. No downloads. |
| Tools and output schema | Map nested and flat functions, apply allowed subsets and fold additional declarations into tools. Flatten namespaces for Chat and restore names on reply. Wrap custom input as a string argument. Preserve nested Chat `custom` declarations, choices and historical calls that 0.1.17 dropped. Return nested tools as `custom` calls and decode `custom.input` as fragments arrive. Flat Chat declarations keep the 0.1.17 `function` reply with JSON arguments. A client-executed tool search becomes a function and its discoveries become available tools. Missing arguments default to `{}`. |
| Generation options | Map token caps, effort, sampling, parallel calls and service tier. Chat stop sequences have no Responses equivalent. Requests to Responses set `store` to false. |
| Reasoning and cache | Preserve readable reply reasoning separately from text. Chat and Responses omit explicit cache breakpoints and generic prior thinking. The Messages exceptions are below. Forward an explicit `prompt_cache_key`. Session-based key generation belongs to batch 5. Map effort `minimal` and `none` to `low` on translation. Map `ultra` to `max` on both translated and native requests. |
| Opaque or service-specific fields | Do not forward unknown top-level fields, provider metadata, encrypted reasoning, server-side conversation handles or provider-hosted tools across protocols. Use a native endpoint for those features. |
| Reply | Return the requested model. Map limits to `length` or `incomplete`, and calls to `tool_calls` on Chat. Only the first Chat choice maps to a Responses generation. Generated item IDs and event framing can differ. |

## Messages conversion

The native wire path keeps unknown fields, signed blocks and JSON numbers.
The following rules apply when the protocols differ.

| Field | Translation |
| --- | --- |
| Instructions | Omit an empty system string and ignore non-text system blocks. Keep ordinary consecutive Messages turns separate on Chat and Responses. When folding inline system or developer turns, combine the leading environment with the instructions and merge adjacent turns as in the reference. Later reminders keep their place among user content. Messages output joins adjacent turns of the same role, combines system text into one block and omits whitespace-only text. |
| Calls | Store the original argument object as text until the final write. Preserve integer precision, key order and trailing decimal zeros. Encode IDs outside the Messages alphabet and IDs starting with `mp_` reversibly. A previous call without a current tool list gets a stub declaration with choice `none`. Flatten root schema unions to an object. Nested unions remain nested. |
| Results | Keep split calls and their replies together. Preserve tool-result images and ignore duplicate answers within a batch. Convert each `tool_reference` in a result to a line naming the available tool. Mark synthesized results with `is_error: true` on Messages, even if a real tool returned the same text elsewhere. Paired Chat and Responses outputs carry the payload without a separate error flag. An orphan becomes user content, with `[Tool error]` for a failed result. |
| Images | Map URL and base64 sources to URLs and data URLs. Image detail has no Messages field. Reject missing source data or an unsupported source variant. A Responses file ID alone cannot provide the image. |
| Thinking | Carry signed or redacted Messages replies in Responses `reasoning.encrypted_content` with the `magpie-claude1:` prefix. This is base64 framing, with no confidentiality guarantee. Restore those blocks only for Messages. Remove this wrapper when switching to native Responses. Chat carries readable reasoning only. A Messages client receiving generic reasoning gets an empty string signature. |
| Cache | Native markers stay on their blocks. When building Messages, mark the system block or last tool, and the last eligible content block. Responses to Claude requests one hour unless retention is `in_memory`. Explicit block markers can override defaults. Merging system text retains only the final explicit marker. |
| Usage | Messages reports uncached input, reads and writes separately. Add reads and writes for Chat and Responses prompt totals. Subtract those counts in the reverse direction. Preserve reported one-hour and five-minute splits where representable. Start events can report prompt counts. The final delta reports the generation totals. |
| Model names | For the native thinking default and one-hour cache eligibility, match `claude-` at the start or after `/`, `.`, `:` or `-`, ignoring ASCII case. For example, `vendor-claude-opus-5-5` keeps the client endpoint preference and qualifies for one-hour retention when the chosen endpoint is Messages. |
| Generation | Map `max_tokens`, Chat string or array `stop` to `stop_sequences`, thinking effort and JSON Schema. For Chat or Responses `json_object`, append a single-object instruction to the system prompt. Prefer `temperature` over `top_p` when building Messages without thinking. A thinking budget can map to an effort level and back to a different budget. `stop_sequence` becomes a normal end. Context-window exhaustion counts as a length limit. |
| Optional values | Ignore unknown `thinking.type` and `tool_choice.type` values. A null message body contributes no blocks and null text contributes an empty string. Unknown message roles still fail validation. |
| Unmapped content | Cross-protocol requests omit unknown blocks, documents, server tool state, deferred placeholders and hosted tool declarations without a portable schema. Unknown provider events and unsupported output blocks, including server search payloads, have no generic rendering. Use native Messages when these fields are required. |

## Reply boundaries

A provider may attach `error` to a successful event or JSON reply. Ignore
`null`, `false`, the empty string and objects whose fields are all empty.
Check both `error` and `response.error`. An explicit `error`, `response.failed`
or `response.cancelled` type, or a `failed` or `cancelled` status still ends
the reply. This deliberately extends 0.1.17's native midstream behavior to
the first event and both translation directions. The reference can retry a
non-null placeholder on the first event or reject it during translation.

Other differences from 0.1.17 concern reply boundaries. A provider that ignores
`stream: true` can still supply a whole JSON answer for translation. A final
`response.completed` snapshot can supply content missing from earlier deltas.
A buffered translation that fails after output has begun returns 502 and
withholds the partial answer. This prevents clients from treating a fragment
as a finished turn. An initial quota refusal can instead return 429.

The [stream codecs](../contracts/sse-events.md) bound each translated or
native Responses or Messages SSE record, whole JSON input to the reply codec and retained
translation state to 16 MiB per buffer. Reaching a limit produces a failure
event or returns 502 before headers. Native Chat uses a separate [wire path](01-protocol-and-quirks.md).

See the [Messages test map](messages-coverage.md) for deliberate differences
and later work. Vendor matching belongs in `quirks/`. This design covers
HTTP JSON and SSE only.
