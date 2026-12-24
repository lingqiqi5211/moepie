# Messages test map

The reference is 0.1.17 at `53919f2f82`. Go files below are under
`internal/gateway/`. The [Chat and Responses map](protocol-coverage.md)
tracks the other codecs. [Conversion rules](protocol-ir.md) list the fields
that change during translation. [Stream boundaries](../contracts/sse-events.md)
distinguish a normal close from an interrupted read.

The [shared HTTP scenarios](../../tests/conformance/tests/translation/messages/mod.rs)
run against both CLIs. They include `selection`, `count`, `count_history`,
`count_reset`, `history`, `loop_back`, `after_call` and `call_ids`.
[`baseline`](../../tests/conformance/tests/baseline/) also runs the original
matrix and content fixtures against both. The remaining checks run only
against the workspace CLI or pure Rust codecs. The table uses function
names or unique test prefixes in these files.

- [Request unit tests](../../tests/unit-rust/tests/messages.rs) and
  [reply unit tests](../../tests/unit-rust/tests/messages_replies.rs)
- [Request and history scenarios](../../tests/conformance/tests/translation/messages/requests.rs)
- [Provider credentials](../../tests/unit-rust/src/messages_headers.rs)
- [Calls and replay](../../tests/conformance/tests/translation/messages/tools.rs)
- [Stream endings](../../tests/conformance/tests/translation/messages/endings.rs)
- [Empty replies](../../tests/conformance/tests/translation/messages/empty.rs)

## Implementation

| Go source | Rust code and test entry points |
| --- | --- |
| `anthropic.go`, `format.go` | `moepie-protocol/src/request/messages.rs`, `request/messages/turns.rs`, `request/schema.rs`, `reply/decode/messages.rs`, `reply/encode/blocks.rs`, `reply/messages.rs`. See `turns`, `optional_fields`, `references`, `generation` and the reply checks below. |
| `ir.go` | `ir.rs` retains a stop list, cache duration, call identity, result errors and opaque reasoning. `wire.rs` keeps argument objects out of floating-point conversion. See `argument_lexemes`, `paired_results`, `loop_back` and the usage tests. |
| `chat.go`, `responses.go` | `request.rs`, `request/encode.rs`, `request/history.rs`, `reply/decode.rs` and `reply/encode.rs` reuse the first two codecs. See the shared matrix, `history`, `call_ids` and `after_call`. |
| `tool_blocks_paired.go` | `messages.rs` edits only the affected turns. Inference and counting use the same repair. See `native_repairs`, `count_history`, `orphan`. |
| `thinking_signature.go` | `reply/messages.rs` supplies missing string fields on native thinking blocks. `reply/encode/blocks.rs` writes generic thinking with an empty signature. See `native_signature_repair`, `loop_back`. |
| `betas.go` | `moepie-gateway/src/messages.rs` filters client sign-in betas and deduplicates repeated headers. See `native`. Configured additions and learned exclusions are separate work. |
| `gateway.go` | `moepie-core/src/providers.rs`, `moepie-gateway/src/{lib,access,chat,discovery,messages,diagnostics,translate}.rs`. See `selection`, `native`, `count` and `history`. |
| `sse.go`, `sniff.go`, `continuation.go` | `moepie-protocol/src/sse.rs`, `reply.rs`, `reply/decode.rs` and `moepie-gateway/src/translate.rs`. See `endings::reset`, `endings::errors` and `empty::exercise`. Resuming or retrying a generation belongs to batch 5. |

## Routes, headers and counting

