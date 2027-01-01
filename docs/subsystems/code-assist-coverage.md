# Google account request and reply coverage

The protocol coverage below maps stage 6 (prepare) and stages 8–9 (interpret a reply) to `moepie-protocol/src/quirks`. The C2 section covers the account and gateway integration. The reference is `53919f2f82` (0.1.17).

## Function inventory

| Source | Old functions | Destination and boundary |
| --- | --- | --- |
| codeassist.go 45–222 | accountAgent, antigravityTurnsAway, agLineRe, agSays, agSaysRe, antigravityTurnsCodexAway, antigravityTurnsHermesAway, antigravityTurnsRFCAway | `antigravity` identifies a prompt on the original text. 3c-4 supplies the selected account identity, never a provider label. |
| 127–334 | agYoure, antigravityReword, antigravityCloak, agCloakLines, antigravityCloakMessages | `antigravity` rewrites system text and only the two Codex phrases in user text unless PromptAsWritten is set. |
| 335–441, 2041–2071 | antigravityRefuses, antigravityTurnedAway, antigravityHint, antigravityForeseen, antigravityRound | `antigravity` supplies the prompt fact and hint. `core/outage` already owns account, status and wording. 3c-4 supplies status for in-stream failures, owns the six-hour observation, search rounds and client error delivery. |
| 452–513 | codeAssistID, codeAssistBody, buildCodeAssist, buildCodeAssistSent | `account_envelopes` checks wrapping. `independent_gemini_requests_use_project_edits_and_wire_mapping` checks project, authorization and wire name. `provider_pattern_uses_the_selected_experience_after_local_rename` and `explicit_wire_changes_the_name_without_changing_thinking_level` check model resolution and variant level in 3c-4. The variant still shapes the request when the wire name is overridden. |
| 513–959, 1743–1769, 2025 | googleToolsFor, dropSecondAnswers, pairFunctionTurns, geminiFuncName, geminiCallName, hasResponse | `request::for_upstream`, `request::gemini`, `textcalls::drop_pseudo_calls` and account-specific edits in `code_assist` / `antigravity`. |
| 960–1033 | thinkingConfig, geminiGeneration | Reuse Gemini generation settings, adapt tier, minimal level and Claude token limits in `code_assist`. |
| 1034–1578 | plainSchema, ownShape, foldUnion, requiredNames, distinctNames | `antigravity/schema` converts declarations to the restricted parameters dialect. API-key Gemini keeps JSON Schema. |
| 1579–1730, 1770, 1984–2024 | codeAssistDecoder.decode, geminiChunk, toolOfCall, stopFromGemini | `code_assist` delegates bare and wrapped candidates, errors, signatures, stops and counters to `reply` and framing to `sse`. Account-specific metadata and repeated grounding belong to the adapter. |
| 1785–1983 | text, flush, textCall, isIdent, closeBrace, textArgs, nextKey | `code_assist` handles the default_api notation across part boundaries and in failed-call messages. |
| vertex.go 39–127 | buildVertex, vertexThinking, vertexBudgets, vertexEffort | `vertex` handles translated Gemini requests. The caller uses `core::catalog::nearest_effort` and `providers::vertex::Vertex::protocol`. Native Gemini uses `gemini::native`. Partner and Claude paths stay in 4c. |
| 128–154 | vertexSignatureRefused, withoutSignatures | `vertex` handles a 400 rejecting a call signature. 3c-4 owns the single retry and remembers refused levels. |

## Reference tests

Names omit the `Test` prefix. The map separates library assertions from HTTP checks that depend on a later stage.

