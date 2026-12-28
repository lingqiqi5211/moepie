# Codex request coverage

This describes stage 6 preparation for Responses requests. Names refer to
0.1.17 (`53919f2f82`), under `internal/gateway` unless qualified. The protocol
files are in `moepie-protocol/src/quirks/codex/`. The production subscription
host and the B2 gateway paths are covered in [the account backend crosswalk](codex-backend-coverage.md).

## Function inventory

| Source | Functions | Destination or owner |
| --- | --- | --- |
| codex_backend.go 605–735 | hasSealedAgentMessage, mayBeAgentMessage, sealedAgentItem, withoutSealedMessages | seals.rs, including the reader predicate from sealedReader. 3c-4 supplies the lead and conversation providers and filters the plan with sealedReaders. |
| 733–748 | compactSigninHeld | 3c-4 owns sign-in holds and the decision to retry compaction. |
| 949–990 | withModel, marshalJSON | Use the routed model at preparation and existing JSON facilities. relayOnCredits and codexUpstream require account state and transport in 3c-4. |
| 1707–1762 | withoutUnreadable, withoutItem | seals.rs applies the selected refusal. 5d-6 identifies the refused passthrough member, foreign reasoning or missing ID. 3c-4 handles codexKeyRefused and retry. |
| 2328–2552 | codexInput, codexInputAs, codexInputItemChanges, localCompactionTurn, previousModelCompaction, localCompactionMeta | compact.rs handles Codex input, portable summaries, triggers and turn metadata. 3c-4 selects native compaction. |
| 2553–2789 | withoutBareReasoning, reasoningOf, withoutReasoningText | seals.rs uses supplied refusal facts. bareReasoningRefused, refusesInput, reasoningTextRefused and refusesReasoningText classify responses and store learned settings in 5d-6. |
| 2790–3077 | callItemIDs, validatesItemIDs, boundItemID, plainItemIDs, boundCallIDs | ids.rs. itemIDsRefused and refusal matching belong to 5d-6. |
| 3078–3297 | forVendor, forVendorChanges, keepsAccessPrograms, withoutAccessPrograms, developerItemsAsSystem, userMessage | seals.rs and shared message construction. Preserve private fields only for the intended destinations. |
| 3633–3764 | compactItems, itemText, plainCompact, localSummary | compact.rs. 3c-4 decides when to ask again or use a local transcript. |
| 3765–3900 | compactResult.summary, calledTool, answeredWith, compactReply, recorder | Reply decoding, stream completion and buffering in 3c-4. |
| codex_compact_guard.go | compactKey | compact.rs. held, failed, done, wantsWhole, asksCompaction, askCompaction and askWhole use gateway state or request context in 3c-4. |
| codex_dropped.go | codexDropped, edgeMayDrop, edgeSaidDrop, codexReset | 3c-4 and 5d-6 classify transport failures and retry. No request edits. |
| provider/codex_request.go | codexSign, codexClientHeaders, codexAccountHeaders, sessionHeaders, codexUserAgent, codexOS | `gateway/codex.rs::Host::issue` supplies the checked credentials. Gateway `codex/upstream.rs` sets the session and client headers using the prepared `prompt_cache_key`. |
| provider/codex_request.go | codexPromptsPath, codexPrompts, saveCodexPrompts, promptFile.drop/get, codexInstructions | Server `gateway/codex/models.rs` reads templates from the checked seat's own model response. Missing templates use the Apache-2.0 generic prompt from 0.1.17 `codexcat`. The legacy `codex-prompts.json` and CLI `models_cache.json` have no verifiable seat ownership, so this path leaves them untouched. |
| provider/codex_request.go | codexBody, InstructionsAfterInput, DeveloperMessage, conversationKey, codexInput, orphanOutput, cachedSearch, DeclareSearch, declareSearch, declaresSearch, firstLine, containsAny | items.rs handles the account body and standalone search declaration. BoundCallID lives in ids.rs. |
| codexsummary/codexsummary.go | Message, UserMessage | compact.rs and items.rs. Encrypted builds a reply in 3c-4. |

