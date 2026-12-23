# Chat and Responses test map

Reference revision `53919f2f82` (0.1.17), under `internal/gateway/`.
The four source files have behavior tests spread across topic files.
This map tracks the HTTP parts of those files. Rows name the Rust tests by
unique prefix so they can also be used as `cargo test` filters. A row covering
one protocol leaves the other protocols for the batches below.

| Source | Behavior under test | Rust implementation and tests |
| --- | --- | --- |
| `ir.go` | Preserve turns, typed parts, calls, results, cache boundaries, opaque thinking and usage snapshots. Assemble JSON from deltas. | `ir.rs`, `request.rs`, `reply/encode.rs` in `crates/moepie-protocol/src/`. See `thinking_signatures`, `system_and_tool`, `usage_snapshots`, `snapshots_only`, `every_chat_split`, `every_responses_split`. |
| `chat.go` | Parse and build messages, select one generation, associate tools, convert reasoning and counts, decode and render Chat. | `request/encode.rs`, `request/tools.rs`, `reply/decode.rs`, `reply/thought.rs`, `reply/usage.rs` and `reply/encode.rs`. See the requests and streams tables. |
| `responses.go` | Parse and build items, repair history, flatten tool names and restore them, decode snapshots, render phases, indexes and terminal events. | `request/history.rs`, `request/tools.rs`, `reply/arguments.rs`, `reply/custom.rs`, `reply/native.rs` and the shared codecs. See the tools and streams tables. |
| `chattidy.go` | Repair native Chat histories, calls, indexes, empty reasoning, typed parts, cache fields and finish reasons. | `chat.rs`, `chat/tidy.rs`, `request/history.rs`. See `native_chat_repairs`, `interrupted_batches`, `native_chat_mends`, `native_parts`, `chat_whole_usage`. |

[Request tests](../../tests/unit-rust/tests/protocol_requests.rs),
[reply tests](../../tests/unit-rust/tests/protocol_replies.rs) and
[edge cases](../../tests/unit-rust/tests/protocol_edges.rs) call the pure codecs.
[Chat wire tests](../../tests/unit-rust/tests/chat.rs) exercise the existing
incremental model rewrite. [Shared scenarios](../../tests/conformance/tests/baseline/)
and [local HTTP scenarios](../../tests/conformance/tests/translation/mod.rs)
use a real CLI and a controlled upstream. See the [scenario counts](../../tests/conformance/README.md).

## Requests and history

| Go test file | Covered behavior | Rust test or remaining scope |
| --- | --- | --- |
| `gateway_test.go` | Chat model and developer edits, Responses client over Chat, unknown model and discovery | Shared Chat fixtures and `protocols::matrix`, local native preference and discovery. Endpoint fallback belongs to batch 5. |
| `chat_text_parts_test.go` | Flatten plain text only | `native_chat_repairs`, `partial_prefix`, `thinking_signatures` |
| `chat_empty_assistant_test.go` | Interrupted assistant turns, adjacent users, empty prefill and refusal | `native_chat_repairs`, `partial_prefix`, `interrupted_batches`. Other source codecs in batch 2. |
| `chat_inbound_reasoning_test.go` | First available reasoning spelling | `thinking_signatures` |
| `chat_tool_shape_test.go` | Flat declaration to Chat, leave already nested definitions alone | `native_chat_repairs` |
| `chat_tool_pairing_test.go` | Ordered results, duplicates, missing answers, orphan output, silent turns | `history_groups`, `calls_without_ids`, `interrupted_batches`, `split_batch`. Mixed Messages blocks in batch 2. |
| `chat_relay_tool_pairs_test.go` | Repair a split exchange, preserve a clean pair byte for byte | `interrupted_batches` |
| `split_calls_test.go` | Join split parallel calls, retain real answers and commentary | `interrupted_batches`, `split_batch`, `calls_without_ids`. Messages input in batch 2. |
| `tool_steer_between_test.go` | Keep instructions outside the call and result run | `interrupted_batches`, `history_groups` |
| `tool_text_after_call_test.go` | Keep interleaved assistant words with their call | `split_batch`. Messages block order in batch 2. |
| `join_tool_runs_test.go` | Preserve complete batches and move interruptions behind results | `native_responses_repairs`, `split_batch`, `history_groups` |
| `orphan_tool_output_test.go` | Standalone notifications, image detail and no-op cases | `native_responses_repairs`, `split_batch`. Codex backend in batch 3. |
| `pair_tool_items_test.go` | Unanswered calls get an explicit result, answered pairs stay intact | `native_responses_repairs`, `calls_without_ids` |
| `responses_instruction_roles_test.go` | Initial developer turns and later instructions | `history_groups`, `generation_options`. Server search rounds require the search service. |
| `responses_include_test.go` | Preserve native `include` and continuation handles | Local `native preference and raw fields /responses`. Codex search in batch 3. |
| `responses_metadata_test.go` | Preserve opaque native request fields | `native_responses_repairs`, `generation_options` for unknown fields on translation. Account metadata in batch 3. |
| `format_test.go` | Structured output and strict schema translation | `generation_options`. Format refusal rules in batch 3, Gemini in batch 2. |
| `fast_test.go` | Priority service tier in both directions | `generation_options` |
| `effort_test.go`, `codex_effort_change_test.go` | Requested effort and history update | `generation_options`, `embedded_tools`. Vendor-specific caps and Codex paths in batch 3, model capabilities in batch 4. |
| `attachments_test.go`, `audio_input_test.go` | File data, IDs and audio type on the two HTTP paths | `non_image_attachments`. Audio transport to Gemini in batch 2. |
| `image_detail_chat_test.go`, `input_image_detail_test.go` | Preserve image URLs and detail, supply omitted detail | `images_keep_detail`, `native_responses_repairs`, shared PNG fixtures |
| `responses_file_id_test.go` | Reject a nonportable image handle before sending to Chat | Local `reject Responses file handle`, `images_keep_detail`. Text-only model history needs the batch 4 catalog. |
| `tool_images_test.go` | Keep images following tool output | `images_keep_detail`. Messages input in batch 2, capability filtering in batch 4. |