| Source and cases | Rust assertion or remaining owner |
| --- | --- |
| codeassist_test.go — BuildCodeAssistForGemini, BuildCodeAssistForAntigravity | `account_envelopes` |
| CodeAssistAntigravityLevels, CodeAssistReasoningOffAtLow | `account_levels` checks resolved levels, `legacy_family_is_sent_as_the_selected_variant` checks live family selection, and `image_budget_uses_low_for_off_names` checks image model handling. Verify the classifier path selects minimal and sends low for Gemini CLI and Antigravity. |
| CodeAssistToolImagesAfterEveryResponse | `parallel_results` |
| CodeAssistDecoder, CodeAssistTextCalls | `reply_events`, `written_calls` |
| codeassist_names_test.go — CodeAssistToolNamesGoogleTakes, EmptyReplyAskedAgainOnce | `account_envelopes`, `reply_events`. Retry counts belong to 5d/3c-4. |
| codeassist_search_test.go — CodeAssistSearchesWithoutTools, CodeAssistImageModelAsksForImages, CodeAssistDecodesGrounding | `google_tools`, `grounding_and_media`. Search dispatch belongs to 3c-4. |
| SmallModelOfGemini, codeassist_missing_test.go — CodeAssistMissingModelRestsTheModel | Pending. Verify catalog selection prefers standard Flash over agent, Pro and Flash Lite. `vendor_boundaries` checks 404 classification. In outage and 5d, verify account dispatch rests only the missing model, leaves other models available and distinguishes API-key 404s. |
| vertex_test.go — VertexToolCallsRoundTrip, VertexCallsItDidNotSign, VertexThoughtsApart | `signature_refusal`, `reply_events`. Storage and HTTP round trips in 3c-4. |
| VertexThinkingRange, VertexEffort, VertexOnlyForVertex | `vertex_budgets`, `vertex_levels`, `native_and_other_targets` |
| VertexMinimalTurnedAway, VertexMinimalRetryOnlyForVertex, VertexRetriesOnlyForVertex | `signature_refusal` for the body and predicate. Learned levels and retry limits in 3c-4/5d. |
| VertexGeminiClients, VertexUpstreamName, VertexPartnerModel, VertexClaudeModel | `native_and_other_targets` for scope. 4c owns protocol, path and sign-in, 3c-4 owns actual forwarding and trace. |
| gemini_first_turn, gemini_model_last — GeminiHistoryOpeningWithModel, GeminiHistoryOpeningWithUserUnchanged, NonGeminiHistoryOpeningWithModelUntouched, GeminiContentsNeverEndWithModel, GeminiToolResponseTurnHoldsNoText, AgyBackgroundTextAfterToolResultStaysUser | `history_edges`, `parallel_results`, existing Gemini tests. VertexNeverAskedEndingWithModel and VertexRelayNeverEndsWithModel need HTTP in 3c-4. |
| gemini_pending_call — GeminiInterruptedCallIsAnswered, GeminiParallelCallsOneAnswered, GeminiMessagesClientInterruptedCall, GeminiAnsweredCallsUnchanged, PairFunctionTurnsShapes, GeminiDropsASecondAnswer, SecondAnswerDroppedWithItsImages, GeminiClientUnnamedCallsAnsweredInOrder | `history_edges`, `parallel_results` and shared Gemini history tests |
| gemini_call_id_stable — GeminiIdlessCallIDsDeterministicPrefix, GeminiIdlessCallIDsSkipExplicitCollisions | `gemini_requests::idless_calls_pair_fifo_and_reserve_future_ids` before account conversion |
| gemini_function_parts, gemini_signature, gemini_call_names, gemini_tools — GeminiFunctionResponseImage, ShortenedIDGoesUnsigned, GeminiFunctionPartsAlwaysNamed, ParseGeminiAllowedFunctionNames | `parallel_results`, `signature_refusal`, `history_edges`, `google_tools`, `gemini_requests::{result_json_and_image_follow_the_call,schema_keywords_and_allowed_names}`, `gemini_signatures::length_marks_and_legacy_ids` |
| gemini_bool_schema — AntigravityBooleanSchemaAndXKeys, PlainSchemaBooleansAndXKeysEverywhere | `schema_positions`, `schema_unions`, `schema_references`, `referenced_false_forbids_array_items` |
| antigravity_array_items, antigravity_display_items, antigravity_enum_blank, antigravity_root_union — AntigravityArrayGetsItems, PlainSchemaArraysAllHaveItems, AntigravityItemsOnlyOnArrays, PlainSchemaDropsBlankEnumValues, AntigravityRootOneOfKeepsObject, AntigravityChatToolRootOneOfKeepsObject, PlainSchemaUnionKeepsOwnShape | `schema_positions`, `explicit_shape_controls_union_merges`, `schema_unions`, `schema_references`. GroupFailsOverGoogleSchema400 is a 5d routing decision. |
| gemini_image_config, gemini_gen_config — GeminiImageConfigReachesCodeAssist, GeminiGenConfigDrawModelKeepsMagpiesModalities | `google_tools`, `native_and_other_targets` |
| gemini_native_tools, gemini_image — CodeAssistSendsGoogleTools, CodeAssistDecodesRanCode, CodeAssistStreamsImages | `google_tools`, `grounding_and_media` |
| gemini_upstream_cut, gemini_empty_reply — GeminiEnds, GeminiUpstreamEndedShort, GeminiNonStreamEndedShort, GeminiEmptyReplyIsAnError | `stream_boundaries`. GeminiEmptyRepliesAskedAgain, LateRestsEmptyReply and GeminiEmptyReplyGroupFailover require retry and routing in 5d/3c-4. |
| gemini_signature — SignedID, ShortenedIDHasNoSignature, OldSignedIDsStillRead, LongSignatureGivesShortID, UnkeptSignatureRidesInTheID | `stored_signatures_only_after_success`, `gemini_signatures::length_marks_and_legacy_ids`. 3c-4 supplies the persistence callback and restores stored signatures before building the request. |
| gemini_level, gemini_image, gemini_function_parts, gemini_gen_config, gemini_image_config, gemini_native_tools — GeminiLaterGenerationsToldALevel, GeminiImageModelReturnsItsImage, GeminiFunctionResponseImageReachesUpstream, GeminiGenConfigReachesTheGeminiAPI, GeminiImageConfigReachesTheGeminiAPI, ChatGoogleTools | Shared Gemini behavior in `gemini_requests::{levels_and_budgets,tools_and_generation_config,result_json_and_image_follow_the_call}`, `gemini_replies::media_between_blocks_keeps_indices_and_order`. Account behavior in `account_levels`, `google_tools`, `grounding_and_media`, `parallel_results`. |
| gemini_relay_cut, gemini_schema — GeminiRelayEndedShort, GeminiToolTypes | Native relay and API-key rules are covered by `quirks-coverage.md`. |
| antigravity_turned_away, antigravity_cloak — AntigravityTurnsAwayClaudeCodesSystemPrompt, AntigravityCloakClaudeCode2316, AntigravityCloakRewordsEveryLineItTurnsAway, AntigravityHermesHint, AntigravityAnswersHermesAndCodexByDefault, OnlyAntigravityIsSentThePromptReworded, AntigravityDSHAtPathsGoReworded, AntigravityCloakOmpLine, AntigravityCloakLineWrappedOrWidened, AntigravityCloaksTheLineInAUsersTurn | `prompt_refusal`, `prompt_scope`, `path_instructions_only_change_in_system_text` cover prompt, account and wording together. Foreseen skips and HTTP hints belong to 3c-4. |

