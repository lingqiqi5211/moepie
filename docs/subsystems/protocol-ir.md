# Translating Chat, Responses, Messages and Gemini

The gateway chooses a configured endpoint before translation. With automatic
selection, a Claude model uses Messages when available. Endpoint selection
checks the last path component for a `claude` or `anthropic.claude` prefix
or an embedded `.anthropic.claude`. Without that preference, use
the client's protocol, then the first configured endpoint in the order
Chat, Responses, Messages, Gemini. A Gemini `generateContent` request
prefers Chat unless it carries `generationConfig.imageConfig`.
`streamGenerateContent` prefers Gemini with or without `alt=sse`.
Only one endpoint gets the request. Retry and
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
  clean EOF. A Gemini generation with candidates needs a nonempty
  `finishReason`. Wait for EOF to receive trailing usage. A broken read is
  always a failure before completion. An error in the same chunk as a delta
  must leave that delta visible to the client.

## Responses history

`moepie-gateway` restores a known `previous_response_id` before request
parsing, model lookup and translation. `moepie-protocol::continuation` owns
only the wire operations. A string becomes a user message. Array elements
retain their JSON values, including number spellings. The next input consists
of earlier inputs and outputs followed by the new items. Instructions,
tools and other options come from the current request. This ordering lets
future privacy filtering cover both restored and fresh text while the cache
keeps the original client input.

Each listener keeps a memory-only LRU, shared by loopback peers and keyed by
address for other peers. The current access guard only admits local callers.
A record expires six hours after creation. The 256 MiB budget charges shared
segments until their last reference leaves the cache, plus the IDs, references
and entry overhead. Skip new contributions over 128 MiB and captures over
64 MiB. Only a 200 response with an ID and a successful or incomplete end
can supply a handle. Prefer output from the terminal snapshot and otherwise
rebuild it from indexed `response.output_item.done` events. `store: false`
can read history but never adds a record or uses a native delta.

