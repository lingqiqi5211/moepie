# Written tool calls and Google Interactions

The reference is `internal/gateway` at `53919f2f82` (0.1.17). Rows below map the behavior of each Go test to its Rust assertions. A row can split the parser, transport and routing assertions of one Go test across several tests or batches. All gateway fixtures use a private CLI and a loopback provider.

## Test entry points

The following names refer to real CLI scenarios in `tests/conformance/tests`.

- [`baseline/content.rs`](../../tests/conformance/tests/baseline/content.rs) runs `text_call`, the fragmented Chat case formerly restricted to the reference CLI.
- [`baseline/written.rs`](../../tests/conformance/tests/baseline/written.rs) runs `shared` and `check`. The matrix has four clients by four upstreams by two delivery modes. The client selects the spelling. Chat gets Hermes, Responses gets invoke, Messages gets DSML and Gemini gets GLM. Two more scenarios check GLM custom tools. One checks an escaped JSON body labeled `text/plain`.
- [`translation/written.rs`](../../tests/conformance/tests/translation/written.rs) checks that a partial marker gets its own event number before failure and that a large plain Chat reply with tools starts before the provider finishes.
- [`translation/gemini/interactions.rs`](../../tests/conformance/tests/translation/gemini/interactions.rs) runs `recordings`, `through_chat`, result naming in `shared`, `failures` and `typed_fields` on both CLIs. `live` exercises the workspace CLI with a controllable provider.

Parser tests below are in [`textcalls.rs`](../../tests/unit-rust/tests/textcalls.rs). `check` compares each possible two-piece split at a UTF-8 character boundary and a sequence of individual characters. Byte boundaries inside a character belong to SSE framing. Native reply assertions are in [`written_replies.rs`](../../tests/unit-rust/tests/written_replies.rs). Interactions conversion tests are in [`interactions.rs`](../../tests/unit-rust/tests/interactions.rs).

## Calls in reply text