## C2 account and gateway integration

| Reference | Implementation and regression coverage |
| --- | --- |
| `internal/provider/google.go`, Google OAuth | `accounts/gemini.rs` and server `signin/gemini.rs` use the shared account ticket, callback and refresh host. `google_assist::gemini_independent_login_and_rotation_preserve_project_setting` supplies a synthetic authorization code and checks the rotated grant alongside the saved project. |
| `internal/cli/accounts_cli.go`, `SetGoogleProject` | `accounts project <gemini\|antigravity> <email> <project-id>` resolves one account in the specified agent. It uses a case-insensitive email and trims both arguments. An empty project restores discovery. `independent_gemini_requests_use_project_edits_and_wire_mapping` checks the three project states on the wire. `project_edits_reject_stale_or_ambiguous_rows_and_preserve_other_agents` checks conflicts and field preservation. |
| `internal/gateway/codeassist.go`, `internal/provider/agy_aicode.go` | Gateway `code_assist` sends the Gemini project and CLI wire model. AI Code receives the request fields and `aicode.experience`. Server `gateway/google` rechecks the admitted account after metadata or renewal and uses the C1 adapter for unified renewal. `unified_forward_uses_selected_experience_and_acp_never_downgrades_to_http` checks the AI Code request and the failure path when the ACP seat is unavailable. |
| `internal/provider/agy_usage.go`, AI Code quota reports, `internal/gateway/agy_quota_test.go` | `accounts/antigravity/{models,quota}.rs` joins model variants to the account's windows. An isolated `agy` report supplies the reading when the host has the CLI installed. Otherwise the runtime reads AI Code. `report_keeps_a_live_grant_and_refuses_a_read_after_rotation` checks that this CLI read does not cause or publish a renewal. The Google route tests cover model-specific rest after a first 429, use of the sampled reset, and a request to another pool on the same account. |
| `internal/provider/agy_acp.go` | ACP looks up a unique email in the pinned `agy-cli` publication, ignoring case and surrounding spaces. Dispatch uses the matched seat's stable ID and binding. `plugin_gateway::serving::agy` checks marked and legacy seats, disabled accounts and ambiguous or missing emails. A failed match sends no request to either plugin seat or the HTTP provider. D4 handles explicit import and switch scheduling. |
| Antigravity switch history | `accounts::antigravity::timeline` reads existing events and records confirmed changes. `antigravity::timeline` covers ordering, retention and a damaged-file write refusal. D4 owns the caller after a confirmed system switch. |