The existing request codecs own cross-protocol conversion, missing tool replies and Claude envelopes. Generic vendor rules own replay for DeepSeek, image detail and xAI tool choice. The account path must see standalone notifications before any generic history repair converts them to user text. The gateway applies Q19 image fitting during ChatGPT account preparation. Learned refusal state and time stay outside this library.

## Test map

Names on the left omit the Go `Test` prefix. Rust names refer to `codex`, `codex_items`, `codex_seals` and `codex_compact` in `tests/unit-rust/tests`. For endpoint tests the mapping covers the request only. 3c-4 still has to verify transport, routing and replies. 5d-6 supplies learned refusal facts.

| Go cases | Rust tests or remaining owner |
| --- | --- |
| CodexSignAndBody, CodexBodyAsCodexSendsIt, CodexBodyServiceTier, CodexBodyDropsPromptCacheOptions | `account_shape`, `stateless_history`. Signing belongs to 3c-4. |
| CodexPromptCacheKey, InstructionsAfterInput, CodexBodyInstructionsFirstInInputOnGPT62 | `instruction_order_and_cache` |
| CodexStandaloneNotifications, CodexInputDropsStatusWithID | `stateless_history` |
| CodexBodyShortensForeignCallIDs | `call_types_and_aliases` |
| DeclareSearch | `search_placement`, `search_exclusions`, `search_choice_tracks_tools_offered_only_in_history` |
| CodexSignSessionHeaders, CodexUserAgent | `account_headers_and_body` checks header shaping. `assembly::codex_turns::production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger` checks the signed loopback request. |
| CodexInstructionsSaved, CodexPromptsSameMtime | `model_instructions_follow_the_checked_seat_and_empty_replaces_stale`, `valid_empty_list_clears_instructions_but_unavailable_and_malformed_do_not` and `finished_old_model_get_cannot_publish_into_replaced_slot` check network replacements, valid empty responses, same-mtime seat switches and late results. These replace legacy prompt-file caching tests. |
| SiwcBodyInstructionsFirstInInputOnGPT62 | Other subscription adapter, outside the ChatGPT account body. The shared version test is `instruction_order_and_cache`. |
| CustomToolCallHasCtcID, MagpieModelOpenAICallIDs, ResponsesRelayCallIDs, CodexOwnModelCustomCallIDs, ToolSearchCallHasTscID, CodexOwnModelSearchCallIDs, CodexRelayBoundsLongCallIDs | `prefixes_and_pairs` |
| CustomCallIDsUntouched, SearchCallIDsUntouched, CopilotTakesAnotherVendorsItemIDs, RelayRefusingItemIDsAskedAgain, MuseKeepsItsOwnItemIDs, CodexOwnModelTakesAnotherVendorsItemIDs | `strict_destinations_and_raw_fields`, `prefixes_and_pairs`. 5d-6 retries the refusal. |
| CopilotTakesAnotherVendorsOverlongItemIDs, PlainItemIDsBoundItemIDs, CopilotTakesItsOwnOpaqueCallID, PlainItemIDsBindsOtherKinds, CopilotTakesItsOwnOpaqueSearchCallID | `optional_and_required_handles`, `prefixes_and_pairs` |
| HasSealedAgentMessageAsListed, CodexSealedAgentHandoffDoesNotAffectOtherMessages | `native_agent_detection`, `conflicting_case_cannot_hide_a_task` |
| CodexSealedAgentHandoffGuidesBeforeRouting, CodexSealedAgentHandoffNativePassthrough, CodexSealedAgentHandoffGoesToGroupsChatGPTAccount, SealedTaskGoesBackToTheRelayThatSealedIt, SealedTaskRefusedByAnotherRelay, SealedReplyGoesBackToTheProviderThatAnsweredTheLead, SealedReplyRefusedWhereTheLeadWasNotAnswered, SealedTaskFromChatGPTLeadStillRefused, SealedTaskOnAChatProviderStillTurnedAway, CodexSubagentSealedTaskStaysOffAChatProvider | `tasks_require_their_reader`. 3c-4 must obtain affinity and check the full candidate set. |
| SealedMessageToALeadOnAChatProviderIsLeftOut, SealedMessageToASubagentOnAChatProviderIsLeftOut | `ordinary_message_explains_omission` |
| LiveCodexSealedAgentGuidance | 3c-4 live integration requires approved account access. |
| CodexOpenAIFieldsStayWithOpenAI, CodexOutputReplayStaysWithOpenAI, ResponsesOutputReplayOnlyToOpenAI, CodexEffortChangeShownAndSent, CodexEffortChangeReachesChatVendor, CodexEffortChangeReaders, CodexCompactDeveloperAsSystemOnAVendorRelay, VendorRelayTurnKeepsItsDeveloperMessage | `private_fields_and_effort` covers promotion and removal. The `effort_update.go` readers and rewrites in CodexEffortChangeReaders belong to 5d-6. Gateway reporting and the Chat adapter consume the result. |
| AccessProgramsGoToOpenAIAlone, WithoutTopMember, CodexAccessProgramsReachBackend, AccessProgramsNullKept | `access_scope_and_bytes`, `responses_and_vendor_share_destination_rules` (including explicit null). 3c-4 verifies incoming headers and passes the same account and access to both rewrites. |
| CodexAccountTakesExtraBody, CodexAccountLoadsInPlace | 3c-4 owns account settings and extra body injection. |
| BareReasoningLeftOutWhereRefused, BareReasoningKeptWhereTaken, BareReasoningKeptOverAnotherRefusal, ReasoningTextLeftOutWhereRefused, ReasoningTextKeptWhereTaken, ReasoningTextNotSentToCodexAccount, ForeignReasoningNeverReachesOpenAI, AzureCompactionWithoutMagpiesReasoning | `reasoning_scope`, `portable_summaries_and_foreign_reasoning` |
| RelayRefusedReasoningItemReadAsUnreadable, PassthroughMemberLeftOutWhereRefused, WithoutPassthrough | `narrow_refusals`, `folded_reasoning_and_missing_ids`, `strict_relay_checks_the_remaining_seal` |
| RefusesInput, PassthroughRefusalWordings | 5d-6 classifies response errors. |
| CodexOwnModelPassesThrough, CodexOwnModelOmitsNonemptyReasoning, CodexOwnModelAfterAnotherVendor, CodexMagpieModelKeepsReasoningInput, CodexOwnModelKeepsReasoningWithNullContent, PortedCompactionReadsTheSame, ClaudeBlocksNeverGoToAResponsesAPI | `portable_summaries_and_foreign_reasoning`, `trigger_and_native_input` cover the account path. For ClaudeBlocksNeverGoToAResponsesAPI the third-party relay path belongs to `request/history.rs::responses`, which removes Claude envelopes and retains visible summaries. |
| CodexToolLoopGivesClaudeItsThinkingBack, GeminiSignatureIsNotSealedAsClaudes | Existing protocol translation and replay tests own non-Responses signatures. 3c-4 verifies the complete loop. |
| CodexOwnModelCompactionPassesThrough, CodexCompactsMagpieModel, CodexLiteCompactionOffersNoTools, CodexCompactionTriggerOnV1, LocalCompactionSaysLocal, NativeCompactionKeepsItsMetadata | `trigger_and_native_input` |
| LocalCompactionTurn, CodexLeavingModelCompactsLocally, CodexCompactKeepsFailingIsHeld | `metadata_and_guard_key`. 3c-4 selects the previous route and maintains counters. |
| PlainCompactKeepsTheLatest, CodexCompactItemNotFoundAsksAgainAsText, CodexCompactCutAloneCompactsLocally, CodexCompactCutShapesCompactLocally | `plain_transcript`, `compact_byte_budgets`. 3c-4 determines when to retry or fall back. |
| CodexCompactOther400Stays, CompactNoSummarySaysWhatCame, RecorderCutsPastMost, CodexCompactCutSummaryFailsOver, CodexCompactCutSummaryIsNoSummary | 3c-4 classifies replies and buffers complete streams. |
| CodexRewritesAsBefore | `prefixes_and_pairs`, `portable_summaries_and_foreign_reasoning`, `private_fields_and_effort`, `reasoning_scope` and the seeded comparison below. |
| HasSealedAgentMessageDecodesNoItem, CodexRewritesLeaveTurnUndecoded, MarshalRawAllocatesOnce | Go decoder allocation tests. Rust checks unchanged bytes in `strict_destinations_and_raw_fields` and `access_scope_and_bytes`. End-to-end allocation measurements remain with integration. |