| Go tests | Reference assertions | Rust checks and boundaries |
| --- | --- | --- |
| `messages_first_test.go` | Native endpoint in automatic mode, Claude preference from other clients, explicit Chat pin | `selection` checks three simultaneous endpoints and Chat plus Responses. `model_names` checks `provider.claudeModel` for endpoint selection separately from `anthropicModel` for native thinking defaults and one-hour marks. Model endpoint pins need the batch 4 catalog. No second attempt here. |
| `gateway_test.go` | Chat and Messages in both directions, discovery, errors, default thinking state, effort and fallback | `protocols::matrix`, `messages_validation`, `native`, `selection` and the native request probe. Vendor refusals belong to batch 3b, routing to batch 5. |
| `message_threads_test.go` | Reject create and continuation requests with a machine-readable code, then accept full history | `history` checks both routes, no upstream call on rejection, absent and null thread fields and the resent instructions and tool. |
| `claude_code_body_test.go` | Preserve the body during a model edit, including formatting | `native` compares request and reply bytes with one model substitution. `native_repairs` checks escaped signatures and large numbers even during repair. Agent recognition belongs to batch 3b. |
| `claude_code_headers_test.go`, `authheader_test.go` | Agent headers, beta query, both provider credentials or neither, retry and remember the accepted header | `protocols::matrix`, `native` and `count` check both `x-api-key` and Bearer on relays. `native` checks the version, beta list and replacement of client credentials. `official_messages_host_gets_only_the_provider_api_key` builds both requests for the exact official host, a lookalike and a missing key. Agent identification, query handling, single-header retry and learning belong to batch 3b. |
| `user_betas_test.go` | Client and configured betas in order, one copy each, sign-in filtering and retry after refusal | `native` covers multiple client lines with duplicates and an `oauth-` entry. Configured header lists, exceptions and refusal memory need batches 3b and 4. |
| `count_tokens_test.go` | Successful count, unsupported route vs invalid field, error type and provider prefix, `Retry-After`, transport failure, key rotation and cooldown | `count` checks the forwarded path, model, key, raw result fields, 16 estimates and 19 error responses, including parameter names that contain `count_tokens`. `count_reset` forces a socket failure. `messages_validation` and `count_uses_utf8_bytes` exercise local estimation. Privacy masking is outside the protocol layer. Key rotation and cooldown need batch 5. |
| `anthropic_shapes_test.go` | Accepted display modes and in-turn settings, retry with simpler shapes, relocate rejected system text | `history` covers ordinary system turns and `native` checks unknown fields. Remembering a provider's rejected shapes and rebuilding a request belong to batches 3b and 5. |

The `anthropic` provider value accepts a base URL, a `/v1` base or the full
`/v1/messages` URL. The short client route `/messages` uses the same handler.
Counting uses `/v1/messages/count_tokens`. It forwards the resolved model and
repaired history when a Messages endpoint exists. Without that endpoint, or
on a recognized unsupported-count response, it estimates UTF-8 bytes divided
by four. That estimate includes tool inputs and schemas, excludes image data
and is independent of billing. A transport error is a 502. A non-null
`thread` on a generation request requires resending the entire history.

## History, generation and tools