## Tools

| Go test file | Covered behavior | Rust test or remaining scope |
| --- | --- | --- |
| `message_tools_test.go`, `additional_tools_test.go` | Later declarations, deduplication and first definition wins | `embedded_tools`. Plugin delivery belongs to T2-1. |
| `agent_message_test.go` | User turn and namespaced call history | `embedded_tools`, `custom_and_namespaced` |
| `responses_allowed_tools_test.go`, `required_tools_test.go` | Named allowlist, required mode and empty subset | `allowed_tools`. Subscription restrictions require their own provider paths. |
| `tool_choice_none_test.go`, `tool_strict_test.go` | Limit forwarded choices to offered tools and preserve strictness | `allowed_tools`, `generation_options`. Vendor exceptions in batch 3. |
| `chat_call_ids_test.go` | Supply missing request and reply IDs, preserve pairings | `calls_without_ids`, `chat_whole_usage`, `native_parts`. Plugin path in T2-1. |
| `chat_call_name_test.go` | Discard unreadable calls, keep valid calls and fix finishes | `native_chat_mends`, `whole_json_and_streaming`, `native_parts` |
| `namespace_test.go` | Long names, tool definitions, history and reply restoration | `custom_and_namespaced`, `allowed_tools` |
| `namespace_search_test.go` | Named arguments and fuller done snapshots | `interleaved_responses`, `client_tool_search`. Server search execution lies outside the codecs. |
| `codex_custom_tools_test.go`, `call_item_ids_test.go` | Custom input wrapper, original call IDs and typed output items | `custom_and_namespaced`. Account-native IDs in batch 3. |
| `toolsearch_test.go`, `toolsearch_history_test.go`, `search_call_ids_test.go` | Client-executed tool search, discovered tools, deduplication and search call IDs | `client_tool_search`. Vendor-specific refusal or replay in batch 3. |
| `call_args_stream_test.go` | Release argument prefixes and decoded custom input before completion | `interleaved_responses`, `custom_and_namespaced`, `initial_tool_placeholder` |
| `responses_batched_calls_test.go` | Associate batched and interleaved arguments by item ID | `interleaved_responses`, `initial_tool_placeholder`, native Responses fixtures |

## Replies, interruption and usage