| Go test | What it asserts | Rust coverage |
| --- | --- | --- |
| `textcalls_test.go` · `TestTextWrittenCallRelayed` | The prefix reaches Chat before a split Hermes tag. Emit a named call, arguments and a tool stop. | `text_call` and the Chat rows of `shared` |
| `textcalls_test.go` · `TestTextWrittenCallWithJunkRelayed` | Repair raw controls inside JSON strings, consume scattered DSML closes and decode a second stringified argument object. | `hermes_objects_numbers_controls_and_glm_tails` |
| `textcalls_test.go` · `TestTextWrittenCallLeftAsText` | Keep an unoffered name, missing declarations, incomplete arguments and a broken tag literally. | `prose_examples_unknown_and_broken_calls_are_literal`, `ordinary_records_are_immediate_and_only_the_suspect_suffix_waits` |
| `textcalls_test.go` · `TestTextWrittenCallBesideNative` | Never add another call when a native call follows a written one. Keep the original text and native ID. | `native_chat_keeps_real_calls_and_drops_only_wrapper_debris` |
| `textcalls_test.go` · `TestTextWrittenDSMLCallTranslated` | Send DSML as a Messages tool block with typed values and a tool stop. | Messages rows of `shared`, `dsml_every_cut_width_spacing_wrappers_and_closers`. See `dsml_arguments_reach_messages_with_their_original_types` and `dsml_string_after_other_attributes_respects_true_and_false`. |
| `textcalls_test.go` · `TestTextWrittenTagsOnly` | Remove leftover call wrappers and truncated closing marks without making a call. | `dsml_every_cut_width_spacing_wrappers_and_closers` |
| `textcalls_param_test.go` · `TestTextWrittenParamCallRelayed` | Read a JSON name followed by named or equals-style parameters, missing closes, JSON and multiline values. Keep incomplete names literal. | `parameter_and_glm_pairs_keep_order_and_multiline_values`, `prose_examples_unknown_and_broken_calls_are_literal` |
| `textcalls_glm_test.go` · `TestGLMTextCallCustomTool` | Codex receives `custom_tool_call` with raw multiline `input` after the leading message in JSON and SSE. | Both `written GLM custom call` scenarios in `shared` |
| `textcalls_glm_test.go` · `TestGLMTextCallFunctionTool` | Read consecutive calls, array and number arguments and plain strings. | `parameter_and_glm_pairs_keep_order_and_multiline_values` |
| `textcalls_glm_test.go` · `TestGLMTextCallChatAndMessages` | GLM produces a call on Chat relay and translation to Messages. | GLM parsing in `parameter_and_glm_pairs_keep_order_and_multiline_values` and Chat and Messages encoders in `shared` |
| `textcalls_glm_test.go` · `TestGLMTextCallUnofferedLeftAsText` | An unknown GLM tool remains visible text. | `prose_examples_unknown_and_broken_calls_are_literal`. See `unoffered_glm_and_invoke_stay_visible_and_invented_results_do_not`. |
| `textcalls_tail_test.go` · `TestTextWrittenCallTailDropped` | Ignore repeated braces, quotes, brackets and a duplicate close after a complete object. | `hermes_objects_numbers_controls_and_glm_tails` |
| `textcalls_tail_test.go` · `TestTextWrittenCallCutEarlyNotCalled` | A premature end inside a quoted command must never run the partial command. | `prose_examples_unknown_and_broken_calls_are_literal`. See `a_hermes_command_must_not_end_inside_unescaped_quotes`. |
| `textcalls_pipes_test.go` · `TestTextWrittenDSMLDoublePipe` | Two full-width pipes produce the same call in a stream and a whole answer. | `dsml_every_cut_width_spacing_wrappers_and_closers` and both delivery modes in `shared` |
| `textcalls_pipes_test.go` · `TestTextWrittenDSMLAnyPipes` | Accept mixed, spaced or repeated pipes and wrappers, including an invoke cut before its parameter closes. Preserve unknown tools and lookalikes. | `dsml_every_cut_width_spacing_wrappers_and_closers`, `prose_examples_unknown_and_broken_calls_are_literal` |
| `textcalls_pipes_test.go` · `TestTextWrittenDSMLDoublePipeEveryCut` | Splitting the mark must not change the call or lose the prefix. | `dsml_every_cut_width_spacing_wrappers_and_closers`, bytewise loopback replay |
| `textcalls_pipes_test.go` · `TestTextWrittenDSMLMarkAsParsed` | Spacing around a slash, mismatched widths and no pipe after DSML are valid. Preserve a literal `<` in values and prose. | `dsml_every_cut_width_spacing_wrappers_and_closers`, `parameter_and_glm_pairs_keep_order_and_multiline_values`, `prose_examples_unknown_and_broken_calls_are_literal` |
| `textcalls_close_test.go` · `TestDSMLCloseLeftAfterCalls` | Remove an empty wrapper and trailing close around a real call, including its intervening newline. Preserve the real call. | `native_chat_keeps_real_calls_and_drops_only_wrapper_debris`, `responses_keep_done_snapshots_and_sequence_numbers_in_sync`. See `nothing_follows_a_native_chat_call_for_spaces_or_a_dsml_close` and `an_unoffered_example_does_not_disable_cleanup_after_a_real_call`. |
| `textcalls_close_test.go` · `TestDSMLBlockClosedWithCalls` | Read a double-pipe call with a `calls` close and optional opener. | `dsml_every_cut_width_spacing_wrappers_and_closers` |
| `textcalls_close_test.go` · `TestDSMLCloseAlone` | Strip an isolated closing tag, keep the prefix and retain a closing tag discussed in prose. | `dsml_every_cut_width_spacing_wrappers_and_closers`, `prose_examples_unknown_and_broken_calls_are_literal` |
| `textcalls_invoke_test.go` · `TestInvokeReportedParsed` | Read consecutive invokes and Claude or MiniMax wrappers. Stop at an invented result even if the next tool is offered. | `invoked_calls_stop_at_invented_results` |
| `textcalls_invoke_test.go` · `TestInvokeReportedRelayed` | Relay only the first real invocation to Chat. | `invoked_calls_stop_at_invented_results` and native Chat in `shared` |
| `textcalls_invoke_test.go` · `TestInvokeReportedAnthropicPassthrough` | A Messages relay preserves the lead and emits ordered `tool_use` blocks, raw input and a tool stop. | Messages in `shared`, `messages_and_gemini_preserve_written_argument_bytes_and_thinking`. Group selection belongs to batch 5. See `messages_reuse_the_unopened_text_index_and_pair_block_events`. |
| `textcalls_invoke_test.go` · `TestInvokeReportedResponsesPassthrough` | Responses output items agree with the completed snapshot, including when an invoke is left as text. | Responses in `shared`, `responses_keep_done_snapshots_and_sequence_numbers_in_sync`. See `unoffered_glm_and_invoke_stay_visible_and_invented_results_do_not` and `responses_scan_each_text_independently_and_only_convert_the_last_marker`. |
| `textcalls_invoke_test.go` · `TestInvokeReportedGeminiPassthrough` | Keep visible text and emit a `functionCall` in native SSE or a whole candidate. | Gemini in `shared`, `messages_and_gemini_preserve_written_argument_bytes_and_thinking`. Vertex transport belongs to batch 4c. |
| `textcalls_invoke_test.go` · `TestInvokeReportedTranslated` | Translate the first invocation into a Messages tool block in JSON and SSE. | `invoked_calls_stop_at_invented_results` and Chat to Messages in `shared` |
| `textcalls_invoke_test.go` · `TestResponsesTextCallsNumberOn` | Keep strictly increasing event numbers through held done events and inserted call events. | `responses_keep_done_snapshots_and_sequence_numbers_in_sync` |
| `relay_consistency_test.go` · `TestResponsesRelayTextMatchesCompleted` | Match visible deltas, text, part and item done events, final output and whole text with or without wrapper debris or native tools. | `responses_keep_done_snapshots_and_sequence_numbers_in_sync`. See `native_responses_drop_the_same_suffix_from_every_snapshot`. |
| `textcalls_whole_test.go` · `TestTextWrittenCallWhole` | Inspect a single Chat choice, including escaped brackets and `text/plain`. Preserve metadata, native calls and ordinary text. Handle multiple calls and refuse to manufacture one from torn JSON. | `shared`, `native_chat_keeps_real_calls_and_drops_only_wrapper_debris`, `hermes_objects_numbers_controls_and_glm_tails`, `prose_examples_unknown_and_broken_calls_are_literal`. See `whole_chat_distinguishes_wrapper_debris_native_calls_and_broken_bodies`. |
| `textcalls_whole_test.go` · `TestTextWrittenCallWholeTranslated` | A streamed Chat upstream can produce a buffered or streaming translated call. | Chat upstream rows in `shared`. Vendor-specific stream selection belongs to batch 3b. |
| `textcalls_pseudo_test.go` · `TestAntigravityPseudoCallOutOfHistory` | Remove a complete assistant call only if the answer repeats its result. Leave structured turns, user text, fragments, other names and unrelated results alone. | `pseudo_history_requires_a_repeated_result_in_an_assistant_text_turn`. Only the Antigravity adapter selects this helper in 0.1.17. Verify the adapter selects it on an Antigravity replay during subscription acceptance. |