| Go tests | Reference assertions | Rust checks and boundaries |
| --- | --- | --- |
| `responses_system_turn_test.go` | Put the initial environment with instructions and subsequent changes in a user reminder | `history`, `turns` and `reminder` check adjacent messages, inline instructions and reminders between calls and results. `optional_fields` checks the reference wire behavior for an empty system string, non-text blocks, null content or text and unknown thinking or choice types. |
| `format_test.go` | Translate schemas and add a system instruction when Chat asks Messages for `json_object` | `generation` checks both Chat and Responses, with and without existing instructions. It also checks the `anthropic.go` stop list for scalar and array Chat `stop`. Retry after a format refusal belongs to batch 3b. |
| `tool_blocks_paired_test.go` | Preserve valid bytes, synthesize unanswered results, demote orphans, drop duplicates and send repaired turns for both generation and counting | `native_repairs`, `count_history`, `orphan` and the native content fixtures. The unit test compares the count and generation projections directly. |
| `anthropic_tool_pairing_test.go` | A result belongs to the preceding call batch. Keep valid out-of-order results, answer a trailing call and preserve encoded IDs | `paired_results`, `native_repairs`, `tool_ids_and_image_variants` and `count_history` exercise the shared repair. The refusing vendor in the Go fixture is simulated by inspecting the actual outbound history. |
| `chat_tool_pairing_test.go`, `chat_empty_assistant_test.go`, `split_calls_test.go`, `tool_text_after_call_test.go` | Group split calls, preserve assistant words, order results, remove silent turns and keep a real prefill | `split` checks multiple Messages calls, commentary and out-of-order answers. `interrupted` distinguishes a missing result from a real result with identical text. See also `paired_results`, `native_repairs`, `interrupted_batches`, `history_groups` and `split_batch`. See the [Gemini history checks](gemini-coverage.md#turns-files-and-calls) for Gemini input. |
| `anthropic_call_ids_test.go`, `anthropic_upstream_ids_test.go` | Safe IDs remain stable. Unsafe and reserved-prefix IDs survive a full tool round trip | `call_ids` checks the ID on a real Messages reply and on both sides of the following Chat exchange. `tool_ids_and_image_variants` checks safe, `mp_` and non-ASCII IDs with Responses input. |
| `anthropic_image_source_test.go` | Exact URL and base64 source fields on direct and moved-provider paths | `tool_ids_and_image_variants` checks both field sets. The original PNG fixture checks Chat input. Moved-provider transport belongs to the plugin layer. |
| `tool_images_test.go`, `tool_images_1861_test.go` | Preserve tool images across turns, including a Codex image-only result sent to an Anthropic plugin | `tool_ids_and_image_variants` checks a mixed text and image result through the Messages builder, Chat and Responses. `orphan` checks detached images. Plugin invocation and model capability filtering need the plugin layer and batch 4. |
| `anthropic_schema_test.go` | Object root without `anyOf`, `oneOf` or `allOf`, preserve properties, requirements and nested schemas | `object_schema_root` checks alternatives, intersections, a local reference, a nested union and parallel choice. |
| `adaptive_test.go`, `adaptive_wire_test.go`, `adaptive_output_effort_test.go` | Budget below the requested output cap, adaptive-only models and effort in output configuration | `thinking_budget` checks explicit and absent limits and version-based adaptive models. Vendor-only knobs, catalog overrides and restriction retries need batches 3b and 4. |
| `anthropic_max_tokens_test.go` | Prefer explicit client cap, then configured or catalog limit bounded by context, then default | `thinking_budget` checks client caps and resizing for a budget. The generic default is 16384. Configured and catalog output ceilings need batch 4. |
| `prompt_cache_test.go`, `anthropic_hour_marks_test.go` | Cache markers, one-hour TTL and exclusions, recovery after mark refusal | `cache_boundaries`, `selection`, `loop_back` and the native cache fixture check system, tool and last content markers. Refusal memory and retry need batches 3b and 5. |
| `claude_prompt_cache_test.go` | Stable billing-free instructions, run and tool-loop affinity, requested retention | `cache_boundaries` checks explicit retention only. Claude agent metadata and generated cache keys need batches 3b and 5. |
| `anthropic_search_test.go` | Correlate search results by ID, avoid inventing searches, render them to Responses | Hosted search execution and rendering require the search subsystem. An upstream search result prevents a false empty-reply error. No claim of search item parity. |

## Provider and client behavior outside the generic codecs

| Go tests or source | Reference behavior | Scope |
| --- | --- | --- |
| `thinking_off_test.go` | Send `between_tools` for Sonnet 5.5, omit disabled thinking for Opus 5.5, Fable and Mythos, and remove `temperature`, `top_p` and `top_k` on affected 5.x models. Leave unrelated models unchanged. | Batch 3b, including effort and output allowance adjustments and the native `adaptiveThinking` rewrite from `enabled` to `adaptive` on applicable models. |
| `billing_line.go` | Remove the changing `x-anthropic-billing-header` line for non-Claude targets to keep a stable prompt prefix. Claude Messages, subscriptions and plugins have separate handling. | Batch 3b for the provider filter. |
| `loaded_in_place_test.go` | On supporting Responses targets, introduce `additional_tools` after the discovering result without changing earlier input, tools or instructions. | Batch 3b for capability checks, placement and fallback. |
| `tool_reference_text_test.go`, `tool_reference_result_test.go` | Detect specific refusals, retry with references as text, remember the workaround selectively and preserve unrelated results. | `references` and `orphan` check ordinary conversion to named tool notices, including multiple references, existing text and detached images. Refusal detection and learning belong to batch 3b. |
| `claude_client_cache_test.go`, `claude_client_cache_boundary_test.go` | Validate client cache marks before streaming, preserve identity, prefix and earlier transcript boundaries, handle classifier traffic, dropped entries, streaming headers and usage. | Batch 3b for client header, validation and reconstruction. Batch 5 for group affinity and keepalives. Batch 6 for accounting. |
| `automode_test.go` | Limit classifier settings to the intended request, adjust effort, convey review results, betas and context updates across translation and the Claude bridge. | Batch 3b for classifier and review, batch 3c for account handling. Batch 5 for model switching. |
| `side_effort_test.go` | Validate vision and search effort, map configured levels to budgets or adaptive effort and leave an agent's own requests alone. | Catalog capabilities in batch 4. Vision and search requests, settings and provider-specific selection belong to T4-5. |

## Replies, usage and stream failures

| Go tests | Reference assertions | Rust checks and boundaries |
| --- | --- | --- |
| `translate_stream_test.go` | Choice selection, parallel and repeated IDs, streamed argument order and whole replies | Original `content::parallel`, `responses_parallel_fragments`, `interleaved`, `chat_and_responses_inline_arguments` and the first-batch choice tests. |
| `chat_from_anthropic_test.go` | Chat text arrives before the Messages upstream finishes | `endings::reset` waits for the actual first UTF-8 text before sending a terminal, canceling or breaking the upstream. |
| `anthropic_ids_test.go` | A Messages reply has a `msg_` ID, including Chat-style and missing source IDs | `message_start_reports` checks ID conversion in events and whole replies. Native IDs remain opaque. |
| `thinking_block_test.go` | A signature-only history block still has a `thinking` field set to the empty string | `loop_back` compares the entire replayed block array after both JSON and SSE replies. `issuer_is_checked_in_both_directions` in [Gemini request tests](../../tests/unit-rust/tests/gemini_requests.rs) checks isolation between Google and Anthropic. |
| `thinking_signature_test.go` | A Messages thinking block needs both text and a string signature. Keep existing signatures intact | `native_signature_repair` checks null or absent signatures, raw signed blocks and byte-split SSE. `loop_back` checks signed and redacted history. |
| `reasoning_state_anthropic_test.go`, `reasoning_state_claude_codex_test.go` | Restore multiple sealed blocks including signature-only and redacted blocks, keep state off unrelated endpoints and replay account history | `loop_back` reuses actual output items in the next request and then changes endpoint. The original native fixture checks opaque bytes. Account backends belong to batch 3c. |
| `responses_hidden_thinking_test.go` | A reasoning item following a tool leaves that tool intact, including hidden-only variants | `after_call` checks the final output order, call arguments, sealed payload and visible vs empty summary for four shapes. |
| `start_usage_test.go`, `anthropic_cache_ttl_test.go` | Prompt counts available at start, total at end, optional 5-minute and 1-hour split | `message_start_reports`, `messages_usage_excludes_hits` and `usage_includes_early_cache_counts`. The subscription decoder and cross-attempt sums need batches 3c and 6. |
| `usage_cache_split_test.go`, `usage_cache_partial_test.go`, `usage_cache_zero_split_test.go`, `usage_cache_rounds_test.go`, `usage_cache_test.go` | Absent vs zero fields, partial snapshots, reconstructed writes, totals across continuations, search and plugins | `usage_includes_early_cache_counts`, `messages_usage_excludes_hits` and `usage_snapshots` cover single-generation wire counters. Cross-round billing, pricing and durable usage need batch 6. |
| `stop_context_test.go` | Context-window exhaustion means Chat length and incomplete Responses | `usage_includes_early_cache_counts` also checks ordinary stops, `max_tokens`, `stop_sequence` and refusal. |
| `stream_uncounted_test.go`, `empty_end_test.go` | Distinguish an empty uncounted reply from a counted end after a tool and a limited or refused answer | `empty::exercise` checks Messages and Responses, including thought-only, missing, zero, nonzero, cached and native replies. Chat upstreams are exempt. Routing to another member belongs to batch 5. |
| `reasoning_uncounted_test.go`, `response_id_test.go` | Record hidden reasoning, latency and response identity on usage records | `message_start_reports` checks the wire identity. Usage records and timing calculations belong to batch 6. |
| `continuation_test.go`, `done_nospace_test.go` | Stop while the writer remains open, recognize compact framing, distinguish a cut from cancellation | `endings::reset` and `endings::errors` cover held sockets, compact `[DONE]`, CRLF and a bare last record. Continuation and cancellation accounting need batches 5 and 6. |
| `translate_severed_test.go`, `passthrough_severed_test.go` | Fail after partial data, preserve complete lines, omit partial JSON and avoid invented completions | `endings::reset` checks the live prefix and the actual final event. `endings::errors` checks buffered failure. The differential probe also cuts the socket for buffered requests. Loop detection belongs to batch 5. |
| `stream_error_shape_test.go`, `stream_failure_response_test.go` | Error strings, objects, malformed failures and a valid Responses failed event | `endings::errors`, `endings::exercise`, `only_messages_upstreams`, the shared first-batch `endings::failure` and the error probe. They check same-chunk text, credential removal, HTTP completion and absence of a success marker. |
| `notapi_test.go`, `quiet_whole_test.go`, `overflow_stream_test.go`, `thinking_streams_test.go` | Non-API replies, whole replies, overflow, held streams, fallback and provider policy | `endings::errors`, `interleaved`, the existing `initial SSE rejection` cases and probes cover media detection and failure output. Keepalives, silence deadlines and rerouting belong to batch 5. |

## Deliberate differences from 0.1.17

- `interleaved` routes each Messages argument fragment by index. A missing
  index is unambiguous only with one open call. Ignore unknown, ambiguous or
  closed indexes. The reference can append every fragment to the last call.
  In the opposite direction `mixed` checks both Chat and Responses. If text
  arrives in the middle of a tool argument object, wait for the rest of that
  object before opening the text block. The reference can lose the suffix.
- `orphan` turns unmatched results into ordinary user content on both target
  protocols. Keep the text, images and an error indication. The reference
  can emit a Responses output with no matching call. `mixed_results` keeps
  subsequent genuine Chat results paired even when an orphan occurs first.
  The reference can replace those answers with interruption notices.
- `interrupted` marks synthesized results with `is_error: true` when building
  Messages from both Chat and Responses. The reference sets the flag for
  Chat but loses it in the Responses repair. Keep real answers unmarked,
  including an answer whose text matches the interruption notice.
- `custom` keeps Chat custom declarations and raw historical input. Restore
  nested declarations as `custom` and flat ones as `function` on the return
  trip. The reference can discard the declaration or input.
- The raw argument tests preserve object key order, integers beyond floating
  point precision and decimal spelling. The gateway never converts a call's
  argument object into floating-point numbers during translation.
- The first-batch framing rules also apply here. Translate whole JSON even
  for a streaming client, consume completed snapshots once, ignore empty
  error placeholders, filter diagnostics and fail incomplete buffered replies.
  After a reset a terminal without its blank line cannot certify success.
  Stop at the first complete terminal, even if HTTP stays open. Preserve a
  refusal as a stop reason without applying the old routing refusal policy.

[Gemini conversion and signature isolation](gemini-coverage.md) belong to
batch 2b. [Interactions and written calls](textcalls-coverage.md) belong to batch 2c. Subscription
accounts and vendor exceptions need batches 3b, 3c and 4. Endpoint fallback,
retry, generated keepalives and continuation need batch 5. Billing belongs
to batch 6. The tests use local upstreams and synthetic data throughout.
