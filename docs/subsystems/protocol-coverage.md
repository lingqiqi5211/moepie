# Chat and Responses test map

Reference revision `53919f2f82` (0.1.17), under `internal/gateway/`.
The HTTP behavior of the four protocol files and their gateway entry points
is tested across topic files. Rows identify unit tests by a prefix for
`cargo test`. Scenario names appear in `gateway_contract -- --nocapture`.
See the [Messages map](messages-coverage.md) for the Messages paths and
interactions with both protocols. Remaining work is grouped by batch below.

| Source | Behavior under test | Rust implementation and tests |
| --- | --- | --- |
| `ir.go` | Preserve turns, typed parts, calls, results, cache boundaries, opaque thinking and usage snapshots. Assemble JSON from deltas. | `ir.rs`, `request.rs`, `reply/encode.rs` in `crates/moepie-protocol/src/`. See `thinking_signatures`, `system_and_tool`, `usage_snapshots`, `snapshots_only`, `every_chat_split`, `every_responses_split`. |
| `chat.go` | Parse and build messages, select one generation, associate tools, convert reasoning and counts, decode and render Chat. | `request/encode.rs`, `request/tools.rs`, `reply/decode.rs`, `reply/thought.rs`, `reply/usage.rs` and `reply/encode.rs`. See the requests and streams tables. |
| `responses.go` | Parse and build items, repair history, flatten tool names and restore them, decode snapshots, render phases, indexes and terminal events. | `request/history.rs`, `request/tools.rs`, `reply/arguments.rs`, `reply/custom.rs`, `reply/native.rs` and the shared codecs. See the tools and streams tables. |
| `gateway.go`, `continuation.go`, `sse.go` | Detect SSE, keep the last record at EOF, distinguish transport loss, protocol end and provider errors. | `moepie-gateway/src/translate.rs`, `moepie-protocol/src/sse.rs` and `moepie-protocol/src/reply/`. See the stream table below. |
| `prev_response.go` | Resolve a continuation or reject the handle before asking a different protocol. | `moepie-protocol/src/continuation.rs`, `moepie-gateway/src/history.rs` and `moepie-gateway/src/chat.rs`. See `prev_response_test.go` below for the storage boundary. |
| `chattidy.go` | Repair native Chat histories, calls, indexes, empty reasoning, typed parts, cache fields and finish reasons. | `chat.rs`, `chat/tidy.rs`, `request/history.rs`. See `native_chat_repairs`, `interrupted_batches`, `native_chat_mends`, `native_parts`, `chat_whole_usage`. |

[Request tests](../../tests/unit-rust/tests/protocol_requests.rs),
[reply tests](../../tests/unit-rust/tests/protocol_replies.rs) and
[edge cases](../../tests/unit-rust/tests/protocol_edges.rs) call the pure codecs.
[Chat wire tests](../../tests/unit-rust/tests/chat.rs) exercise the existing
incremental model rewrite. The [baseline](../../tests/conformance/tests/baseline/)
and [translation scenarios](../../tests/conformance/tests/translation/mod.rs)
use a real CLI and a controlled upstream. Both CLIs run `translation::shared`,
including [stream endings](../../tests/conformance/tests/translation/endings.rs).
The [local error checks](../../tests/conformance/tests/translation/errors.rs)
exercise intentional differences. See the [scenario counts](../../tests/conformance/README.md).

## Requests and history

