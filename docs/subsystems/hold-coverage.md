# Holding upstream replies (5d-2)

Comparison with `53919f2f82` (0.1.17). Rust test names below are in `tests/unit-rust/tests/hold.rs` and `hold/`. The module is not wired into any request path. Go names are relative to `internal/gateway/` and omit `_test.go`.

## Interfaces shared with other crates

`moepie-core::outage::{fault, event_fault}` expose the effective status and optional refusal detail. Keep vendor policy and error parsing in core. Check prior output in the gateway before acting on a filter stop. Preserve the original HTTP status, retry headers and body for 5d-5. Internal markers stay off the client wire.

`moepie_protocol::reply::UsageAccumulator` is shared by the protocol decoders and the gateway. Feed each attempt's `usage`, `message.usage`, `response.usage` or `usageMetadata` object before handling a stop or refusal.

## Go tests and ownership

| Source and test files | Behavior to check | Rust test or owner |
| --- | --- | --- |
| `fallback.go` 2452–4680, `retry`, `carried_error`, `stream_frame_status`, `stream_error_open` | A successful HTTP status can carry an error. Recognize the named status, `finish_reason` error and empty completion before committing, even if the connection stays open. | `failure_bytes_and_refusal_facts` checks named HTTP status. `open_error_and_large_success`, `empty_open_and_prompt_only`, `empty_summary_after_output` cover open errors and completions. Core owns status inference. |
| `quiet_whole` (HeldUnsure cases), `overload`, `done_nospace` | Sniff split SSE prefixes despite missing or misleading types. Hold metadata, preserve the prefix on release, distinguish a terminal event from a disconnect. | `split_matrix`, `failure_bytes_and_refusal_facts`, `stream_end` |
| `empty_end`, `thinking_only_error` | Check empty stream and JSON replies in all four protocols. Chat also covers prompt-only usage on both wires, plus reasoning, tool calls, length stops and last-member empty turns on SSE. | `empty_end`, `empty_open_and_prompt_only`, `held_thinking_last_member_and_after_text` |
| `refusal`, `refusal_buffered`, `refusal_thinking`, `thinking_streams` | Hold metadata or reasoning when requested, release reasoning on the last route, keep a real answer intact. | `held_thinking_last_member_and_after_text`, `buffered_metadata_keeps_the_prefix`. 5d-5 supplies member policy and tracks trust across calls. |
| `refusal_whole`, `refusal_error`, `refusal_details`, `refusal_forbidden`, `refusal_nim` | Preserve refusal details and usage. Distinguish a quoted phrase from an error, including an error split after output. | `failure_bytes_and_refusal_facts`, `quoted_error_is_text`, `late_errors_keep_the_wire`. See [core coverage](outage-coverage.md) for vendor recognition. |
| `refusal_accounts`, `refusal_retries` | Pick the next account, enforce retry count and choose the final reply. | 5d-5 |
| `codex_compact_whole` | A cut summary cannot commit partial output. | `whole_cut_and_hold_limit`. Account backend and local compaction belong to 3c-4, route selection to 5d-5. |
| `fallback`, `fallback_every`, `fallback_group`, `fallback_plans`, `fallback_unpicked` | Escaped error text, provider eligibility, fallback order, key changes, rests and the last error. | 5c for error facts, 5d-4 for candidates, 5d-5 for retry decisions and delivery. |
| `ttft.go`, `ttft`, `held_speed`, `reasoning_speed` | Time first content and text separately, ignore metadata, distinguish bursts, leave whole JSON untimed and stop measuring at the end of the reply. | `first_token_kinds_and_burst_timing`, `finish_once`, `whole_terminal_has_one_tail_budget`. 5d-5 aggregates tries, 3c-4 wires the Codex backend. |
| `first_token`, `provider_first_token`, `group_defaults`, `slow_probe`, `slow_rest` | Timeout before the first token, distinguish cancellation from a slow start. | `quiet_stream_silent_timeout_and_committed_error`, `detected_stream_restores_deadlines` and `finish_once`. Policy precedence, probes and rests belong to 5a, 5b and 5d-5. |
| `quiet_keepalive`, `held_keepalive`, `attachments` (HeldGeminiStreamSendsNoComment), `queue_keepalive` | Limit comments before and during a reply, exempt Gemini, report a final failure in the opened stream and handle cancellation. | `quiet_stream_silent_timeout_and_committed_error`, `finish_once`. Waiting before upstream headers and between tries belongs to 5d-5. |
| `whole_stream.go`, `quiet_whole`, `chat_call_name` | After keepalive, deliver JSON as one stream. Check stop details, item IDs, citations, missing call names and invalid replies. | `whole_after_keepalive`. Protocol repairs stay with the codecs. |
| `kept_error.go`, `kept_error`, `overflow_stream`, `stream_error_passing` | Retain original error bytes, status, numeric codes, unknown fields and uncapped retry headers. | `failure_bytes_and_refusal_facts`. Final error rewriting, overflow mapping and retry caps belong to 3b-2 and 5d-5. |
| `stream_error_shape`, `stream_failure_response`, `stream_error_model` | A late error must be visible in the stream without a false success. | `late_errors_keep_the_wire`, `cut_continues_response_identity` and `stream_end` cover original errors, synthesized Responses failures and Chat cuts. Client model naming belongs to 5d-5. |
| `refusal_handover.go`, `refusal_handover` | After visible reasoning only, splice Chat once through `[DONE]`, close and renumber Messages blocks, continue Responses item and sequence numbers. Cover two handovers, hyphenated filters, no successor, prior text and Gemini exclusion. | `splice_reasoning`, `splice_messages_closes_each_open_block_once`, `splice_skips_closed_blocks`, `framework_only_handover`, `splice_responses_sequences`, `held_thinking_last_member_and_after_text`. 5d-5 supplies the next attempt. |
| `loop_guard.go`, `loop_guard` | Repeated paragraphs and run-on text, reasoning vs answer in all four protocols, 256 units with at most 24 distinct, skip nonverbal units and arguments, ordinary long replies, disabled guard, no replay after text. | `loop_window`, `run_on`, `loop_after_text`, `reasoning_loop_without_handover_budget`. Backend wiring and retry count belong to 5d-5. |
| `tool_loop.go`, `tool_loop` | Repeated tool results across turns. | 5d-3 |

