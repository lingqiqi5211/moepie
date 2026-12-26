# Gemini test map

The reference is 0.1.17 at `53919f2f82`. File names below refer to
`internal/gateway/`. The tables distinguish individual assertions on
`generateContent` from tests that use the same payload inside another
service. A later batch in the last column means that part has no parity
claim here. See [conversion rules](protocol-ir.md), [stream boundaries](../contracts/sse-events.md)
and [scenario counts](../../tests/conformance/README.md).

## Where to look

| Reference | Implementation | Checks |
| --- | --- | --- |
| `gateway.go`, `gemini.go` | `moepie-gateway/src/{gemini,chat,translate,discovery}.rs`, `moepie-core/src/providers.rs` | [Baseline](../../tests/conformance/tests/baseline/), [shared](../../tests/conformance/tests/translation/gemini/mod.rs), [requests](../../tests/conformance/tests/translation/gemini/requests.rs) |
| `gemini.go`, `gemini_call_names.go`, `ir.go`, `codeassist.go` | `moepie-protocol/src/gemini.rs`, `request/gemini.rs`, `request/gemini/{config,turns}.rs`, `request/history.rs`, `wire.rs` | [Request tests](../../tests/unit-rust/tests/gemini_requests.rs) |
| `gemini_signature.go`, `gemini_sigstore.go` | `moepie-protocol/src/signature.rs`, `moepie-core/src/fs_store/signatures.rs` | [ID and file tests](../../tests/unit-rust/tests/gemini_signatures.rs), [two-turn HTTP tests](../../tests/conformance/tests/translation/gemini/signatures.rs) |
| `gemini.go`, `sse.go`, `sniff.go`, `ir.go` | `moepie-protocol/src/reply/gemini.rs`, `reply/{decode,encode}/{gemini,media}.rs`, `reply/usage.rs` | [Reply tests](../../tests/unit-rust/tests/gemini_replies.rs), [real stream endings](../../tests/conformance/tests/translation/gemini/endings.rs) |

`shared`, `requests::shared`, `signatures::replay` and the named baseline
checks run against both binaries. `local`, `signatures::storage`, `endings`
and the unit tests exercise the workspace implementation. Rust names below
are test names, unique prefixes or scenario labels within those files.

## Endpoints, input and generation options

| Go file and test | Reference assertions | Rust checks and boundaries |
| --- | --- | --- |
| `gateway_test.go` · `TestGeminiClientChatUpstream` | System, history ID, lowercased declarations, medium effort and cap reach Chat. A fragmented call, thoughts and text produce three parts with STOP and separate thought counts. Also checks JSON, 404, count and list. | `gemini_effort_and_sampling_reach_chat`, `schema_keywords_and_allowed_names`, `idless_calls_pair_fifo`, baseline `protocols::matrix`, `interleaved Chat calls`, `gemini_validation`, `separate_text_signature_and_late_usage` cover the pieces. The exact combined fixture is not replayed. |
| `gateway_test.go` · `TestGeminiRequestValidation` | Six invalid bodies on each POST return 400 INVALID_ARGUMENT with zero calls, a valid body uses the URL model. | `requests::shared` tests all 18 rejections, `shared` and the matrix check URL routing. |
| `gemini_upstream_test.go` · `TestCustomGeminiUpstream` | Custom versioned base path, SSE query, only Google credentials, contents without body routing fields, concatenated JSON and live Chat, Messages and Gemini replies. | `protocols::matrix`, `shared` slash and tag, `native_bytes_and_owned_keys`, `images_sources_usage_and_call_ids`, `endings::live`. The fixtures use root and versioned bases, without the extra `/proxy` prefix. |
| `gemini_gen_config_test.go` · `TestGeminiGenConfigReachesTheGeminiAPI` | Camel and snake spellings, top-k, seed, penalties, media, modalities, speech and format survive alongside temperature. Omit candidate count and absent options. | `requests::shared` generation options, `tools_and_generation_config`, `protocols::matrix`. |
| `gemini_gen_config_test.go` · `TestGeminiGenConfigDrawModelKeepsMagpiesModalities` | Image models override modalities while keeping top-k. | `tools_and_generation_config` exercises the image override and normal top-k. |
| `gemini_image_config_test.go` · `TestGeminiImageConfigReachesTheGeminiAPI` | Preserve requested image settings, omit unrequested settings, support both methods. | `shared` selection, `tools_and_generation_config`, `protocols::matrix`. These sample the options rather than every image size. |
| `gemini_image_config_test.go` · `TestGeminiImageConfigGoesToTheGeminiAPIBesideChat` | A buffered client uses Gemini for image settings and otherwise prefers Chat. | `shared` tests both choices and the streaming preference. |
| `gemini_image_config_test.go` · `TestGeminiImageConfigReachesCodeAssist` | Preserve settings inside the Code Assist request wrapper. | T2-3. |
| `effort_test.go` · `TestGeminiRequestEffort` | Level, snake case, low and xhigh budgets, automatic, zero and include-only behavior in parsing and trace lookup. | `gemini_effort_and_sampling_reach_chat` checks the actual outbound value. Trace lookup belongs to 6a. |
| `gemini_level_test.go` · `TestGeminiLaterGenerationsToldALevel` | Use levels for newer generations, handle medium on Flash vs Pro, use budgets on older models. | `levels_and_budgets` for Chat and Responses. Account dispatch belongs to T2-3. |
| `gemini_level_test.go` · `TestGeminiGeneration` | Recognize versions including later multi-digit versions and path prefixes, reject unrelated names. | `levels_and_budgets` checks resulting fields, including 4, 10, Gemma and an embedded name. |
| `format_test.go` · `TestStructuredOutputOnGemini` | Preserve JSON MIME and response schema to Google and parse a schema back into structured output. | `structured_output_and_declarations_keep_user_properties` checks the Gemini API and Chat. Code Assist wrapper in T2-3. |
| `gemini_tools_test.go` · `TestParseGeminiAllowedFunctionNames` | Eight combinations of ANY, AUTO, VALIDATED and NONE with one, several or no allowed names. No excluded name in outbound tools. | `schema_keywords_and_allowed_names` checks all eight across four builders and Chat choice. Code Assist in T2-3. |
| `required_tools_test.go` · `TestRequiredEmptyAllowlistTranslation` | Reject translations after a required filter removes all functions. | `requests::shared` checks 400, message and idle upstream for Gemini to Chat. Other clients have separate tool parsers. |
| `required_tools_test.go` · `TestRequiredAllowlistStillPermitsSearchAndPassthrough` | Search remains callable and a native relay can handle its own list. | `requests::shared` checks search, `requests::local` checks native mixed declarations byte for byte. |
| `required_tools_test.go` · `TestUnfilteredRequiredChoicesStillForward`, `TestEmptyGeminiAllowlistRejectedBySubscriptionPaths` | A required choice without a filter can proceed. Subscription paths must reject a filtered empty list. | `schema_keywords_and_allowed_names` covers unfiltered ANY. Subscription dispatch in T2-3. |
| `tool_choice_none_test.go` · `TestToolsOffWithoutToolsPerBuilder`, `TestToolsOffWithoutToolsNotSentToVendor` | No fabricated tools or Google `toolConfig` for an empty list. Direct builders and final vendor bodies have different handling of Responses `none`. | `system_and_result_media_stay_in_their_slots` checks the Gemini builder. Vendor overrides in 3. |
| `gemini_native_tools_test.go` · `TestGeminiClientKeepsGoogleTools` | One Gemini call retains `urlContext` and `codeExecution` in order. | `requests::shared` generation options. |
| `gemini_native_tools_test.go` · `TestChatGoogleTools` | Separate Google search, context and code execution from the ordinary function. | `tools_and_generation_config`. |
| `gemini_native_tools_test.go` · `TestCodeAssistSendsGoogleTools`, `TestCodeAssistDecodesRanCode` | Search and Google tools depend on model and enabled functions. Render executed code, language and output in order. | `tools_and_generation_config`, `executable_code_and_its_output_stay_in_order` cover common parts. T2-3 handles Code Assist. |
| `gemini_native_tools_test.go` · `TestGeminiStreamGrounding` | Split queries, deduplicate URLs, default a title to the URL and emit grounding only for a search in JSON and SSE. | `search_grounding_deduplicates_by_url`, `image_and_search_from_each_upstream`, `images_sources_usage_and_call_ids`. |
| `search_test.go` · `TestWebSearchAskedOfEachAPI` | Recognize each API's search declaration and select server-side search where supported. | `custom_history_search_and_detached_text`, `tools_and_generation_config` cover Gemini. Host-dependent support in 3 and 4b. |