| Go test file | Covered behavior | Rust test or remaining scope |
| --- | --- | --- |
| `gateway_test.go` | Chat model and developer edits, Responses client over Chat, unknown model and discovery | Shared Chat fixtures and `protocols::matrix`, local native preference and discovery. Endpoint fallback belongs to batch 5. |
| `chat_text_parts_test.go` | Flatten plain text only | `native_chat_repairs`, `partial_prefix`, `thinking_signatures` |
| `chat_empty_assistant_test.go` | Interrupted assistant turns, adjacent users, empty prefill and refusal | `native_chat_repairs`, `partial_prefix`, `interrupted_batches`. See the Messages map for typed blocks. |
| `chat_inbound_reasoning_test.go` | First available reasoning spelling | `thinking_signatures` |
| `chat_tool_shape_test.go` | Flat declaration to Chat, leave already nested definitions alone | `native_chat_repairs` |
| `chat_tool_pairing_test.go` | Ordered results, duplicates, missing answers, orphan output, silent turns | `history_groups`, `calls_without_ids`, `interrupted_batches`, `split_batch`. See the Messages map for mixed blocks. |
| `chat_relay_tool_pairs_test.go` | Repair a split exchange, preserve a clean pair byte for byte | `interrupted_batches` |
| `split_calls_test.go` | Join split parallel calls, retain real answers and commentary | `interrupted_batches`, `split_batch`, `calls_without_ids`. Also see the Messages map. |
| `tool_steer_between_test.go` | Keep instructions outside the call and result run | `interrupted_batches`, `history_groups` |
| `tool_text_after_call_test.go` | Keep interleaved assistant words with their call | `split_batch`, `paired_results_keep_error_state_and_order` |
| `join_tool_runs_test.go` | Preserve complete batches and move interruptions behind results | `native_responses_repairs`, `split_batch`, `history_groups` |
| `orphan_tool_output_test.go` | Standalone notifications, image detail and no-op cases | `native_responses_repairs`, `split_batch`. Codex backend in batch 3c. |
| `pair_tool_items_test.go` | Unanswered calls get an explicit result, answered pairs stay intact | `native_responses_repairs`, `calls_without_ids` |
| `responses_instruction_roles_test.go` | Initial developer turns and later instructions | `history_groups`, `generation_options`. Server search rounds require the search service. |
| `prev_response_test.go` | Unknown continuation IDs, native relay, stored turns, masking and bounded lifetime | Shared `missing Responses history never reaches Chat` checks the 400 body and idle upstream. Local `native preference and raw fields /responses` preserves the handle. See [continuation and sockets](continuation-coverage.md) for batch 3a. |
| `responses_include_test.go` | Preserve native `include` and continuation handles | Local `native preference and raw fields /responses`. Codex search in batch 3c. |
| `responses_metadata_test.go` | Preserve opaque native request fields | `native_responses_repairs`, `generation_options` for unknown fields on translation. Account metadata in batch 3c. |
| `format_test.go` | Structured output and strict schema translation | `generation_options`. Format refusal rules in batch 3b, Gemini in batch 2b. |
| `fast_test.go` | Priority service tier in both directions | `generation_options` |
| `effort_test.go`, `codex_effort_change_test.go` | Requested effort and history update | `generation_options`, `embedded_tools`. Vendor-specific caps in batch 3b and Codex paths in batch 3c, model capabilities in batch 4. |
| `codex_ultra_test.go` | Generic `ultra` alias, advertised levels, Copilot routing and sealing | `native_ultra_only_changes`, `generation_options`, shared `native ultra maps to max`. `fitEffort` resolves the alias before model lookup. Copilot and model-level restrictions need batches 3b and 4. |
| `attachments_test.go`, `audio_input_test.go` | File data, IDs and audio type on the two HTTP paths | `non_image_attachments`. Audio transport to Gemini in batch 2b. |
| `image_detail_chat_test.go`, `input_image_detail_test.go` | Preserve image URLs and detail, supply omitted detail | `images_keep_detail`, `native_responses_repairs`, shared PNG fixtures |
| `responses_file_id_test.go` | Reject a nonportable image handle before sending to Chat | Local `reject Responses file handle`, `images_keep_detail`. Text-only model history needs the batch 4 catalog. |
| `tool_images_test.go` | Keep images following tool output | `images_keep_detail`, `tool_ids_and_image_variants`, Messages orphan image checks. Capability filtering in batch 4. |

## Tools