## Additional checks

- `split_matrix` compares classification and exact bytes for one byte, one event and pseudorandom chunks (default seed `0x5d02`, override with decimal `MOEPIE_HOLD_SEED`) across Chat, Messages, Responses and Gemini. These include CRLF, named events and prompt feedback. The Go capture below has a separate fixture set.
- `named_chat_and_gemini_content`, `named_stream_failures`, `placeholder_fields_are_not_content` and `zero_byte_event_stream` cover named events, empty fields and declared SSE with no bytes.
- `truncated_stream_is_not_json` checks a cut prefix, whitespace and malformed JSON under an SSE header across all four protocols. Valid JSON with that header still passes as JSON. `truncated_first_data_line_is_a_cut` also covers comments alone, empty data, a partial JSON value or terminator, and a complete final payload without a blank line.
- `silent_json_headers_count_as_started` checks `fallback.go` 2653–2656, 3554–3586 and 3646–3648. A 200 JSON header sets `whole`, so `started()` disables the first-token timeout before any bytes arrive. An actual SSE prefix restores the deadline in `detected_stream_restores_deadlines`.
- `large_chat_status`, `large_gemini_refusal`, `open_error_and_large_success` and `whole_cut_and_hold_limit` check bounded inspection on success, error body capture after failure and the buffer ceiling.
- `tool_result_content_can_be_an_object`, `compaction_can_carry_a_string`, `irrelevant_shapes_do_not_hide_errors` and `mixed_choices_keep_status_and_usage` cover heterogeneous blocks, misplaced fields and mixed arrays. Borrow generated strings above 1 MiB. A nonempty string in a compaction item counts as output even without ordinary text. In `fallback.go` 4418–4452 that string makes `json.Unmarshal` fail and bypasses the empty check. Here the original reply passes and accounting and error checks still run.
- `wrapped_gemini_usage_and_bytes` and `wrapped_gemini_faults_and_empty` exercise both size paths. Pass the inner `response` to both whole-reply fault and empty checks, while collecting counters from both levels. This intentionally recognizes wrapped refusals, errors and empty results that the flat `readWhole` shape missed.
- `loopback_cancel_and_cut` uses a real loopback connection. `finish_once` and `quiet_stream_silent_timeout_and_committed_error` exercise cancellation before polling, slow readers, upstream disconnect, silence and normal completion with paused Tokio time. Check usage, elapsed time, outcome and release of the upstream reader.

## Differential fixtures

`go_hold_writer` reads `hold/go-53919.json`. Each row is a single write into `newHoldWriter(recorder, true)` with `streams`, `emptyFails` and an unsent `keptAlive` for the specified protocol. Call `WriteHeader(200)`, `Write`, `settle`, then `release` only on success. Cases 6–7 use JSON, 10 sets `wantWhole`, 11 omits Content-Type, and the others use SSE. Compare release, category, effective status and recorder bytes.

Case 5 includes a Responses filter stop after text followed by another terminal event. Forward both unchanged. Dropping the body after receiving a terminal record counts as completion, not cancellation. A relay may leave the socket open. For both held and passing streams, allow five seconds total after the first terminal record, including trailing usage. `passing_tail_budget_does_not_restart` and `slow_reader_keeps_ready_tail` check that backpressure still permits draining immediately ready chunks without restarting the timer. After expiry a passing reader polls at most 4096 more chunks to bound an always-ready relay. Freeze elapsed time at the terminal record. Also give an uncommitted native refusal stop up to five seconds in total to collect final usage and the terminator. Explicit errors never wait for a tail.

Case 11 differs for Chat, Messages, Responses and Gemini: the isolated Go writer immediately passed untyped bytes before keepalive. The hold stage must also serve untyped providers before that point, so it sniffs the prefix and rejects the same 429 event without emitting any reply bytes. The original four observations are retained unchanged.

## Request integration

Share one `KeepAlive` across attempts. `silent_responses_release_across_attempts` and `quiet_counts_from_last_delivery` measure four minutes from the request start until a Responses event is delivered, then from the most recent delivery carried by the splice. Keepalive comments do not reset this clock. The quiet limit still precedes a longer first-token wait (`fallback.go` 3075, 3227–3235). `quiet_drains_received_chunk` checks that a failure already in the same chunk can still reject the attempt.

`suppressed_start_never_commits` records an intentional difference from 0.1.17. On a continuation the duplicate opening record is suppressed. Releasing zero bytes would lose the chance to retry without giving the client an event, so the quiet deadline requires a forwardable record.

`late_failure_keeps_sequence_and_original_evidence` checks native Responses errors and refusals on a continuation. Only the client copy is renumbered. `loop_and_filter_use_one_sequence_each` covers synthesized loop errors and native filter stops. Handovers return immediately, so usage sent only after that stop can be absent. The caller owns the retry budget.