`an_unpaired_tag_in_prose_does_not_disappear` checks a standalone opening tag at the end of a sentence. `chat_previews_distinguish_comparisons_and_markup_from_partial_tags` distinguishes HTML and comparisons from escaped markers. `responses_without_item_done_reserve_existing_output_indices` checks the call index against the final snapshot when the stream omitted a done event.

## Google Interactions

| Go test | What it asserts | Rust coverage |
| --- | --- | --- |
| `interactions_test.go` · `TestInteractionsStreamsAsGoogleDoes` | Translate the recorded request, including generation settings, and compare step types, indices, signatures, text, usage and the final marker. | `recordings` with `text.req.json` and `text.sse` |
| `interactions_test.go` · `TestInteractionsToolRoundTrip` | Check instructions, declarations, forced choice, argument deltas, call ID, both signatures, result naming and disabled choice on replay. | `recordings` with both tool turns and `turns_preserve_raw_calls_signatures_and_mixed_results` |
| `interactions_test.go` · `TestInteractionsAnyModel` | Reach a Chat provider, convert deltas, join whole text and map length and usage. | `through_chat` |
| `interactions_test.go` · `TestInteractionsKeyModels` | A model-restricted key must get a Google 403 before dispatch, an allowed model must work and keyless behavior must match Gemini. | Batch 7 caller-key policy. The route already calls the same Gemini handler. |
| `interactions_test.go` · `TestInteractionsKeepsNone` | Refuse previous IDs, continuation tokens, agents and background requests before dispatch. | `failures` compares the complete HTTP 400 envelope and checks that the provider was idle. |
| `interactions_test.go` · `TestInteractionsErrors` | Preserve pre-header HTTP rejection and end a committed stream with an error instead of completion. | `failures` and `live` |
| `interactions_test.go` · `TestInteractionsRequestShapes` | Translate text, attachments, file URIs, function errors, system text, schema, safety and choice. Reject unsupported tools. | `turns_preserve_raw_calls_signatures_and_mixed_results`, `format_choice_safety_and_generation_options`, `invalid_interaction_details_name_the_input_path` |
| `gemini_call_names_test.go` · `TestInteractionsResultWithoutNameIsNamed` | Recover a missing result name by call ID and give an orphan a usable name. | `shared` in `translation/gemini/interactions.rs` |

