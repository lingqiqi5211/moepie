# Holding upstream replies (5d-2)

Comparison with `53919f2f82` (0.1.17). Rust test names below are in `tests/unit-rust/tests/hold.rs` and `hold/`. The module is not wired into any request path. Go names are relative to `internal/gateway/` and omit `_test.go`.

## Interfaces shared with other crates

`moepie-core::outage::{fault, event_fault}` expose the effective status and optional refusal detail. Keep vendor policy and error parsing in core. Check prior output in the gateway before acting on a filter stop. Preserve the original HTTP status, retry headers and body for 5d-5. Internal markers stay off the client wire.

`moepie_protocol::reply::UsageAccumulator` is shared by the protocol decoders and the gateway. Feed each attempt's `usage`, `message.usage`, `response.usage` or `usageMetadata` object before handling a stop or refusal.

## Go tests and ownership

| Source and test files | Behavior to check | Rust test or owner |
| --- | --- | --- |
| `fallback.go` 2452–4680, `retry`, `carried_error`, `stream_frame_status`, `stream_error_open` | A successful HTTP status can carry an error. Recognize the named status, `finish_reason` error and empty completion before committing, even if the connection stays open. | `split_matrix`, `open_error_and_large_success`, `empty_end`. Core owns status inference. |
| `quiet_whole` (HeldUnsure cases), `overload`, `done_nospace` | Sniff split SSE prefixes despite missing or misleading types. Hold metadata, preserve the prefix on release, distinguish a terminal event from a disconnect. | `split_matrix`, `failure_bytes_and_refusal_facts`, `stream_end` |
| `empty_end`, `thinking_only_error` | Check all four protocols, stream and JSON, prompt-only usage, reasoning-only output, tool calls, length stops and last-member empty turns. | `empty_end`, `held_thinking_last_member_and_after_text` |
| `refusal`, `refusal_buffered`, `refusal_thinking`, `thinking_streams` | Hold metadata or reasoning when requested, release reasoning on the last route, keep a real answer intact. | `held_thinking_last_member_and_after_text`, `buffered_metadata_keeps_the_prefix`. 5d-5 supplies member policy and tracks trust across calls. |
| `refusal_whole`, `refusal_error`, `refusal_details`, `refusal_forbidden`, `refusal_nim` | Preserve refusal details and usage. Distinguish a quoted phrase from an error, including an error split after output. | `failure_bytes_and_refusal_facts`, `held_thinking_last_member_and_after_text`. See [core coverage](outage-coverage.md) for vendor recognition. |
| `refusal_accounts`, `refusal_retries` | Pick the next account, enforce retry count and choose the final reply. | 5d-5 |
| `codex_compact_whole` | A cut summary cannot commit partial output. | `whole_cut_and_hold_limit`. Account backend and local compaction belong to 3c-4, route selection to 5d-5. |
| `fallback`, `fallback_every`, `fallback_group`, `fallback_plans`, `fallback_unpicked` | Escaped error text, provider eligibility, fallback order, key changes, rests and the last error. | 5c for error facts, 5d-4 for candidates, 5d-5 for retry decisions and delivery. |
| `ttft.go`, `ttft`, `held_speed`, `reasoning_speed` | Time first content and text separately, ignore metadata, distinguish bursts, leave whole JSON untimed and stop measuring at the end of the reply. | `first_token_kinds_and_burst_timing`, `finish_once`. 5d-5 aggregates tries, 3c-4 wires the Codex backend. |
| `first_token`, `provider_first_token`, `group_defaults`, `slow_probe`, `slow_rest` | Timeout before the first token, distinguish cancellation from a slow start. | `quiet_stream_silent_timeout_and_committed_error`. Policy precedence, probes and rests belong to 5a, 5b and 5d-5. |
| `quiet_keepalive`, `held_keepalive`, `attachments` (HeldGeminiStreamSendsNoComment), `queue_keepalive` | Limit comments before and during a reply, exempt Gemini, report a final failure in the opened stream and handle cancellation. | `quiet_stream_silent_timeout_and_committed_error`, `finish_once`. Waiting before upstream headers and between tries belongs to 5d-5. |
| `whole_stream.go`, `quiet_whole`, `chat_call_name` | After keepalive, deliver JSON as one stream. Check stop details, item IDs, citations, missing call names and invalid replies. | `whole_after_keepalive`. Protocol repairs stay with the codecs. |
| `kept_error.go`, `kept_error`, `overflow_stream`, `stream_error_passing` | Retain original error bytes, status, numeric codes, unknown fields and uncapped retry headers. | `failure_bytes_and_refusal_facts`. Final error rewriting, overflow mapping and retry caps belong to 3b-2 and 5d-5. |
| `stream_error_shape`, `stream_failure_response`, `stream_error_model` | A late error must be visible in the stream without a false success. | `quiet_stream_silent_timeout_and_committed_error`, `stream_end`. Client model naming belongs to 5d-5. |
| `refusal_handover.go`, `refusal_handover` | After visible reasoning only, splice Chat once through `[DONE]`, close and renumber Messages blocks, continue Responses item and sequence numbers. Cover two handovers, hyphenated filters, no successor, prior text and Gemini exclusion. | `splice_reasoning`, `splice_messages_closes_each_open_block_once`, `splice_responses_sequences`, `held_thinking_last_member_and_after_text`. 5d-5 supplies the next attempt. |
| `loop_guard.go`, `loop_guard` | Repeated paragraphs and run-on text, reasoning vs answer in all four protocols, 256 units with at most 24 distinct, skip nonverbal units and arguments, ordinary long replies, disabled guard, no replay after text. | `loop_window`, `run_on`, `loop_after_text`. Backend wiring and retry count belong to 5d-5. |
| `tool_loop.go`, `tool_loop` | Repeated tool results across turns. | 5d-3 |