| Go test file | Covered behavior | Rust test or remaining scope |
| --- | --- | --- |
| `message_tools_test.go`, `additional_tools_test.go` | Later declarations, deduplication and first definition wins | `embedded_tools`. The plugin acceptance test still needs to check late tool declarations and duplicates. |
| `agent_message_test.go` | User turn and namespaced call history | `embedded_tools`, `custom_and_namespaced` |
| `responses_allowed_tools_test.go`, `required_tools_test.go` | Named allowlist, required mode and empty subset | `allowed_tools`. Subscription restrictions require their own provider paths. |
| `tool_choice_none_test.go`, `tool_strict_test.go` | Limit forwarded choices to offered tools and preserve strictness | `allowed_tools`, `generation_options`. Vendor exceptions in batch 3b. |
| `chat_call_ids_test.go` | Supply missing request and reply IDs, preserve pairings | `calls_without_ids_are_stable_and_missing_results_are_explicit`, `chat_whole_usage_and_missing_ids_are_repaired_without_touching_normal_bytes`, `native_parts_and_empty_calls_do_not_cross_choices`. Repeat the missing-ID round trip through a provider plugin during subscription acceptance. |
| `chat_call_name_test.go` | Discard unreadable calls, keep valid calls and fix finishes | `native_chat_mends`, `whole_json_and_streaming`, `native_parts` |
| `namespace_test.go` | Long names, tool definitions, history and reply restoration | `custom_and_namespaced`, `allowed_tools` |
| `namespace_search_test.go` | Named arguments and fuller done snapshots | `interleaved_responses`, `client_tool_search`. Server search execution lies outside the codecs. |
| `codex_custom_tools_test.go`, `call_item_ids_test.go` | Custom input wrapper, original call IDs and typed output items | `custom_and_namespaced`, `chat_custom_tools`, `buffered_chat_arguments`, shared `buffered Chat call defaults`. Local `nested and flat Chat custom replies` checks both in one reply. The nested tool gets decoded `custom.input` while the flat one keeps `function.arguments`. Account-native IDs in batch 3c. |
| `toolsearch_test.go`, `toolsearch_history_test.go`, `search_call_ids_test.go` | Client-executed tool search, discovered tools, deduplication and search call IDs | `client_tool_search`. Vendor-specific refusal or replay in batch 3b. |
| `call_args_stream_test.go` | Release argument prefixes and decoded custom input before completion | `interleaved_responses`, `custom_and_namespaced`, `initial_tool_placeholder`, local `nested and flat Chat custom replies stream=true` |
| `responses_batched_calls_test.go` | Associate batched and interleaved arguments by item ID | `interleaved_responses`, `initial_tool_placeholder`, native Responses fixtures |

## Replies, interruption and usage