### Endpoint-only cases from the assigned files

| Go cases | Reason deferred |
| --- | --- |
| CodexOwnModelRecordedAsCodexAccount, CodexAPIKeyRecordedAsOpenAI, CodexKeyRefusedCarriesItsRoute, CodexEmptyFailureCarriesItsRoute, CodexCompactEmptyFailureRecordsNoRoute, CodexServedNamesTheAccountThatSigned, CodexOwnRelayAnswersNoLead, CodexOwnModelTraced, CodexOwnModelKindAccounting, CodexOwnModelLogsEffort, CodexOwnSignInTellsWhereItsTimeWent, CodexOwnSignInKeepsItsMaskingTime | 3c-4 and 5d-7 record routes, account usage, tracing and timing. |
| CodexOwnModelRefusalPassesThrough, CodexMagpieModelServed, CodexReadsCompressedBody, CodexOwnModelKeyRefused, CodexNamespacedRouting, CodexNativeModelStaysNative, CodexThirdPartyCompactEndpointRejected, CodexBackendKeepsNativeSession, RenamedProviderAnsweredItsLead | 3c-4 selects upstreams and handles HTTP, sessions and affinity. |
| CodexModelList, CodexModelListNarrowedByPicks, CodexModelListPicksKeepHidden, CodexModelListHidesOnAgentsPage, CodexModelListKeepsOwnForGroups, CodexModelsEtagTagged, CodexModelsNameGroups, CodexModelListNotNarrowedWhileOff, CodexModelListOwnOnlyForFailover | 3c-4 merges model lists and applies visibility rules. |
| CodexResetBigBodyAskedAgain, CodexResetBigBodyStays503, CodexResetBigBodyRelayed, CodexEdgeResetSmallBodyStays503, CodexUnbufferedAskedAgain, CodexUnbufferedTold503, CodexUnbufferedRelayed, CodexOther507Stays | 3c-4 and 5d-6 need transport errors, buffering and retry state. |