## Additional checks

- `split_matrix` compares classification and exact bytes for one byte, one event and pseudorandom chunks (seed `0x5d02`) across Chat, Messages, Responses and Gemini. Compare the same fixtures against the Go `holdWriter` separately.
- `open_error_and_large_success` and `whole_cut_and_hold_limit` check bounded inspection on success, error body capture after failure and the buffer ceiling.
- `loopback_cancel_and_cut` uses a real loopback connection. `finish_once` and `quiet_stream_silent_timeout_and_committed_error` exercise cancellation before polling, slow readers, upstream disconnect, silence and normal completion with paused Tokio time. Check usage, elapsed time, outcome and release of the upstream reader.

## Differential fixtures

`go_hold_writer` reads `hold/go-53919.json`. Each row is a single write into `newHoldWriter(recorder, true)` with `streams`, `emptyFails` and an unsent `keptAlive` for the specified protocol. Call `WriteHeader(200)`, `Write`, `settle`, then `release` only on success. Cases 6–7 use JSON, 10 sets `wantWhole`, 11 omits Content-Type, and the others use SSE. Compare release, category, effective status and recorder bytes.

Case 5 includes a Responses filter stop after text followed by another terminal event. Forward both unchanged. Dropping the body after receiving a terminal record counts as completion, not cancellation. A relay may leave the socket open. Stop waiting after five seconds of silence past a terminal record; give an uncommitted native refusal stop up to five seconds in total to collect final usage and the terminator. Explicit errors never wait for a tail.

Case 11 differs for Chat, Messages, Responses and Gemini: the isolated Go writer immediately passed untyped bytes before keepalive. The hold stage must also serve untyped providers before that point, so it sniffs the prefix and rejects the same 429 event without emitting any reply bytes. The original four observations are retained unchanged.

## Resume here

All 22 implementation mutations were detected. The workspace suites and baseline checks passed on Windows and Linux. After boxing `Held::Failed` to keep the success path small, both platforms passed formatting, workspace Clippy and all 22 focused tests. Next: independent 5d-2 acceptance. Request wiring stays with 5d-5.