## Turns, files and calls

| Go file and test | Reference assertions | Rust checks and boundaries |
| --- | --- | --- |
| `gemini_call_id_stable_test.go` · `TestGeminiIdlessCallIDsDeterministicPrefix`, `TestGeminiIdlessCallIDsSkipExplicitCollisions` | Appending turns keeps an existing prefix stable. Reserve explicit IDs on calls and results before generating IDs. | `idless_calls_pair_fifo_and_reserve_future_ids`, `requests::shared` idless parallel calls. |
| `gemini_call_names_test.go` · `TestGeminiFunctionPartsAlwaysNamed` | Name calls, replies, synthetic answers and orphans even when history is incomplete. | `late_results_and_orphans_retain_their_ids`, `call_history_restores_signatures_and_missing_answers`, `custom_history_search_and_detached_text`. |
| `gemini_call_names_test.go` · `TestGeminiRelayNamesItsResults` | Preserve an already named body, repair empty names by ID or use a fallback. | `native_bytes_and_owned_keys`, `requests::local`. |
| `gemini_call_names_test.go` · `TestInteractionsResultWithoutNameIsNamed` | Recover the name of an Interactions result and tolerate an orphan. | [Interactions](textcalls-coverage.md) · `shared`. |
| `gemini_first_turn_test.go` · `TestGeminiHistoryOpeningWithModel`, `TestGeminiHistoryOpeningWithUserUnchanged`, `TestNonGeminiHistoryOpeningWithModelUntouched` | Add an opening user prompt only when needed on Google. Keep both calls and results in a user-led conversation. | `continuation_is_specific_to_gemini`, `call_history_restores_signatures`, `requests::shared` idless parallel calls. |
| `gemini_model_last_test.go` · `TestGeminiContentsNeverEndWithModel` | Add a continuation or summary prompt to a model-ended conversation. Preserve an existing final user. | `continuation_is_specific_to_gemini` samples ordinary and summary cases. `requests::shared` checks user-ended length. |
| `gemini_model_last_test.go` · `TestGeminiToolResponseTurnHoldsNoText` | Group responses apart from later user text. | `no_duplicate_answer_or_image`, `late_results_and_orphans`, `partial_batches_keep_the_source_order`. |
| `gemini_model_last_test.go` · `TestAgyBackgroundTextAfterToolResultStaysUser` | Treat the report following a tool answer as user text. | Common separation in `no_duplicate_answer_or_image`. Antigravity in T2-3. |
| `gemini_model_last_test.go` · `TestVertexNeverAskedEndingWithModel`, `TestVertexRelayNeverEndsWithModel` | Repair the last role on built and relayed Vertex requests without losing reports or changing valid history. | 4b. |
| `gemini_pending_call_test.go` · `TestGeminiInterruptedCallIsAnswered`, `TestGeminiMessagesClientInterruptedCall` | An interrupted exchange gets a named synthetic result before the next turn. | `call_history_restores_signatures_and_missing_answers`, `partial_batches_keep_the_source_order` check the builder. Subscription transports in T2-3. |
| `gemini_pending_call_test.go` · `TestGeminiParallelCallsOneAnswered`, `TestGeminiAnsweredCallsUnchanged` | Fill only missing answers. Keep an answered batch intact. | `partial_batches_keep_the_source_order`, `requests::shared`, `signatures::replay`. |
| `gemini_pending_call_test.go` · `TestPairFunctionTurnsShapes` | Exercise mixed answer and user turns, missing and detached answers and boundaries between calls. | `partial_outputs_precede_user_commentary`, `late_results_and_orphans`, `split_function_responses_stay_in_their_batch`, `an_orphan_cannot_displace_a_real_result`. These target equivalent shapes through public codecs. |
| `gemini_pending_call_test.go` · `TestGeminiDropsASecondAnswer`, `TestSecondAnswerDroppedWithItsImages` | Drop duplicate answers with their images, allow a later new call to reuse the ID. | `no_duplicate_answer_or_image_and_reissued_id_can_be_answered`. |
| `gemini_pending_call_test.go` · `TestGeminiClientUnnamedCallsAnsweredInOrder` | Use FIFO for two ID-less calls of the same name. | `idless_calls_pair_fifo`, `requests::shared` verify IDs and outputs. |
| `chat_empty_assistant_test.go` · `TestChatEmptyAssistantLeftOutFromGemini` | Avoid an empty model turn. | `continuation_is_specific_to_gemini` covers actual model turns. `silent_model_joins_the_next_user_run_only` exercises the reverse direction. Empty Chat history is also in the differential probes. |
| `attachments_test.go` · `TestGeminiSnakeCaseParts`, `TestGeminiSnakeCaseImageReachesUpstream` | Normalize SDK field names without changing argument keys and deliver the image. | `native_bytes_and_owned_keys`, `requests::shared` tool JPEG. |
| `attachments_test.go` · `TestChatFilePart` | Recognize Chat file data and file IDs, convey a file or its description. | Existing Chat file translation checks and `function_result_files_and_detached_images` for Gemini files. The latter uses Gemini result parts. |
| `attachments_test.go` · `TestHeldGeminiStreamSendsNoComment` | No synthetic comment when holding a Google stream. | The encoder sends only data frames in `shared` and `endings::live`. Holding for retries belongs to 5. |
| `base64_input_test.go` · `TestStdBase64`, `TestStdBase64Body`, `TestGeminiStdBase64SystemFirst`, `TestURLSafeBase64ReachesUpstreamAsStandard` | Standardize URL-safe data in system images, turns, files and tool results. Preserve ordinary data. | `native_bytes_and_owned_keys`, `system_and_result_media_stay_in_their_slots`, `requests::shared` JPEG and baseline PNG. `TestWhitePNGFixtureIsURLSafe` checks the Go fixture itself. |
| `gemini_function_parts_test.go` · `TestGeminiFunctionResponseImage`, `TestGeminiFunctionResponseImageReachesUpstream` | A model or user result can include JPEG data, also in snake case. Keep the text, send a user answer and include the image. | `requests::shared` checks the model snake case over HTTP. `result_json_and_image_follow_the_call` checks the other builders. Antigravity in T2-3. |
| `gemini_function_parts_test.go` · `TestGeminiFunctionResponseFile`, `TestGeminiFunctionResponseImageIsATools` | Separate non-image files from results. Distinguish a tool image from a current user image for model capability filtering. | `function_result_files_and_detached_images`, `result_json_and_image_follow_the_call`. Capability filtering in 4b and 5. |
| `image_input_test.go` · `TestGeminiNonImageFileTranslation`, `TestGeminiTextOnlyBodyKeepsNonImageFileData` | Keep PDF and audio as attachments or original Google data. A text-only guard must not strip them as images. | `system_and_result_media_stay_in_their_slots`, `function_result_files_and_detached_images`. Guard in 4b and 5, subscriptions in T2-3. |
| `audio_input_test.go` · `TestChatAudioReachesGemini`, `TestChatToolAudioReachesGemini` | Preserve audio MIME and bytes. Place tool audio after the result. | `system_and_result_media_stay_in_their_slots` checks MP3 input and WAV output. |
| `gemini_image_test.go` · `TestGeminiImageModelReturnsItsImage`, `TestCodeAssistStreamsImages` | Keep text and image order, suppress thought images. Check the provider path and streaming Code Assist. | `requests::shared`, `media_between_blocks_keeps_indices_and_order`, `every_byte_can_be_an_sse_boundary`. Code Assist transport in T2-3. |