### Seeded comparison

Seed `311017` produced 944 requests. The first 768 had 31 string inputs and 737 arrays of nine items. Another 144 combined reasoning, agent handoffs and message IDs with different key spellings. The last 32 offered tools only through history, with 16 empty lists and 16 functions. A local driver compared decoded JSON and flags from extracted 0.1.17 functions with the Rust output. Each request exercised 22 results including both ID policies, both search modes, three input modes and flags, routed model, account body, relay field and reasoning policies, agent detection, fallback, missing ID, guard key, previous model, plain transcript and local summary.

The following differences overlap. No other differences remained.

- For 48 conflicting `type` and `Type` pairs the old decoder missed a sealed task when the last field said `message`. Rust checks all aliases and refuses unreadable tasks.
- Both transcript paths continue through 319 sealed histories. Each retained agent entry explains the missing encrypted message or task without copying ciphertext. On 17 named retries Rust refuses 10 tasks and replaces 7 ordinary messages with explanatory text, removing the refused ID. The old retry dropped both kinds.
- All 944 local introductions and the ordinary fallback notices omit the old product name. The 125 changed fallback results include the 48 alias conflicts above.

Review added 27 requests covering four access scopes, four instruction variants, three sealed handoffs with private metadata, eight conflicting field spellings, three foreign retries, three control escapes, one effort update and one Claude envelope. Six destination passes, OpenAI substitution and foreign retry were also compared separately. `cache_key_matches_go_control_escapes` matches Go for backspace, form feed and literal escape sequences. The old product supplies a nonempty base prompt. Injecting an empty one into both builders duplicated client instructions in Go for all four models. `empty_base_keeps_one_client_instruction` checks the single copy in Rust, in the input for GPT-6.2 and later and at the top level otherwise.

Known limits include malformed JSON, decoder depth limits and mixed non-object history. Depending on the decoding step, invalid input can be returned unchanged or skipped, and previous-model detection can fail on malformed siblings. The original call-ID length check still precedes trimming.

This comparison does not exercise network or account selection, refusal classification, reply parsing, image processing, malformed JSON, duplicate keys, byte limits or the full target matrix. The unit tests cover target selection facts, fallback notes, byte limits, escaped names and duplicate access fields.