| Go test file | Covered behavior | Rust test or remaining scope |
| --- | --- | --- |
| `translate_stream_test.go` | First choice, numeric and string indexes, early usage and role, repeated IDs, parallel tools and reasoning | `every_chat_split`, `usage_and_role`, `native_chat_mends` and shared `content::parallel` in both modes. Messages and Gemini in batch 2. |
| `translate_severed_test.go`, `relay_stop_test.go` | Cut transport, missing marker, valid terminal, buffered failure | `missing_terminal`, `native_chat_end`, local `exercise_stream` across all four paths and both buffered checks. Ledger recording in batch 6. |
| `continuation_test.go` | End on the protocol terminal while HTTP stays open | Local `exercise_stream` with `Complete`. Retrying an interrupted generation requires routing policy in batch 5. |
| `tidy_inplace_test.go` | Multiline data, arbitrary splits and phases | `every_chat_split`, `every_responses_split`, `native_responses_only`, `native_chat_mends` |
| `chattidy_test.go` | Empty reasoning, empty or null fragments, missing and reused indexes, per-choice state | `native_chat_mends`, `native_parts` |
| `chattidy_finish_test.go` | Tool finish in whole and streamed replies, preserve length cuts | `native_chat_mends`, `chat_whole_usage`, `native_parts` |
| `chat_reasoning_relay_test.go` | Deliver reasoning before the final answer | `native_parts` checks the first push, local `exercise_stream` checks live delivery before the tail. |
| `mistral_parts_test.go`, `workbuddy_blocks_test.go` | Flatten text and thinking arrays, drop empty lists and keep real calls | `native_parts`, `native_chat_mends`. Messages segmentation in batch 2. |
| `think_code_test.go`, `gemini_thought_tag_test.go` | Split thought tags, code spans, fences and explicit reasoning | `thinking_tags`. Gemini-marked parts in batch 2. |
| `phase_test.go` | Commentary, final answers, given phases and event sequence | `whole_json_and_streaming`, `native_responses_only`, `every_chat_split` |
| `reasoning_state_responses_test.go`, `reasoning_text_test.go` | Keep opaque reasoning off the other wire and preserve native history | `thinking_signatures`, `split_batch`. Provider-specific replay in batch 3. |
| `responses_cache_write_test.go`, `prompt_cache_test.go` | Cache key, read and write counts within the total, reasoning detail | `generation_options`, `every_responses_split`, `every_chat_split` |
| `usage_cache_agent_test.go`, `cache_unknown_test.go` | Repair alternative cache spellings and distinguish absent counters from zero | `chat_whole_usage`, `usage_snapshots`. Accounting and agent paths require batch 6 and the agent layer. |
| `usage_cache_split_test.go`, `start_usage_test.go` | Retain counters missing from later snapshots | `usage_snapshots`, `usage_and_role`. Messages start and hour splits in batch 2. |

## Boundaries

| Remaining Go cases | Where they belong |
| --- | --- |
| `chat_from_anthropic_test.go`, `responses_hidden_thinking_test.go`, `responses_system_turn_test.go`, `stop_context_test.go`, `tool_blocks_paired_test.go`, `tool_images_1861_test.go` | Batch 2 covers Messages input, signed and redacted blocks, image blocks, stop reasons and Gemini. Text-call detection also belongs there. |
| `chat_tool_reasoning_test.go`, `reasoning_passthrough_test.go`, `reasoning_replay_test.go`, `deepseek_step_lead_test.go`, `copilot_chunk_object_test.go`, `custom_tool_test.go`, `tool_args_cr_test.go` | Batch 3 covers host and model rules for reasoning replay, placeholder fields, custom-tool rejection and stitched carriage returns. No vendor matching in the generic codecs. |
| `responses_instructions_after_input_test.go`, `codex_output_replay_test.go`, `effort_update_test.go`, `responses_ws_test.go`, `responses_ws_interrupt_resume_test.go`, `responses_ws_mem_test.go` | Batch 3 covers Codex backend behavior, model-specific instruction placement, effort changes and Responses WebSocket state. |
| `image_input_test.go`, `responses_tells_cache_test.go`, `tools_need_responses_test.go` | Batches 4 and 5 supply model eligibility, endpoint constraints and fallback. Here the configured native endpoint wins. |
| `deferred_usage_test.go`, `usage_cache_test.go`, `usage_cache_partial_test.go`, `usage_cache_rounds_test.go`, `usage_cache_zero_split_test.go` | Batch 6 covers deferred billing, round totals and durable usage. The HTTP codec tracks the current generation only. |
| `responses_search_test.go`, `responses_only_draw_test.go` | Server-executed web search and image generation require the respective services. Client-executed tool search has separate tests above. |
| `merge_turns_sized_test.go`, `long_turn_copies_test.go` | Go slice capacity and marshal allocation checks are implementation-specific. The Rust wire tests check content and framing. They do not measure allocation parity. |

The [IR notes](protocol-ir.md) list fields that change or stop at translation.
The reference fixtures keep their original expectations. The local disconnect
and cancellation checks exercise transport behavior independently of those fixtures.