F1 can call `moepie_server::google_usage(&Runtime, &AccountKey).await` for an enabled Gemini or Antigravity proxy account. `GoogleReading` contains its plan, observation time and model windows. A window identifies its pool, covered model IDs, remaining fraction, reset and duration. `None` means the sample is unavailable. The planning cache uses each account's record, provider revision and connection generation, with a 60-second sample lifetime.

### Model choice and renewal

| Behavior | Regression coverage |
| --- | --- |
| Legacy Code Assist and unified AI Code group sibling variants under one public model. A lone model keeps its ID and display name. A saved variant ID is retained when the client omits effort. An explicit effort selects the nearest available sibling. Only a distinct variant in a multi-model family fixes the thinking level on the wire. The base ID and standalone models use the client's effort under the usual Gemini rules. Subscription tiers only affect discovery. | `google_assist::variants` checks both request formats, a mixed account pool, display names with levels, a lone suffixed ID, a named base and saved variant IDs with and without explicit effort. It also checks the seat's model list because a lone unlisted seat can still serve a request. |
| Signing, account catalog refresh and explicit usage reads share the service's renewal coordinator. A grant with at most 120 seconds left needs renewal. After one exchange a live grant is usable even if its lifetime is short. Background sampling skips grants that need renewal. | `google_assist::freshness` checks forwarding with 121, 120 and 119 seconds left. Two simultaneous usage reads share a single exchange. A runtime without the coordinator returns no reading when renewal is due. |
| Only enabled proxy accounts qualify for the initial Google catalog refresh. When a region refuses a request, the gateway uses the proxy selected for that attempt. | `non_proxy_google_seats_do_not_consume_the_initial_listing_attempt` covers ACP and switch modes. `regional_refusal_retires_the_actual_google_route` checks an explicit proxy, a direct route and an inherited route. |

### Account changes while a request is running

| Behavior | Regression coverage |
| --- | --- |
| Existing legacy Antigravity rows renew in their original slot. A host that supplies the original OAuth registration takes that path. Otherwise an isolated `agy` must support the legacy slot. The service chooses one client before the exchange. An unavailable client leaves the row intact. New sign-ins still use unified credentials. | `google_assist::legacy` checks conditional persistence, preservation of the project, refresh token, unknown fields and neighboring rows, and refusal to overwrite a new unified sidecar. `antigravity::host::existing_legacy_login_renews_via_the_cli_without_a_google_fixture` checks the isolated CLI path with a local stand-in. `legacy_observation_ignores_time_remaining_but_detects_credential_changes` compares absolute expiry and credential fields. |
| A local rename resolves to the original model before choosing a variant. The explicit wire override changes the transmitted name while the variant determines thinking. The ledger uses the transmitted name if the reply omits its version. | `google_assist::wire` exercises provider patterns, individual wire overrides, the request body and the resulting ledger row. |
| A correction can replay a Google request only while its project, API, wire model and proxy still agree. A later request uses the updated project. | `google_assist::lifecycle::retry_does_not_reuse_a_google_body_after_a_project_edit` and `run::account::retry::corrected_google_request_stays_on_the_original_api_and_wire_model` include an unchanged-route control. |
| A project change invalidates the previous sampled quota window. Listener shutdown cancels and joins outstanding usage reads. | `google_assist::lifecycle` exercises project changes during a model rest and shutdown with a blocked loopback response. |
| For a populated Google account catalog, the first scheduled check is after two minutes. Later checks are hourly. Entries at least 45 minutes old are eligible. The worker considers up to 16 enabled proxy seats. It can carry forward observations for the same seat, user and project during a transient error. If a missing observation might own an existing model, the pooled cache stays intact. | `google_assist::catalog` covers the first check, partial failures, disabling seats, changed projects, automatic groups and shutdown. The worker rechecks provider and account inputs before writing the model cache. The account files and cache are separate transactions. |