## Signatures, replies and interruptions

| Go file and test | Reference assertions | Rust checks and boundaries |
| --- | --- | --- |
| `gemini_signature_test.go` · `TestSignedID`, `TestShortenedIDHasNoSignature`, `TestOldSignedIDsStillRead` | Round trip valid and opaque bytes, accept old markers, reject truncated lengths, malformed encodings and false matches. | `length_marks_and_legacy_ids`, `files_are_verified_refreshed_and_pruned`. |
| `gemini_signature_test.go` · `TestLongSignatureGivesShortID`, `TestKeptSignatureGoneOrChanged` | A large signature yields a short reference. A missing or altered file cannot supply a signature. | `signatures::replay`, `signatures::storage`, `files_are_verified_refreshed_and_pruned`. |
| `gemini_signature_test.go` · `TestUnkeptSignatureRidesInTheID`, `TestOldSignaturesPruned` | If storage fails, carry the signature inline. Remove unused old files, refresh recent uses. | `signatures::storage`, `files_are_verified_refreshed_and_pruned` include a blocked directory and an aged but reused entry. |
| `gemini_signature_test.go` · `TestShortenedIDGoesUnsigned`, `TestFortyCharacterIDThroughGateway` | A 40-character call reference works. Shortening it to 30 sends the skip value and no invalid signature. | `signatures::replay`, `signatures::storage` and `call_history_restores_signatures` exercise the direct Gemini path. Chat compatibility in 3 and Code Assist in T2-3. |
| `gemini_signature_test.go` · `TestGeminiCallsWithoutSignature` | Unsigned turns use the skip value, signed turns preserve their signed parts. Other hosts must not get Google extras. | `issuer_is_checked_in_both_directions`, `call_history_restores_signatures`, `requests::shared`. Host-specific Chat fields in 3. |
| `gemini_signature_test.go` · `TestGeminiThoughtSignatureThroughPi`, `TestGeminiThoughtSignatureThroughAnthropic` | Carry signed IDs over two client turns, then restore Chat `extra_content.google.thought_signature` and both original IDs. | `signatures::replay` covers direct Gemini with Chat, Messages and Responses clients in JSON and SSE. The specified Chat upstream is batch 3b. |
| `reasoning_state_gemini_test.go` · `TestGeminiSignaturesGoBackAsTheyCame` | Five turns, only the first parallel call signed, signed visible text restored. | `requests::shared` idless calls. Code Assist wrapper in T2-3. |
| `reasoning_state_gemini_test.go` · `TestGeminiReplyKeepsSignatures` | Parallel calls and a separate signed empty text part keep their signatures in JSON and SSE. The Google call ID carries no suffix. | `separate_text_signature_and_late_usage_survive_parallel_calls` checks wrapped candidates. |
| `reasoning_state_gemini_test.go` · `TestGeminiCallSignatureRidesInTheID` | Other clients return call signatures via IDs, keep the readable text and receive no Google text signature. | `images_sources_usage_and_call_ids`, `signatures::replay`, `issuer_is_checked_in_both_directions`. Code Assist connection in T2-3. |
| `reasoning_state_claude_codex_test.go` · `TestGeminiSignatureIsNotSealedAsClaudes` | A Gemini signature cannot become Claude's opaque reasoning. | `issuer_is_checked_in_both_directions`, `images_sources_usage_and_call_ids` check foreign history and replies. |
| `gemini_empty_reply_test.go` · `TestGeminiEmptyReplyIsAnError` | STOP without visible parts, thought only or just usage cannot produce normal success. Text and a thinking limit can. Also checks repeat attempts. | `endings::empty`, `thought_only_usage_and_partial_candidates` and the shared matrix cover output. Retries in 5. |
| `gemini_empty_reply_test.go` · `TestGeminiEmptyRepliesAskedAgain`, `TestLateRestsEmptyReply`, `TestGeminiEmptyReplyGroupFailover` | Retry through several empties, return one generation or a final error, fail over without resting the member. | 5, including per-attempt accounting. |
| `gemini_upstream_cut_test.go` · `TestGeminiUpstreamEndedShort`, `TestGeminiNonStreamEndedShort` | A cut candidate cannot finish a translated stream or return a partial JSON success. Accept complete replies. | `endings::errors`, `endings::live`, `protocols::matrix`. |
| `gemini_upstream_cut_test.go` · `TestGeminiEnds` | Ordinary and wrapped candidates require a finish. Usage-only and blocked records do not themselves describe a cut. | `thought_only_usage_and_partial_candidates`, `separate_text_signature_and_late_usage`, `endings::empty`. Empty output validation is separate. |
| `gemini_relay_cut_test.go` · `TestGeminiRelayEndedShort` | Keep partial text, append a provider-prefixed 502 UNAVAILABLE data event without an event name. Whole and usage-only streams do not get this error. | `shared` relay cut, `endings::errors`, `endings::empty`, `endings::live`. |
| `sniff_test.go` · `TestSniffGeminiUsage`, `gateway_test.go` · `TestUsagePromptCountsCacheWrites` | Read prompt, cached, candidate and thought counts. Include cached input in totals. | `images_sources_usage_and_call_ids`, `separate_text_signature_and_late_usage`. `wrapped_google_counts_nested_usage_and_model` checks the raw envelope. `wrapped_google_reports_the_vendor_and_bills_once` checks the signed Code Assist and Antigravity relays, traces and ledger. |
| `response_id_test.go` · `TestEncoderUsageKeepsActualClientResponseID`, `TestGatewayPersistsTranslatedClientResponseID` | Record the ID actually sent, independent of item IDs. | `images_sources_usage_and_call_ids` checks client IDs. Recording and persistence in 6a. |
| `key_limit_test.go` · `TestGeminiPathModel` | Read the method after the final colon, including a tag in the model. | `shared` slash and tag checks the encoded upstream path. The model limiter is in 6b. |
| `member_test.go` · `TestGeminiReplyNamesAskedModel`, `TestReplyNamesAskedModel` | Keep the requested name in the response, the real name in traces. | `shared` checks `modelVersion` on relay. `wrapped_google_native_hides_both_versions` and `wrapped_google_whole_replaces_only_model_fields` cover the outer and nested fields. The extra nested rewrite protects restricted clients on custom relays where 0.1.17 only rewrote the outer version. |
| `redact_test.go` · `TestCountTokensEstimateRedacted` | Gemini counts the original content locally, both direct and wrapped. | `shared` asserts both counts with the provider idle. Privacy rules in T5-1. |
| `stream_error_model_test.go` · `TestStreamErrorNamesTheModel` | Gemini has no separate model field on an SSE error. | `shared` relay cut checks the error object and `endings::errors` checks the envelope. No dedicated negative assertion on an extra outer field. |
| `usage_cache_agent_test.go` · `TestAgentReadsCacheTokensOnEveryRoute`, `usage_cache_test.go` · `TestUsageRecordsCacheTokensOnEveryRoute` | Client sees prompt and cache read counters without an invented Google cache write. Log records all routes. | `images_sources_usage_and_call_ids`, `separate_text_signature_and_late_usage` exercise a different set of counters. Cross-route log in 6a. |
| `reasoning_state_responses_test.go` · `TestResponsesSealedReasoningStaysWithResponses` | Send a summary to Gemini and withhold the encrypted Responses item. | The reply matrix exercises readable reasoning. `issuer_is_checked_in_both_directions` targets Google and Claude only. No exact sealed Responses fixture in that test. |
| `responses_instruction_roles_test.go` · `TestResponsesInstructionsOtherAPIsUnchanged` | Building for Gemini preserves the instruction selection and leaves the Responses request reusable. | The matrix exercises a Responses client. The Go mutable builder identity check has no equivalent in the immutable Rust encoder. |

