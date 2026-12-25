# Holding upstream replies (5d-2)

This is a test plan for `53919f2f82` (0.1.17). Rust names below are planned tests in `tests/unit-rust/tests/hold.rs` and `hold/`. No request path uses the proposed module yet. Go names are relative to `internal/gateway/` and omit `_test.go`.

## Interfaces shared with other crates

`moepie-core::outage::{fault, event_fault}` expose the effective status and optional refusal detail. Keep vendor policy and error parsing in core. Check prior output in the gateway before acting on a filter stop. Preserve the original HTTP status, retry headers and body for 5d-5. Internal markers stay off the client wire.

The gateway contract uses `moepie_protocol::ir::Usage` on both early failure and completion. At `edc220276` the parser `reply::usage::read` is crate-private. `reply::decode::messages::Decoder::message_usage` also keeps partial counters across events, ignores zero-filled deltas and adds cache counts only to the reported snapshot. `Usage::update` alone does not implement these rules. The public translation API returns encoded bytes and does not expose these counters.

A protocol-owned accumulator with `update(&mut self, protocol: Protocol, counters: &Value)` and `snapshot(&self) -> Usage` would let the gateway observe native and refused replies without translating them or duplicating billing rules. Feed the provider's usage object from `usage`, `message.usage`, `response.usage` or `usageMetadata`. Keep it alive for one attempt only.

## Go tests and ownership

| Source and test files | Behavior to check | Planned Rust test or owner |
| --- | --- | --- |
| `fallback.go` 2452–4680, `retry`, `carried_error`, `stream_frame_status`, `stream_error_open` | A successful HTTP status can carry an error. Recognize the named status, `finish_reason` error and empty completion before committing, even if the connection stays open. | `early_error`, `open_error`, `empty_end`. Core owns status inference. |
| `quiet_whole` (HeldUnsure cases), `overload`, `done_nospace` | Sniff split SSE prefixes despite missing or misleading types. Hold metadata, preserve the prefix on release, distinguish a terminal event from a disconnect. | `sniff_and_release`, `early_error`, `stream_end` |
| `empty_end`, `thinking_only_error` | Check all four protocols, stream and JSON, prompt-only usage, reasoning-only output, tool calls, length stops and last-member empty turns. | `empty_end`, `last_member` |
| `refusal`, `refusal_buffered`, `refusal_thinking`, `thinking_streams` | Hold metadata or reasoning when requested, release reasoning on the last route, keep a real answer intact. | `held_thinking`, `last_member`. 5d-5 supplies member policy and tracks trust across calls. |
| `refusal_whole`, `refusal_error`, `refusal_details`, `refusal_forbidden`, `refusal_nim` | Preserve refusal details and usage. Distinguish a quoted phrase from an error, including an error split after output. | `refusal_facts`, `after_text`. See [core coverage](outage-coverage.md) for vendor recognition. |
| `refusal_accounts`, `refusal_retries` | Pick the next account, enforce retry count and choose the final reply. | 5d-5 |
| `codex_compact_whole` | A cut summary cannot commit partial output. | `whole_cut`, `hold_limit`. Account backend and local compaction belong to 3c-4, route selection to 5d-5. |
| `fallback`, `fallback_every`, `fallback_group`, `fallback_plans`, `fallback_unpicked` | Escaped error text, provider eligibility, fallback order, key changes, rests and the last error. | 5c for error facts, 5d-4 for candidates, 5d-5 for retry decisions and delivery. |
| `ttft.go`, `ttft`, `held_speed`, `reasoning_speed` | Time first content and text separately, ignore metadata, distinguish bursts, leave whole JSON untimed and stop measuring at the end of the reply. | `first_token_kinds`, `burst_timing`, `finish_once`. 5d-5 aggregates tries, 3c-4 wires the Codex backend. |
| `first_token`, `provider_first_token`, `group_defaults`, `slow_probe`, `slow_rest` | Timeout before the first token, distinguish cancellation from a slow start. | `silent_timeout`. Policy precedence, probes and rests belong to 5a, 5b and 5d-5. |
| `quiet_keepalive`, `held_keepalive`, `attachments` (HeldGeminiStreamSendsNoComment), `queue_keepalive` | Limit comments before and during a reply, exempt Gemini, report a final failure in the opened stream and handle cancellation. | `quiet_stream`, `committed_error`, `finish_once`. Waiting before upstream headers and between tries belongs to 5d-5. |
| `whole_stream.go`, `quiet_whole`, `chat_call_name` | After keepalive, deliver JSON as one stream. Check stop details, item IDs, citations, missing call names and invalid replies. | `whole_after_keepalive`. Protocol repairs stay with the codecs. |
| `kept_error.go`, `kept_error`, `overflow_stream`, `stream_error_passing` | Retain original error bytes, status, numeric codes, unknown fields and uncapped retry headers. | `failure_bytes`. Final error rewriting, overflow mapping and retry caps belong to 3b-2 and 5d-5. |
| `stream_error_shape`, `stream_failure_response`, `stream_error_model` | A late error must be visible in the stream without a false success. | `committed_error`, `stream_end`. Client model naming belongs to 5d-5. |
| `refusal_handover.go`, `refusal_handover` | After visible reasoning only, splice Chat once through `[DONE]`, close and renumber Messages blocks, continue Responses item and sequence numbers. Cover two handovers, hyphenated filters, no successor, prior text and Gemini exclusion. | `splice_reasoning`, `after_text`. 5d-5 supplies the next attempt. |
| `loop_guard.go`, `loop_guard` | Repeated paragraphs and run-on text, reasoning vs answer in all four protocols, 256 units with at most 24 distinct, skip nonverbal units and arguments, ordinary long replies, disabled guard, no replay after text. | `loop_window`, `run_on`, `loop_after_text`. Backend wiring and retry count belong to 5d-5. |
| `tool_loop.go`, `tool_loop` | Repeated tool results across turns. | 5d-3 |

## Additional checks

- `split_matrix` compares classification and exact bytes for one byte, one event and pseudorandom chunks (seed `0x5d02`) across Chat, Messages, Responses and Gemini. Compare the same fixtures against the Go `holdWriter` separately.
- `large_success` and `hold_limit` check bounded inspection on success, error body capture after failure and the buffer ceiling.
- `finish_once` and `silent_timeout` exercise cancellation before polling, slow readers, upstream disconnect, silence and normal completion with paused Tokio time. Check usage, elapsed time, outcome and release of the upstream reader.