| Go test file | Covered behavior | Rust test or remaining scope |
| --- | --- | --- |
| `translate_stream_test.go` | First choice, numeric and string indexes, early usage and role, repeated IDs, parallel tools and reasoning | `every_chat_split`, `usage_and_role`, `native_chat_mends` and shared `content::parallel` in both modes. Gemini in batch 2b. |
| `translate_severed_test.go` | A failed read emits a client error without synthetic success. A complete stream still succeeds. A buffered cut returns 502. | Shared `exercise_stream` with `Disconnect` and `Complete` on both translations. `endings::failure` parses the last HTTP event and rules out success. Local `CutAfterCompletedLine` checks a reset before the blank line on native Responses and Responses to Chat. Local `errors::exercise` covers premature EOF and provider errors during collection. Buffered socket cuts are checked by the differential probe. `messages::endings` tests the original Messages source. |
| `relay_stop_test.go` | Tool stops, missing Responses terminal, incomplete JSON and recorded reasons | `whole_json_and_streaming`, `clean_chat_eof`, shared `exercise_stream` with `Eof`, local `Responses EOF refuses`. See the Messages map for other stops. Stop accounting in batch 6. |
| `passthrough_severed_test.go` | Cut mid-line or after complete data, valid last event, missing terminal, large tail, loop guard | Shared `Disconnect`, `Eof`, `native Chat reset preserves unterminated whole JSON` and `bare final record`. `endings::failure` parses all surviving events and checks native Chat's error followed by `[DONE]` on reset. Loop policy in batch 5. Large Responses tails remain subject to the 64 MiB record limit. |
| `done_nospace_test.go` | Optional space after SSE field names, CRLF, immediate hangup and held-writer accounting | `native_chat_end` checks both spellings with LF and CRLF byte by byte. `every_chat_split` and `every_responses_split` cover framing. Held writers and cancellation accounting need batches 5 and 6. |
| `stream_failure_response_test.go` | A complete `response.failed` with the original identity, creation time and next sequence number, or a fresh identity before any event | Shared `endings::failure` checks the fields and sequence on cuts and same-block errors. Local `errors::first_failure` checks the fallback identity, time, model, empty output and sequence for both Responses paths. |
| `stream_error_shape_test.go` | String and object errors, failures without details, normal replies and buffered errors | `clean_chat_eof`, `native_first_delta`, `native_chat_large_replies`, `explicit_failures`, shared `same block delta and error` and `initial SSE quota refusal`, local `filters in-band errors` and `oversized event diagnostic`. `empty_error` checks native JSON and midstream placeholders on both CLIs and translation on the workspace CLI. See the Messages map for related checks. Codex routes in batch 3c. |
| `response_id_test.go` | Client-visible response ID vs item IDs, persistence in usage | `endings::failure` checks the ID from the opening event. Usage attribution and persistence belong to batch 6. |
| `overflow_stream_test.go` | Context overflow, rate limits, overload, spent quota and group retries | Shared `initial SSE rejection` checks 400 with code and parameter, 402 and 429. Group routing, overload and retry classification in batch 5. |
| `empty_end_test.go` | Empty terminal, reasoning-only replies, last member and fallback | `usage_and_role`, `native_parts` cover usage and reasoning. `messages::empty` covers the decision on Messages and Responses. Member fallback belongs to batch 5. |
| `notapi_test.go` | Detect non-API replies without rejecting valid SSE | Shared `detects SSE under`, local `relay::unknown_content`, `filter upstream response`. Vendor pages in batch 3b, member fallback in batch 5. |
| `quiet_whole_test.go` | Convert a whole reply to events, citations, silence before the first byte and held replies | `whole_json_and_streaming`, local `accepts whole JSON instead of SSE`. Server search owns citation generation. Silence timers and held replies belong to batch 5. |
| `quiet_keepalive_test.go` | Silence before headers, before output and midstream, bounded waits, fallback | `exercise_stream` verifies live delivery and cancellation. Timed keepalives and held-member deadlines belong to batch 5. |
| `thinking_streams_test.go` | Early reasoning, held thinking, trust and refusal in groups | `native_parts` and `thinking_tags` cover output without routing policy. Provider rules in batch 3b, held and trusted members in batch 5. |
| `stream_cut_test.go`, `stream_error_model_test.go` | Name and cause on a dropped connection, model on an error, retry before content | Shared `Disconnect` checks connection loss and Responses model. Provider-specific errors and pre-content retry in batches 3b and 5. |
| `stream_error_open_test.go`, `stream_error_passing_test.go`, `stream_frame_status_test.go` | Stop reading at an error, pass through error fields, byte caps and named statuses | Shared `same block delta and error`, `initial SSE rejection` and local filtering. Local `native Chat discards a 90 KB error` checks both JSON and SSE for leaked credentials and partial diagnostics. Relay status inference, owner-specific caps and failover in batch 5. |
| `held_keepalive_test.go`, `keepalive_test.go`, `late_stream_error_test.go`, `relay_upstream_failed_test.go`, `streamless_member_test.go` | Held or quiet streams, late failures, member changes and cooldowns | Batch 5 owns group selection, generated keepalives and cooldowns. Recording cancellation belongs to batch 6. |
| `gemini_compat_cut_test.go`, `gemini_relay_cut_test.go`, `gemini_upstream_cut_test.go` | Gemini-specific finish requirements and cut detection | Gemini events in batch 2b. The exception that requires `finish_reason` on Gemini's Chat endpoint belongs to batch 3b. |
| `relay_consistency_test.go`, `relay_sealed_args_test.go`, `group_responses_relay_test.go` | Relay deltas, completed text and sealed tool arguments | `snapshots_only` and `interleaved_responses` cover the generic translation. Sealing belongs to batch 3c and group selection to batch 5. |
| `passthrough_refused_test.go`, `keepalive_masked_test.go` | Refused routes and keepalives through wrapping writers | Provider-specific handling belongs to batch 3b and held or excluded members to batch 5. |
| `continuation_test.go` | End on the protocol terminal while HTTP stays open | `exercise_stream` with `Complete` is shared for translations and local for native paths. Retrying an interrupted generation requires routing policy in batch 5. |
| `tidy_inplace_test.go` | Multiline data, arbitrary splits and phases | `every_chat_split`, `every_responses_split`, `native_responses_only`, `native_chat_mends` |
| `chattidy_test.go` | Empty reasoning, empty or null fragments, missing and reused indexes, per-choice state | `native_chat_mends`, `native_parts` |
| `chattidy_finish_test.go` | Tool finish in whole and streamed replies, preserve length cuts | `native_chat_mends`, `chat_whole_usage`, `native_parts` |
| `chat_reasoning_relay_test.go` | Deliver reasoning before the final answer | `native_parts` checks the first push, local `exercise_stream` checks live delivery before the tail. |
| `mistral_parts_test.go`, `workbuddy_blocks_test.go` | Flatten text and thinking arrays, drop empty lists and keep real calls | `native_parts`, `native_chat_mends`. See `responses_parallel_fragments` for rendering calls to Messages. |
| `think_code_test.go`, `gemini_thought_tag_test.go` | Split thought tags, code spans, fences and explicit reasoning | `thinking_tags`. Gemini-marked parts in batch 2b. |
| `phase_test.go` | Commentary, final answers, given phases and event sequence | `whole_json_and_streaming`, `native_responses_only`, `every_chat_split` |
| `reasoning_state_responses_test.go`, `reasoning_text_test.go` | Keep opaque reasoning off the other wire and preserve native history | `thinking_signatures`, `split_batch`. Provider-specific replay in batch 3b. |
| `responses_cache_write_test.go` | Read and write counts within the total, reasoning detail | `every_responses_split`, `every_chat_split` |
| `prompt_cache_test.go` | Explicit keys, session keys, rejection of a key and provider usage | `generation_options` covers forwarding an explicit `prompt_cache_key`. Generating a session key and retrying a rejection need cache affinity in batch 5. See `cache_boundaries_follow_client` for Messages markers. Accounting in batch 6. |
| `usage_cache_agent_test.go`, `cache_unknown_test.go` | Repair alternative cache spellings and distinguish absent counters from zero | `chat_whole_usage`, `usage_snapshots`. Accounting and agent paths require batch 6 and the agent layer. |
| `usage_cache_split_test.go`, `start_usage_test.go` | Retain counters missing from later snapshots | `usage_snapshots`, `usage_and_role`. See `message_start_reports` and `usage_includes_early_cache_counts` for Messages. |