## Call IDs after switching models

`signatures::switches` checks inline and file-backed IDs from all four clients
against Chat, Responses and Messages. `unsignCalls` in the reference and
`gemini::restore` here restore both IDs on every translation. Only the Gemini
encoder writes a recovered signature. `issuer_is_checked_in_both_directions`
checks the issuer of a thinking block, a separate rule from call ID handling.

Native Chat strips a valid suffix from `tool_calls[].id` and `tool_call_id`.
`signatures::chat_bytes` verifies that other bytes survive, including matching
strings in unrelated fields. Missing files and cut IDs leave both fields
untouched. Native Messages and native Responses keep even valid suffixes as
in 0.1.17. Restoring `extra_content` for a Google-compatible Chat host belongs
to batch 3b.

## Differences observed on loopback

The comparison uses the same synthetic upstream with each executable.
Tests compare JSON values, argument text, SSE content and terminal events.
The extra probes also capture every submitted request, including the first
attempt when the reference retries. A timeout in that probe says nothing
about the eventual reference status.

| Observation | Reason and checks |
| --- | --- |
| JSON arguments retain their original spelling. | `images_sources_usage_and_call_ids` and `every_byte_can_be_an_sse_boundary` check raw arguments. A JSON object supplied as a string in Messages input becomes an object in Gemini. |
| An object or array used as result text is compact JSON, including nested `output` and `error` values. | `result_json_and_image_follow_the_call` and `compact_result_text_keeps_numbers_order_and_literal_strings` check readable Unicode, original numbers and key order. A string result remains literal. The local estimator counts the UTF-8 text sent to the model. |
| A detached or late tool answer can change position. | Keep a real answer with the matching open call. Keep detached content, including its images, in user order. The reference can invent an interruption when it encounters an unrelated answer first. See `an_orphan_cannot_displace_a_real_result`, `function_result_files_and_detached_images` and `split_function_responses_stay_in_their_batch`. Chat's image notice also differs in wording. |
| A signed Google thought disappears from Messages history. | Claude cannot verify it. Removing a thought-only assistant can join consecutive user turns. `issuer_is_checked_in_both_directions` and `silent_model_joins_the_next_user_run_only` check the issuer and turn boundaries. |
| A custom Chat tool, free-form input or a Google search declaration survives. | `custom_history_search_and_detached_text` and `requests::local` preserve custom definitions, the original input and mixed native Google tools. For an unrecognized host the reference can rebuild a search request, compact history and remove the search. Provider-specific search support and delegated search belong to 3, 4b and T4-5. A translated custom tool's explanatory sentence also differs. |
| A streamed Messages call may use a later block index. A Responses summary may span two items. | A visible image keeps its own position between thoughts, text and calls. `media_between_blocks_keeps_indices_and_order` checks the indices and argument deltas. `image_and_search_from_each_upstream` checks image and source data. The three random seeds produced 19 index differences and one summary split, with the same thought text and usage. |
| Output from a whole JSON reply or a final Responses snapshot can be visible when the reference returned 502 or dropped text. | Apply the existing Chat, Responses and Messages whole-reply rules. Keep interleaved arguments by call, including when text interrupts them. See `content::parallel`, `images_sources_usage_and_call_ids` and the [Messages end conditions](messages-coverage.md). A partial candidate with no finish fails even in a whole JSON body. |
| Error text, status and timing can differ. | A buffered error discards the partial answer. SSE keeps the prefix and ends with one client error. Ignore malformed data lines and empty error markers as in the other codecs. Redact the configured key. Surface upstream HTTP 429 before committing a stream. Translate a Messages refusal to `SAFETY` under the existing refusal rule. See `endings::live`, `endings::errors`, `endings::empty` and `requests::local`. The reference can retry, wait, prefix diagnostics differently or return a successful fragment. Routing decisions and retries belong to 5. |
| Additional headers, request hints and catalog fields vary. | Do not copy caller credentials to Google. Model-specific caps, billing-line removal and generated `prompt_cache_key` depend on later vendor, model and routing work. `shared` verifies the provider header and selection. With only a Gemini endpoint the workspace model detail uses an empty `native_endpoints` array where the reference omits the field. Local count JSON omits a trailing newline. |

