# Translating Chat and Responses

The gateway chooses a configured endpoint before translation. Prefer the
client's own protocol when both URLs exist. On a native route, edit only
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
  Only an explicit terminal event can establish success. EOF or a read failure
  cannot turn an interrupted generation into a completed response.

## What changes on translation

| Input | Effect |
| --- | --- |
| System and developer turns | Join initial instructions. After an assistant reply, later Responses instructions stay at their position as a user reminder. |
| History | Group adjacent assistant items, associate results by call ID, omit empty assistant turns and keep readable content in order. |
| Images and files | Keep image URLs and data URLs inline. Responses defaults to `auto`, Chat maps `original` to `high`. Tool-result images follow the Chat tool messages. Reject a Responses image available only by file ID before sending to Chat. Chat audio and files become attachment descriptions. No downloads. |
| Tools and output schema | Map nested and flat functions, apply allowed subsets and fold additional declarations into tools. Flatten namespaces for Chat and restore names on reply. Wrap custom input as a string argument. A client-executed tool search becomes a function and its discoveries become available tools. Missing arguments default to `{}`. |
| Generation options | Map token caps, effort, sampling, parallel calls and service tier. Chat stop sequences have no Responses equivalent. Requests to Responses set `store` to false. |
| Reasoning and cache | Preserve readable reply reasoning separately from text. The generic builders omit prior thinking, signatures, redactions and explicit cache breakpoints. Forward `prompt_cache_key`. Map effort `minimal` and `none` to `low`, `ultra` to `max`. |
| Opaque or service-specific fields | Do not forward unknown top-level fields, provider metadata, encrypted reasoning, server-side conversation handles or provider-hosted tools across protocols. Use a native endpoint for those features. |
| Reply | Return the requested model. Map limits to `length` or `incomplete`, and calls to `tool_calls` on Chat. Only the first Chat choice maps to a Responses generation. Generated item IDs and event framing can differ. |

The [stream codecs](../contracts/sse-events.md) bound each translated or
native Responses SSE record, whole JSON input to the reply codec and retained
translation state to 16 MiB per buffer. Reaching a limit interrupts the stream
or returns 502 before headers. Native Chat uses a separate [wire path](01-protocol-and-quirks.md).

Messages and Gemini can add codecs around these parts and events. Vendor
matching belongs in `quirks/`. This design covers HTTP JSON and SSE only.