## Boundaries

| Remaining Go cases | Where they belong |
| --- | --- |
| `chat_from_anthropic_test.go`, `responses_hidden_thinking_test.go`, `responses_system_turn_test.go`, `stop_context_test.go`, `tool_blocks_paired_test.go`, `tool_images_1861_test.go` | See [Messages](messages-coverage.md) for batch 2a, [Gemini](gemini-coverage.md) for 2b and [Interactions and written calls](textcalls-coverage.md) for 2c. |
| `chat_tool_reasoning_test.go`, `reasoning_passthrough_test.go`, `reasoning_replay_test.go`, `deepseek_step_lead_test.go`, `copilot_chunk_object_test.go`, `custom_tool_test.go`, `tool_args_cr_test.go` | Batch 3b covers host and model rules for reasoning replay, placeholder fields, custom-tool rejection and stitched carriage returns. No vendor matching in the generic codecs. |
| `responses_instructions_after_input_test.go`, `codex_output_replay_test.go`, `effort_update_test.go`, `responses_ws_test.go`, `responses_ws_interrupt_resume_test.go`, `responses_ws_mem_test.go` | See [batch 3a](continuation-coverage.md) for client WebSockets. Batch 3b covers model-specific instructions and effort changes, batch 3c the Codex backend. |
| `image_input_test.go`, `responses_tells_cache_test.go`, `tools_need_responses_test.go` | Batches 4 and 5 supply model eligibility, endpoint constraints and fallback. See `messages::selection` for the Claude exception. |
| `deferred_usage_test.go`, `usage_cache_test.go`, `usage_cache_partial_test.go`, `usage_cache_rounds_test.go`, `usage_cache_zero_split_test.go` | Batch 6 covers deferred billing, round totals and durable usage. The HTTP codec tracks the current generation only. |
| `responses_search_test.go`, `responses_only_draw_test.go` | Server-executed web search and image generation require the respective services. Client-executed tool search has separate tests above. |
| `merge_turns_sized_test.go`, `long_turn_copies_test.go` | Go slice capacity and marshal allocation checks are implementation-specific. The Rust wire tests check content and framing. They do not measure allocation parity. |

The [IR notes](protocol-ir.md) list fields that change or stop at translation.
The reference fixtures keep their original expectations. Both executables
exercise live disconnects and cancellation on all four paths.