The fixed probe uses 207 request cases and 424 reply cases in each of two
modes, one write and one byte per write. Both modes gave the same workspace
request captures and reply digests. All 207 request statuses matched the
reference. Of the 207 comparisons, 119 also matched on the first submitted
body. The remaining comparisons include one `previous_response_id` rejected
locally by both programs, with no upstream request. Differences in generated
item IDs, JSON field order and explicit zero cache counters can also show up
in raw header-probe output.

Of the 424 reply digests, 244 matched in one write and 238 in byte writes.
The reference exceeded the 14-second probe timeout in 82 and 88 cases
respectively. Each timeout had four to eight captured upstream attempts.
The six additional timeouts were SSE labeled as JSON from Chat, Responses
and Messages to both Gemini methods. The workspace recognized the stream
in either write pattern and closed all HTTP bodies cleanly. These counts
include deliberately malformed, interrupted and refused replies.

The randomized probe uses seeds 41, 67 and 107, 48 inputs for each of
seven directions and 48 replies per direction for both JSON and SSE. Of
1,008 normalized request comparisons, 572 matched. The differences were
in histories sent from Gemini and Google tools on the native path, as
described above. Of 2,016 reply comparisons, 1,996 matched. The 20 streaming
differences are the indices and summary split above. These probes do not
count toward the shared scenario totals.

## Related checks owned by other batches

The inventory includes helpers with shared route lists as well as tests that
mention Google directly. A Gemini *model* in a Chat body triggers different
Go code from a Gemini wire request. In particular `geminiToolTypes` uses the
body's `model` and the OpenAI-style tool list. The direct Google path builds
`parametersJsonSchema` and selects the model in the URL. `plainSchema` is
for the Antigravity branch of `buildCodeAssist`.