The cases above use synthetic home directories and ephemeral loopback services. The production endpoints, Google browser approval and installed `agy` are outside this verification. Real legacy renewal depends on a compatible CLI or a host registered for the existing grant.

## Differential checks

Seed `3262026` generated 2,400 requests and 2,400 replies. The harness passes
an equivalent per-attempt IR to the Go builders and the Rust adapters. It
uses the original `buildCodeAssistSent`, prompt rewrite functions, `buildVertex`,
`vertexEffort`, `withoutSignatures` and `codeAssistDecoder.decode`. The variant
level comes from the input. Go sees the payloads of SSE records. Rust also
receives the wire framing. JSON key order, generated call IDs and the timing
of usage snapshots are normalized. Input totals include cache reads. Output
totals include reasoning. No account, file-backed signature store or live API
is involved.

| Request inputs | Occurrences |
| --- | --- |
| Gemini CLI, Antigravity, Vertex | 821, 825, 754 |
| Gemini 1.5, 2.0, 2.5 Flash, Flash Lite, Pro | 192, 216, 213, 189, 186 |
| Gemini 3 Flash, Pro, Image, 4 Argon, Pro Agent | 205, 182, 202, 218, 196 |
| Claude, Claude Thinking, GPT OSS | 128, 146, 127 |
| Effort absent, none, minimal, low, medium, high, xhigh, max | 282, 294, 297, 278, 296, 315, 319, 319 |
| Thinking unspecified, off, on | 881, 588, 931 |
| Antigravity tier minimal, low, medium, high | 34, 30, 29, 36 |
| Vertex levels unknown, low/high, low/xhigh, minimal/medium/high | 182, 196, 181, 195 |
| Vertex signature removal requested, signed history present in those attempts | 381, 105 |
| Output limit absent, 500, 1024, 1025, 4096, 8192, 40000 | 1180, 190, 203, 213, 209, 203, 202 |
| Temperature, top P, stop, response schema, image config, top K | 1243, 1221, 1242, 1147, 1206, 1168 |
| Web search, Google tools, function tools | 1200, 1238, 1195 |
| Auto, required, named, none | 305, 268, 309, 313 |
| Boolean properties, false items, tuple prefix, self reference, nullable union | 124, 147, 127, 133, 121 |
| allOf, object union, mixed types, bounds and const, definitions | 106, 110, 100, 104, 123 |
| Declarations reaching the Antigravity subset converter | 299 |
| Safe IDs, punctuation, Unicode with punctuation, signed calls | 418, 384, 393, 608 |
| Parallel batches, pending calls, duplicate results, follow-up text | 592, 421, 696, 595 |
| Successful results, failed results, one image, two images | 644, 722, 351, 328 |
| Codex agent, OpenCode, Hermes, Codex CLI, Claude SDK, old Hermes | 195, 205, 220, 196, 202, 188 |
| pi, codemode, RFC, billing, Codex coding agent, plain | 191, 216, 185, 197, 203, 202 |
| Spacing variations, Antigravity original, Antigravity rewrite enabled | 1181, 421, 404 |

| Observed request outputs | Occurrences |
| --- | --- |
| Gemini CLI level, budget, include only, omitted | 361, 367, 17, 76 |
| Antigravity level, budget, include only, omitted | 188, 318, 3, 316 |
| Vertex level, budget, include only, omitted | 370, 201, 22, 161 |
| Antigravity changed system prompt, changed user text, cleaned ID, VALIDATED | 377, 72, 249, 41 |
| Claude Thinking added limit, reduced budget, omitted budget, unchanged | 68, 31, 25, 22 |