OpenAI, Azure and Ark `/api/v3` also get a local copy. For the same provider
and key with an unchanged input count, the gateway can send the provider's
own ID and the fresh suffix. A 400, 404 or 422 mentioning a lost previous
response triggers one full request to that endpoint. An unknown ID passes
through on native Responses. Other protocols return 400 with
`previous_response_not_found` before dispatch. The [coverage table](continuation-coverage.md)
links the HTTP and [socket](../contracts/sse-events.md#responses-websocket) checks.

## What changes on translation

| Input | Effect |
| --- | --- |
| System and developer turns | Join initial instructions. After an assistant reply, later Responses instructions stay at their position as a user reminder. |
| History | Group adjacent assistant items, associate results by call ID, omit empty assistant turns and keep readable content in order. An explicit Responses `input: null` maps to an empty user message. A missing input is invalid. |
| Continuations | Restore known handles before translation. Never silently discard an unknown handle on a translated route. |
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
| Unmapped content | Cross-protocol requests omit unknown blocks, documents, server tool state, deferred placeholders and hosted tool declarations without a portable schema. Unknown provider events and unsupported output blocks have no generic rendering. The Gemini path below also translates image blocks and web search results. |

## Gemini conversion

`GET /v1beta/models` advertises the three generation methods. In a request
path the final colon separates method and model. Keep any earlier colon in
the model. A Gemini upstream receives `:streamGenerateContent?alt=sse` with
the model in the URL and the provider key in `x-goog-api-key`. Strip one
leading `models/` from the upstream name and encode embedded slashes.
`:countTokens` estimates the decoded text locally, even for an unknown model.
It accepts `contents` or `generateContentRequest`, includes instructions,
tool names, arguments, results and declarations, and divides UTF-8 bytes by
four with integer truncation. It never makes a provider request.

The native Gemini stream preserves the request bytes when no repair is needed.
Drop top-level `model` and `stream`, convert SDK snake case to camel case,
normalize base64 in `inlineData`, and supply missing result names. Leave
application keys in `args`, `response`, schemas and `labels` alone. A
non-streaming Gemini request goes through the translator even when the
provider speaks Gemini. It assembles one candidate from an upstream stream.

| Field | Translation |
| --- | --- |
| History | Read text from `systemInstruction`. Treat `model` and `assistant` as assistant roles. Send a function response as user content even when it arrived as a model part. Keep tool answers apart from user commentary. Rebuilt Gemini histories start and finish with user turns, adding a continuation or summary request when necessary. |
| Calls | Reserve explicit call and result IDs across all turns. Generate `call_g_1`, `call_g_2` and so on for missing call IDs. Match unnamed IDs by function name in arrival order. Use the call's name for an unnamed result, falling back to `tool`. Keep a single result and its images per call, allow reuse in a later batch and fill actual gaps with an interruption message. Emit whole argument objects with the original number spelling and key order. |
| Results and files | Unwrap a sole `output` or `error`, keep other JSON as text and append readable result parts. Render inline images as data URLs and remote images as URLs. Send result images after `functionResponse` on Gemini, after the tool messages on Chat and inside the result on Messages and Responses. Use attachment descriptions where file bytes have no portable representation. The gateway never fetches a URI. |
| Tools | Convert declarations to `parametersJsonSchema`. For incoming Gemini `parameters`, lowercase schema types, map `nullable` to `x-nullable` and omit `example` and `propertyOrdering` at schema positions. `ANY` and `VALIDATED` apply nonempty allowlists. A single allowed `ANY` name selects a function. A required list leaving no function or search fails before translation. `AUTO` and `NONE` ignore the list. |
| Google tools | Rebuilt requests prefer enabled function declarations. Otherwise emit `googleSearch` when requested and keep Google tools such as `urlContext` and `codeExecution` on non-image Gemini models. A native stream preserves mixed tool declarations. Translate executable code and its result to fenced text. Map search queries and web hits to grounding metadata, URL citations or search items where available. |
| Generation | Translate output limits, temperature, top-p, stops and JSON response formats. Gemini-only options such as `topK`, `seed`, penalties, `imageConfig` and speech settings survive a rebuild to Gemini. Omit `candidateCount`. Image generation models get `TEXT` and `IMAGE`. Other protocols cannot represent every Gemini option. |
| Thinking | Read the named level first. A negative budget means medium, zero requests no effort. Positive budgets through 4096, 12000 and 24000 map to low, medium and high, larger budgets to xhigh. Gemini 3 and later take levels. A medium request on Gemini 3 Pro becomes high. Older models use budgets of 4096, 10000, 24000 or 32000. Explicit off from Chat or Responses uses 0 on 2.5 Flash and 128 on 2.5 Pro. |
| Output | Keep readable thoughts separate. Omit draft images marked `thought`. Keep the client model, response ID when available and the order of visible images and calls. `MAX_TOKENS` maps to a limit. Safety reasons map to a refusal. Reverse translation emits `STOP`, `MAX_TOKENS` or `SAFETY`. |
| Usage | Prompt includes cache reads. Output includes candidates plus thoughts. In the other direction subtract reasoning from output without underflow and expose it separately as `thoughtsTokenCount`. `totalTokenCount` includes thoughts once. |

### Gemini signatures

Keep `thoughtSignature` on its original text or call part for Gemini.
Do not send a text signature to another protocol or treat a Gemini thought
as a signed Messages block. When translating a call for a client that only
returns a call ID, append `__tsk16__` and a content key. The key is the
unpadded base64url encoding of the first 12 bytes of the SHA-256 digest of
the original signature string. `moepie-core` stores the exact string under
`gemini-signatures/<key>` beside the CLI config. It refreshes files on use
and checks up to 4096 entries for expired files at most hourly on new writes.
The normal retention period is 90 days. `moepie-protocol` verifies the key
and uses callbacks for storage.

If storage fails, append `__tsN__` plus unpadded base64url of the decoded
bytes, or `__tsrN__` plus unpadded base64url of the opaque string. `N` is
the encoded length. Also read the old lengthless inline forms. A mismatched
length or missing or altered file leaves the full ID unsigned. Every
translation restores verified call and result IDs together. Native Chat
also removes verified suffixes. Native Messages and Responses pass the IDs
through unchanged. Only Gemini receives a recovered signature. On Gemini
an unsigned group of calls gets
`skip_thought_signature_validator`. Do not invent signatures on the siblings
of a signed call. No Anthropic signature can satisfy this check.

## Google Interactions

`POST /v1beta/interactions` accepts a model and the full conversation in
`input`. Strip `models/` once for dispatch and echo the client's model in
the response. The adapter builds `generateContent` or `streamGenerateContent`
and calls the Gemini handler in process. This also applies Gemini's guards,
endpoint selection, tool result naming and failure handling to other providers.
No interaction is saved. `store: true` alone has no effect. Reject a nonempty
`previous_interaction_id`, `continuation_token` or `agent`, and reject
`background: true` before dispatch.

- Convert strings, role turns and typed steps to ordered parts. Keep function
  IDs and signed thoughts on their own parts. Retain the JSON tokens of tool
  arguments and group results separately from the next user message.
- Join system text, map generation and safety settings and convert function,
  Google Search, URL context and code execution declarations. A choice in
  `generation_config` takes precedence over the top-level `tool_choice`.
  `allowed_tools` defaults to `ANY`. A schema requests JSON. A format array
  can specify text, MIME type, schema and image settings.
- Convert the first candidate to `model_output`, `thought` and `function_call`
  steps. Combine adjacent text in a buffered step. Expose summaries only for
  `thinking_summaries: "auto"`. Keep signatures even without a summary. Map
  inline images to data and remote images to URIs. Use the last usage snapshot.
  A missing total is the sum of input, output, thought and tool-use tokens.
  Cached tokens are already included in the input count.

## Calls written in model text

The HTTP gateway takes tool names from the native declaration list or the
translated request. With no names, it installs no filter. The same parser
handles Hermes JSON, named and equals-style parameter tags, GLM key/value
pairs, plain and namespaced invokes inside wrappers, and DSML with mixed
pipe widths. Each name must match exactly. Preserve the spelling and order
of JSON arguments, including large integers and decimals. Leave unknown
names, malformed objects, quoted examples and Markdown code in the text.

On translation, inspect visible text between decoding and encoding. This
lets the normal encoder apply aliases, custom input and the client's stop
convention. Native replies keep their own event structure. A real tool call
takes precedence. Remove empty wrappers without creating a second call.
Once a model starts writing a fictitious result, ignore subsequent invocations
that depend on it. See [stream behavior](../contracts/sse-events.md) and the
[Go test map](textcalls-coverage.md).

`drop_pseudo_calls` is a separate history repair for the Antigravity adapter.
It requires a complete call, an offered name, an assistant turn containing
only text or thinking and a repeated `result` in the answer. Normal HTTP
conversion leaves such history intact.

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
native Responses, Messages or Gemini SSE record, whole JSON input to the reply codec and retained
translation state to 16 MiB per buffer. Reaching a limit produces a failure
event or returns 502 before headers. Native Chat uses a separate [wire path](01-protocol-and-quirks.md).

See the [Messages test map](messages-coverage.md) and [Gemini test map](gemini-coverage.md) for deliberate differences
and later work. Vendor matching belongs in `quirks/`. This design covers
HTTP JSON and SSE only.