| Go file and test | What the reference checks | Owner |
| --- | --- | --- |
| `antigravity_display_items_test.go` · `TestGeminiToolTypesItemsBeforeEnum` | Infer array or object from children before looking at enum values. A plain string enum still implies a string. | 3 |
| `antigravity_display_items_test.go` · `TestAntigravityItemsOnlyOnArrays` | Restrict array and object keywords to the correct schema positions and retain the display choices. | T2-3 |
| `codeassist_test.go` · `TestBuildCodeAssistForGemini`, `TestCodeAssistDecoder`, `TestCodeAssistToolImagesAfterEveryResponse` | Wrap the model and instruction, exclude Claude state, decode signed calls, usage and errors, put images in the positions required by the account. | T2-3. Common cases in `issuer_is_checked_in_both_directions`, `separate_text_signature_and_late_usage` and `system_and_result_media_stay_in_their_slots`. |
| `codeassist_search_test.go` · `TestSmallModelOfGemini` | Choose Flash from a discovered set of agent, Pro and Flash models. | T2-3 |
| `side_effort_test.go` · `TestSearcherEffortOnGemini` | Carry the searcher's low, medium or high effort through Messages to the Antigravity Code Assist request. Leave the level absent by default. | T2-3 |
| `agy_agent_test.go` · `TestAgyAgent`, `TestAgyToolResultsAreTheUsers` | Identify the agent in records. Preserve the tool reply as a user turn even if the caller labeled it as a model. | T2-3. Direct API role conversion in `requests::shared`. |
| `agy_subagent_test.go` · `TestAgySubagentMoved`, `TestAgySubagentKept` | Apply the configured subagent model and thinking override, preserve the lead and unchanged selections. | T2-3 and agent settings |
| `antigravity_cloak_test.go` · `TestOnlyAntigravityIsSentThePromptReworded` | Restrict prompt rewriting to the selected account and preserve the caller's prompt. | T2-3 |
| `copilot_gemini_required_test.go` · `TestCopilotGeminiTakesToolsFit` | Remove duplicate declarations and invalid nested required names on Copilot's Chat endpoint before its first attempt. | T2-4 |
| `draw_test.go` · `TestChatModelsGeminiPartsAreImages` | Extract image data and accompanying text for the image generation endpoint. | T4-5 |
| `affinity_silent_cache_test.go` · `TestAffinitySilentCacheGeminiRestartAndSmall` | Infer a cache write from prompt size, reuse a key across turns and support restart. | 5 and 6a |
| `key_accounts_test.go` · `TestGatewayKeyAccountsCountTokens` | Count locally for Gemini even under an account restriction. | `shared` checks no dispatch. Account restriction in 7. |
| `key_models_list_test.go` · `TestKeyListSeesChangesNextRequest` | Refresh model lists after group and key changes. | 4b and 7 |
| `key_models_test.go` · `TestGatewayKeyModelsHoldAKey`, `TestGatewayKeyModelsHoldCountTokensAndSystemOne` | Enforce key restrictions on generation, count, routing decisions and fallback. | 7 |
| `plugin_reload_models_test.go` · `TestPluginModelsListedWhileTheHostReloads`, `plugin_test.go` · `TestPluginProvider` | Preserve listed and routable plugin models across reload. Route a Gemini stream through the plugin and honor sign-out and limits. | T2-1 |
| `interactions_test.go` · `TestInteractionsStreamsAsGoogleDoes`, `TestInteractionsToolRoundTrip`, `TestInteractionsAnyModel` | Interaction events, signed calls across turns and fallback to another wire format. | [Interactions](textcalls-coverage.md) · `recordings`, `through_chat` |
| `interactions_test.go` · `TestInteractionsKeepsNone`, `TestInteractionsRequestShapes`, `TestInteractionsErrors`, `TestInteractionsKeyModels` | Stateless input, structured output, safety, errors and model access. | [Interactions](textcalls-coverage.md) · `failures`, `live` and request tests. Model restrictions in batch 7. |
| `textcalls_invoke_test.go` · `TestInvokeReportedGeminiPassthrough`, `TestInvokeReportedResponsesPassthrough` | Convert an invocation embedded in text into a call on a relayed response. | [Written calls](textcalls-coverage.md) · `shared` and native relay tests |
| `gemini_schema_test.go` · `TestGeminiToolTypesCuaDriverDrag`, `TestGeminiToolTypes` | Infer missing types for nested arrays, enum, const, default, union and reference schemas on Gemini-named models. Other models' bytes remain unchanged. | 3 |
| `gemini_bool_schema_test.go` · `TestGeminiToolTypesDropsBooleansAndXKeys` | Remove boolean schema positions and extension keywords, keep similarly named fields and untouched schemas. | 3 |
| `gemini_bool_schema_test.go` · `TestAntigravityBooleanSchemaAndXKeys`, `TestPlainSchemaBooleansAndXKeysEverywhere` | Flatten Antigravity parameters, prune false entries and dangling required names while retaining user property names. | T2-3 |
| `gemini_compat_cut_test.go` · `TestGeminiCompatRelayEndedShort`, `TestGeminiCompatTranslatedEndedShort` | Treat a compatible Chat sentinel differently from bare EOF and complete calls with the correct reason. | 3 |
| `gemini_compat_cut_test.go` · `TestGeminiCompatFinishAfterPartialLine`, `TestGeminiCompatRelayedCallsHaveAnIndex` | Place a repaired finish on its own line, number missing call indices and sign IDs. | 3 |
| `gemini_thought_tag_test.go` · `TestGeminiMarkedThoughtTagLeftOut`, `TestChatMarkedThoughtTags` | Strip split thought tags only for the marked Chat deltas. | 3 |
| `aistudio_thinking_test.go` · `TestAIStudioThinking`, `TestGeminiCompat`, `TestGeminiThoughtsThroughLocalProxy` | Recognize compatible hosts and Gemini model names and ask for their Chat thought format. | 3 |
| `aistudio_thinking_test.go` · `TestChatThoughtTags`, `TestChatThoughtTagsToAnthropic`, `TestGeminiThoughtsMarkedInExtraContent` | Deliver split thought tags and `extra_content` separately from text. | 3 |
| `aistudio_thinking_test.go` · `TestGeminiRefusedLevel`, `TestGeminiThinkingOffAtItsLowest`, `TestGeminiThinkingLevelRefused`, `TestGeminiMinimalRefusedTwiceAtOnce`, `TestPassthroughGeminiMinimalRefused` | Recognize a rejected level, retry at a supported one and remember it per model even during concurrent calls. | 3 and 5 |
| `tool_args_cr_test.go` · `TestGeminiClientToolArgsLoseStitchedCR`, `TestGeminiReplyToolArgsLoseStitchedCR`, `TestResponsesReplyToolArgsLoseStitchedCR` | Repair GLM Flash's spurious carriage returns in streamed and buffered call arguments. | 3 |
| `tool_choice_none_test.go` · `TestToolsOffWithoutToolsLeftOutForXAI`, `format_test.go` · `TestRefusedFormatToldInWords` | Omit a choice on unsupported xAI requests and describe refused formats on retry. | 3 and 5 |
| `foreign_carry_test.go` · `TestForeignCarriedReasoningAskedAgainWithout`, `reasoning_carry_test.go` · `TestSealedReasoningAskedOfGrokAlone` | Ask Grok for sealed items, drop rejected foreign items on retry and preserve call identity for Codex. | 3, 5 and T2-2 |
| `extrabody_test.go` · `TestExtraBodyGemini`, `TestExtraBodyAnthropic` | Merge provider fields into direct and translated requests without changing counts. | 4a |
| `user_agent_test.go` · `TestUserAgentPassedOn`, `TestUserAgentClaudeCodeAsBefore`, `TestUserAgentFor`, `insecure_tls_test.go` · `TestInsecureTLSEveryRoute` | Per-provider forwarding and overrides, connection-specific certificate policy. | 4a |
| `model_api_test.go` · `TestModelAPIGemini`, `remote_magpie_test.go` · `TestRemoteMagpieNativeAPI` | Model-specific endpoint pinning and forwarding to another gateway's actual native API. | 4b |
| `opencode_gemini_test.go` · `TestOpenCodeGoGeminiModelOnGeminiAPI`, `TestOpenCodeZenGeminiAndOtherModelsUnchanged` | OpenCode Go's dedicated Google URL, key and session. Preserve Zen and other model routes. | 4b |
| `vertex_test.go` · `TestVertexToolCallsRoundTrip`, `TestVertexCallsItDidNotSign`, `TestVertexThoughtsApart` | Length-limited IDs, fallback signatures and distinct thinking on Vertex. | 4b |
| `vertex_test.go` · `TestVertexEffort`, `TestVertexThinkingRange`, `TestVertexMinimalTurnedAway`, `TestVertexMinimalRetryOnlyForVertex`, `TestVertexRetriesOnlyForVertex` | Match supported budgets and levels, retry rejected values only on Vertex. | 4b and 5 |
| `vertex_test.go` · `TestVertexGeminiClients`, `TestVertexOnlyForVertex`, `TestVertexUpstreamName`, `TestVertexPartnerModel`, `TestVertexClaudeModel` | Project, location, publisher, alias, token and URL selection for Google, partner and Claude models. Keep Factory separate. | 4b |
| `agy_agent_effort_test.go` · `TestAgyAgentEffort`, `TestWithGeminiEffort`, `TestWithGeminiEffortAboveHigh`, `TestAgyProviderLevelsAboveHigh`, `TestAgyLevelAboveHighReachesChat` | Override effort from an agent setting, select supported levels above high from discovery, propagate them to Chat. | 4b and T2-3 |
| `disabled_test.go` · `TestDisabledModelRefusedOnEveryRoute`, `own_output_test.go` · `TestShortDefaultAsksTheModelsOutput` | Disable a model in discovery, generation and count, pick a default limit from metadata. | 4b |
| `image_input_test.go` · `TestKnownTextOnlyModelRejectsImagesBeforeUpstream`, `TestTextOnlyModelOmitsHistoricalImages`, `TestFailedKeyFetchKeepsUnknownImageCapabilityAtGateway` | Reject current images, omit historical images only when text-only capability is certain. | 4b and 5 |
| `image_input_test.go` · `TestImageWalkReadsTextOnlyTurnsInPlace`, `TestImageWalkReadsToolResultsInPlace` | Low-allocation image detection, including nested tool results. | 4b and 5. The Go allocation counts do not transfer to Rust. |
| `heic_test.go` · `TestHEICGoesAsJPEG`, `TestHEICPixelsKept`, `TestHEICUnconvertedGoesAsItCame`, `TestNonHEICImageUnchanged`, `TestHEICReachesPluginAsJPEG` | Convert HEIC including tool images, preserve pixels and transparency, keep unaffected or undecodable bytes. | Media preprocessing in T4-5 and plugins in T2-1. This batch transports bytes without image decoding. |
| `vision_test.go` · `TestTextOnlyModelIsGivenTheImagesDescription` | Replace images with captions from a vision provider. | T4-5 |
| `gateway_test.go` · `TestConversationID`, `group_test.go` · `TestGeminiFallbackSessionAffinity`, `TestKeyPoolsByProtocol` | Stable ID from the first user turn, including omitted roles. Retain key affinity and separate pools by protocol. | 5 |
| `group_reasoning_test.go` · `TestGroupNonThinkingMemberNoEffort`, `TestGroupQuietMemberGeminiThinking`, `TestWithoutReasoningAsk` | Strip only the reasoning request for quiet members and preserve other settings. | 5 |
| `classify_prior_test.go` · `TestTurnBeforeEachProtocol`, `classify_think_off_test.go` · `TestClassifierAsksThinkingOff`, `TestClassifierThinkingAsEachVendorTakes`, `rules_test.go` · `TestRuleEveryProtocol` | Recover prior context for routing, avoid classifier reasoning and enforce a rule in both response modes. | 5 |
| `tool_loop_test.go` · `TestToolLoopIsStoppedOnEveryProtocol`, `TestToolLoopShortOrOffGoesOn`, `TestToolLoopLetsProgressBy`, `TestToolLoopSums`, `TestTailOfReadsInPlace` | Stop repeated calls with a protocol-specific ending. Allow changed results, user direction and short sequences. Check hashes and tail allocations. | 5 |
| `tool_loop_tail_test.go` · `TestTailOfAsListed`, `TestTailOfListsNoItems` | Compare bounded history tails to a full enumeration and handle empty input. | 5 |
| `thinking_streams_test.go` · `TestThinkingStreamsThroughGroup`, `TestThinkingHeldFor`, `TestThinkingVendorAskedAgainStillEnds`, `TestThinkingStreamsWithNoOneElse`, `overload_test.go` · `TestLeadOnlyStreamHeldWhileKeptAlive` | Bound pre-output buffering, retry when possible, send thought immediately when a retry cannot help. No Google keepalive comment. | 5 |
| `empty_end_test.go` · `TestEmptyStopFailsOverToTheNextMember`, `far_reset_test.go` · `TestFarResetEndsTheTurnInEveryProtocol`, `refusal_forbidden_test.go` · `TestFactoryPolicyRefusalReachesAgentsAsARefusal` | Group fallback on an empty stop, retry metadata for a distant reset and policy refusal without resting a member. | 5 |
| `payload_too_large_test.go` · `TestPayloadTooLargeErrorShapes`, `stream_error_passing_test.go` · `TestStreamErrorByteCapInEveryShape`, `TestStreamedByteCapSaysRequestTooLargeToPi` | Distinguish a byte limit from a context limit after fallback, preserve Google's status envelope. | 5 and 7 |
| `parsed_once_test.go` · `TestParsedFactsAsParsed`, `history_gemini_test.go` · `TestRouteKeptGeminiServingNameNotSwapped` | Separate parsed facts by protocol. Avoid flagging an alternate Google serving name as a model swap. | 5 and 6a |
| `reasoning_speed_test.go` · `TestReasoningSpeedEvidence`, `TestGeminiSummaryWithoutThoughtCount`, `tier_record_test.go` · `TestUpstreamTierShapes`, `effort_test.go` · `TestTraceRecordsTheEffortSent` | Do not time a thought summary as full reasoning or infer a Chat service tier. Log requested and sent effort separately. | 6a |
| `response_id_test.go` · `TestSnifferResponseIDIgnoresItemIDs`, `gateway_test.go` · `TestHangUpAfterTheLastEvent` | Record the top-level response ID, count a completed response even if the client closes after the last event. | 6a |
| `prompt_test.go` · `TestPromptOfGemini`, `TestPromptOfChat`, `prompt_text_test.go` · `TestPromptTextImagesArePictures` | Classify prompt sections and files, preserve image previews and associate call and response by name. | 6a and trace UI |
| `key_limit_test.go` · `TestKeyModelLimitHoldsGeminiCallsAtOnce`, `TestKeyLimitWindowsThatStartTogetherCountACallOnce`, `key_accounts_only_test.go` · `TestGatewayKeyAccountsOnlyHoldTheModels` | Reserve by URL model, count overlapping windows once, restrict models before dispatch. | 6b and 7 |
| `browser_key_test.go` · `TestBrowserKeyEveryRoute`, `caller_usage_test.go` · `TestManagedLANGuard`, `cors_test.go` · `TestForeignPagesRefused`, `lan_test.go` · `TestNetworkGatewayGuardsEveryRoute`, `TestLANModelsAsText`, `oneport_test.go` · `TestClientPathOnlyClean` | Browser key scope, CORS, LAN identity, alternate list formatting and safe route recognition. | 7 |
| `body_text_test.go` · `TestTextBody`, `TestBadTextOnSocketAndGemini`, `request_body_test.go` · `TestLargeRequestEndpoints`, `TestRequestTailAfterOldLimit` | Replace invalid input text, preserve valid input and inspect the full body including tails. | 7 for shared body handling, 3 for WebSocket. The workspace still uses its existing 16 MiB limit. |
| `request_bounds_test.go` · `TestRequestBodyTooLarge`, `request_idle_test.go` · `TestBodyRejectionErrorShapes`, `request_encoding_test.go` · `TestEncodedBodiesOnEveryRoute`, `TestEncodedBodyInflatedPastLimit`, `TestUnknownBodyEncodingRefused` | Reject oversized and stalled bodies in the client format and enforce bounds after decompression. | 7 |
| `plugin_gemini_model_test_test.go` · `TestPluginGeminiModelTestedOnGenerateContent`, `usage_cache_test.go` · `TestPluginUsageRecordsCacheTokens`, `usage_cache_agent_test.go` · `TestPluginAgentReadsCacheTokens` | Select Google for a plugin model test, read cache usage through the plugin on both response paths. | T2-1 and 6a |
| `claude_subscription_test.go` · `TestClaudeWebSearchUsesOwnUnlessSearchAll`, `concise_output_test.go` · `TestConciseOutputAfterTheAgentsPrompt` | Select native or delegated web search and apply the configured concise instruction once. | Claude subscription and agent settings outside the gateway codec |
| `placeholder_note_test.go` · `TestPlaceholderNoteIsNeutral`, `TestPlaceholderNotePlaces`, `TestPlaceholderNoteNotOnClientPaths` | A provider-only neutral note appears once in the right system or content field, including snake case. | T5-1 |
| `redact_known_test.go` · `TestEchoedValueMaskedNextTurn`, `masked_member_test.go` · `TestMaskedWholeReplyNamesMember`, `media_redact_test.go` · `TestImagesRedacted` | Mask a secret again on later turns, restore text in full and media replies and keep images intact. | T5-1 and T4-5 |