`typed_fields` checks the exact error message, HTTP status and absence of an upstream request for invalid history IDs, token limits, image settings, format entries, safety settings and JSON in `arguments`.

`non_object_arguments_survive_buffered_google_requests` checks the existing Gemini argument wrapper. `whole_steps_coalesce_text_and_keep_images_signatures_and_raw_arguments` checks step grouping, image forms, code output, usage fallback and argument spelling. `steps_survive_every_byte_and_final_record_without_separator` exercises UTF-8, CRLF, a final unterminated record and a model refusal. `live` also checks first text while the provider is paused, downstream cancellation, reset, missing finish and buffered failures.

## Differences observed on loopback

| Case | Behavior and regression test |
| --- | --- |
| A literal tool example in Markdown, quotation marks or a sentence | 0.1.17 may execute the example. Only an adjacent opening quote protects a marker. Inline backticks expire at a newline. A fence must start at a line margin, including a list or quote prefix. See `only_an_adjacent_opening_quote_marks_an_example`, `inline_code_ends_at_its_own_width_or_newline`, `fences_require_a_line_or_container_margin`, `backslash_in_a_code_span_does_not_escape_the_end` and `prose_examples_unknown_and_broken_calls_are_literal`. |
| Length limit or content filter during a written call | 0.1.17 may execute partial arguments or substitute `{}`. Keep the text and original stop reason if a call, parameter or wrapper is unfinished. A fully closed call can still run. Normal endings still tolerate missing delimiters. See `cutoff_requires_complete_delimiters_in_native_and_translated_replies`. |
| Missing Interactions error message | Return a fixed description instead of exposing the provider’s raw error object. Numeric status mapping still applies. |
| Argument tokens | 0.1.17 can reformat a decimal or round a large integer. Keep their spelling and key order, including stringified objects. `hermes_objects_numbers_controls_and_glm_tails` and `messages_and_gemini_preserve_written_argument_bytes_and_thinking` check the actual bytes. |
| Large Chat data lines | `long_chat_arguments_cross_the_wire_prefix_without_losing_a_byte` checks a marked line spanning the 64 KiB preview. A long ordinary line goes through immediately. The incremental pass cannot edit a marker first seen after the preview has already been sent. |
| Native Google tools | With streaming Interactions, the legacy routing layer can remove Google Search, URL context and code execution and add `AUTO`. Preserve the declarations and only send an explicit choice. `format_choice_safety_and_generation_options` checks the conversion. Hosted search belongs to T4-5. |
| Cache hints on Chat and Responses | The reference can synthesize `prompt_cache_key` during routing. The generic adapter leaves this to the [provider rules](gemini-coverage.md). |
| Failure after some buffered output | 0.1.17 can report partial text as completed after an in-stream provider error. Discard that text and return the Gemini 502. On reset or EOF without a finish, the reference made five attempts and had no final status within 14 seconds. The workspace ends the first failed attempt with 502. See `live`. Retry belongs to batch 5. |
| A provider ignores a request for SSE and replies with one complete JSON object | The reference returned 502 in the translation and buffered Gemini probes. The workspace already accepts complete JSON on those paths. Apply the same text and call handling as for the streamed answer. See [reply boundaries](protocol-ir.md#reply-boundaries). |

## Other routes

The following tests require machinery outside HTTP protocol conversion. They are listed to keep that responsibility visible. `textcalls::Names` and `textcalls::Stream` are reusable without a gateway or any I/O.

| Go test | Remaining assertion | Owner |
| --- | --- | --- |
| `quiet_whole_test.go` · `TestQuietWholeReplyStreamed` | Convert a whole answer containing a written call after group keepalives have already committed the stream. | Batch 5 |
| `textcalls_group_test.go` · `TestDSMLThroughGroup` | Select the answering member and keep a refused attempt out of the reply on every route. | Batch 5 |
| `textcalls_alma_test.go` · `TestDSMLAlmaResponsesThroughGroup` | Preserve an earlier reasoning item and read split DSML when either the first or a fallback member answers Alma. | Batch 5 |
| `textcalls_alma_test.go` · `TestDSMLAlmaResponsesPlugin` | Apply the same processing to a direct or grouped plugin reply. | `dsml_every_cut_width_spacing_wrappers_and_closers` checks the parser. Direct and grouped Alma plugin calls still need a subscription test. |
| `textcalls_glm_test.go` · `TestPluginGLMTextCall` | Return a custom Codex tool from a plugin GLM reply. | `parameter_and_glm_pairs_keep_order_and_multiline_values` checks GLM syntax. Verify a custom Codex tool through the plugin during subscription acceptance. |
| `plugin_textcalls_test.go` · `TestPluginTextWrittenCall` | Read written calls on the plugin provider path. | `messages_and_gemini_preserve_written_argument_bytes_and_thinking` covers translation. Verify a written call from the plugin host during subscription acceptance. |
| `search_textcalls_test.go` · `TestTextWrittenCallSearchRouted` | Read the final written call following a hosted search round. | T4-5 |
| `search_textcalls_test.go` · `TestTextCallRoundReleasesHeldAtEnd` | Release a partial mark when the search round ends without a stop. | T4-5, generic reset in `translated_marker_is_released_on_reset_before_the_failure` |
| `search_found_test.go` · `TestSearcherAskedWhereItSearches` | Use a written DSML search call, return the answer and remove the DSML block. | T4-5 |
| `codeassist_test.go` · `TestCodeAssistTextCalls` | Decode split `call:default_api:` notation and provider-specific names in the subscription bridge. | `written_calls` and `preserve_prose_around_printed_calls` in `code_assist/replies.rs`. |
| `claude_text_calls_test.go` · `TestClaudeTextToolCallsAreMadeForReal` | Ask the running Claude process to execute a written line and return its real call. | `print_bracket_line`, `terminal_bracket_line`, `a_real_tool_takes_priority_without_correction`. |
| `claude_text_calls_test.go` · `TestClaudeTextToolCallsAskedOnce` | Request execution at most once. | `repeated_written_invocation_is_returned_verbatim_once`, `translated_reply_keeps_the_second_written_invocation_as_text`. |
| `claude_text_calls_test.go` · `TestClaudeTextToolCallsWithoutInput` | Preserve written lines when there is no process input. | `written_invocation_without_a_corrective_input_is_verbatim` covers disabled tools. `print_correction_falls_back_when_cli_has_closed_its_input` covers closed input with tools enabled. Interactive PTY write failure still needs a separate platform check. |
| `claude_text_calls_test.go` · `TestClaudeTextCallsHoldsOnlyTheLine` | Hold just the pending line and preserve mid-line lookalikes. | `midline_control`, `similar_openings_and_midline_xml_keep_their_utf8_text`, `concurrent_utf8_and_invoke_corrections_are_isolated`. |
| `claude_text_calls_test.go` · `TestClaudePromptSaysPastCallsAreARecord` | Explain transcript lines to a new or continuing process only when needed. | `print_history`, `terminal_history`, `midline_control`. |
| `claude_text_calls_test.go` · `TestClaudeTextToolCallsUnstreamed` | Re-ask for execution on the whole-message retry path. | `print_whole_line`, `terminal_whole_line`, `a_corrected_json_tool_call_accepts_a_streaming_client_result`. |
| `claude_text_calls_test.go` · `TestClaudeTextInvokeCallsAreMadeForReal` | Re-ask for bare or wrapped Claude invokes. | `print_bare_invoke`, `terminal_bare_invoke`, `print_wrapped_invoke`, `terminal_wrapped_invoke`. |