| Replies | Success | Outer error | Inner error |
| --- | ---: | ---: | ---: |
| Whole bare | 485 | 96 | 0 |
| Whole wrapped | 451 | 98 | 98 |
| SSE bare | 398 | 94 | 0 |
| SSE wrapped | 460 | 107 | 113 |

| Reply inputs | Occurrences |
| --- | --- |
| SSE chunks of 1, 7, 64, 4096 bytes | 290, 280, 304, 298 |
| Outer object error, outer string error | 209, 186 |
| Signed thinking, images, executable code, code results | 912, 847, 917, 961 |
| Native name, dotted namespace, colon namespace with escaped name | 309, 291, 310 |
| Null arguments, object arguments, signed calls | 468, 442, 451 |
| Written calls, split written calls, finish messages with calls | 856, 413, 238 |
| Grounding, repeated grounding, usage on finish, late usage | 911, 206, 716, 218 |
| STOP, MAX_TOKENS, OTHER, SAFETY, SPII, MALFORMED_FUNCTION_CALL, UNEXPECTED_TOOL_CALL | 272, 263, 248, 257, 277, 230, 247 |
| Calls emitted from native parts, printed text, finish messages | 910, 856, 57 |
| Stop emitted as normal, tool, length, filter | 209, 788, 263, 534 |

A second run with the same seed added 512 matching cases. In 256 array
requests the reference named `$defs` 109 times and `definitions` 147 times,
with 128 true and 128 false schemas. The starting maxima 1, 5 and 9 occurred
82, 78 and 96 times. Another 256 streams ended twice, 133 wrapped and 123
bare. A later malformed call appeared 124 times and an unexpected call 132
times. `referenced_false_forbids_array_items` and `finish_across_frames_only_once`
cover both regressions. These counts are separate from the tables above.

In the first run all requests and 2,189 replies agreed. In 211 cases Go ignored a valid
`response.error` object. The shared Rust decoder reports the failure and
keeps any preceding SSE events. `stream_boundaries` asserts this difference.
The random run excludes malformed JSON, empty or truncated streams, native
relays, pseudo-call history, audio and PDF attachments, compaction prompts,
name overrides, extreme expansion and long signatures. The shared request
reader handles developer messages before this comparison. Live model lists,
status classification, retry, authentication and HTTP delivery are outside it.

### Review regressions

`code_assist/review.rs` adds a 512-case malformed-frame test and checks the
following cases. The second comparison replayed both original sets and added
64 cases per row with seed `3262026`. An absent model and an empty model name
compare equally, as do absent and empty search hit lists.

| Case | Additional inputs and result |
| --- | --- |
| Split written calls | 33 empty and 31 repeated grounding records. Only the first search with queries or links releases the buffered prefix. |
| Model name | 36 bare and 28 wrapped streams. Rust records the first nonempty name even when Go already sent an unnamed start. |
| Invalid content | 34 bare and 30 wrapped streams. Both skip the malformed chunk and finish the split call. |
| Default RPC status | 29 wrapped replies agree. Rust also accepts 35 bare replies that Go rejected for the presence of the outer error object. Only the account adapter clears a default status. Shared Chat, Responses, Messages and native Gemini errors stay unchanged. |
| Vertex ultra | 31 Gemini 3 and 33 Flash 2.5 requests fit the remaining levels after removing ultra. |
| Image effort | 35 budget and 29 level models with minimal or none. |
| Recursive properties | 16 allOf, 28 anyOf and 20 oneOf declarations with sibling references. |
| Interleaved results | 11 text and 10 image cases agree. Claude omits 20 audio payloads. Rust adds the attachment note to the supplied result text, which the Go builder expects its caller to provide. Rust keeps 15 PDF and 8 text files that the old result IR cannot represent. |
| Tier overrides | 17 Claude and 16 Gemini 2.5 budgets remain unchanged. 18 Pro Agent and 13 Gemini 3 levels use the override. |
| Trailing text | 33 bare and 31 wrapped replies. After a stop Rust releases the remaining text once at normal EOF. Go left the suffix buffered. Interrupted streams are tested separately. |
