# Same-route retry coverage

The source is `internal/gateway` at `53919f2f82`. Each name below includes the Go `Test` prefix. The Rust tests exercise decisions on sent requests. The 5d-6 integration step still owns HTTP attempt counts, reuse across real requests, stream handover and candidate selection. These modules have no live callers yet.

## Fields and limits

`tests/unit-rust/tests/retry.rs` covers the wire-level changes. `scopes` and `channels` are in `retry_learned.rs`.

| Go test | Rust test or remaining owner |
| --- | --- |
| TestOptionalFieldValueErrorNotRetried | `optional`, `location_and_value_guards` |
| TestOptionalFieldUnsupportedRetried | `optional` |
| TestOptionalFieldMixedValidation | `optional` |
| TestRefusedOptionalNamesOnlyUnsupportedFields | `optional`, `limits_and_status` |
| TestPromptCacheOptionsRefusedRetried | `optional` |
| TestServiceTierRefusedForTheValueRetried | `optional` covers the explicit tier exception and coded value errors |
| TestRefusedSamplingNamesTheField | `optional` |
| TestCopilotAutoTemperatureRefused | `optional`, `scopes`. Account dispatch remains in 5d-6 integration |
| TestSamplingNotSupportedWithThisModel | `scopes` |
| TestPluginModelTurnsTemperatureAwayByName | `optional`, `field_ownership`, `scopes`. Plugin dispatch remains in integration |
| TestReasoningDetailsRefusedAtPosition | `strict_and_message`, `location_and_value_guards` |
| TestKimiGetsReasoningDetailsAsContent | 3b handles proactive history changes. `strict_and_message` covers reactive conversion |
| TestToolStrictLeftOutWhereRefused | `strict_and_message`, `opaque_fields` |
| TestToolStrictRefusalWordings | `strict_and_message`, `location_and_value_guards` |
| TestPassthroughMemberLeftOutWhereRefused | `passthrough` |
| TestPassthroughRefusalWordings | `passthrough` |
| TestWithoutPassthrough | `passthrough` checks retained siblings and empty objects |
| TestOpenAIChatGetsMaxCompletionTokens | 3b `Rules::body` selects the initial name. `tokens` covers an override |
| TestChatTokenFieldRetriedWhenNamed | `tokens`, `scopes` |
| TestTokenFieldWanted | `tokens`, `rename_preserves_wire` cover gateway usage of the provider helper |
| TestWithTokenField | `rename_preserves_wire`, `tokens` |
| TestOpenAIProbeAsksMaxCompletionTokens | Provider probe, outside the request gateway. 3b owns initial field selection |
| TestProbeRetriesTokenFieldNamed | Provider probe transport. `tokens` covers the shared decision only |
| TestTokenFloor | `tokens` uses the core outage parser |
| TestTooFewTokensAskedAgain | `tokens` |
| TestTooFewTokensSaidWithSigns | `tokens` and core token-floor tests |
| TestStatedOutputCap | `tokens` |
| TestReplyLimitOverVendorsAskedAgainWithinIt | `tokens`, `scopes` |
| TestReplyLeft | `tokens` |
| TestDeepSeekReplyFitsTheWindowLeft | `tokens` |
| TestAnthropicReplyFitsTheWindowLeft | `tokens` and differential `room/anthropic` |
| TestWithMaxOutputAnthropicThinking | `tokens` |
| TestShortDefaultAsksTheModelsOutput | 3b first-send output configuration, outside refusal processing |
| TestTranslatedAsksTheModelsOutput | 5d-5 supplies the filled field. `tokens` checks its removal |
| TestGroupOutputPerMember | 5d-5 chooses the group cap before sending |
| TestUserMaxOutputLowersAPlainProvidersRequest | 5d-5 passes the configured limit to `Rules::body` |
| TestAnthropicMaxTokensIsTheModels | 5d-5 chooses the initial Messages output budget |
| TestNoChannelOnOneAPIGoesToTheNext | `channels`. 5d-6 integration selects the next protocol |
| TestNoChannelWithNothingElseIsTheError | `channels` |
| TestNoChannelAs404FromAFork | `channels` |
| TestNoChannelForNowIsAskedAgainLater | `scopes` |
| TestNoChannelLeavesAWrongEndpointMark | `scopes` |

## Messages, signatures and seals

Tests are in `retry_learned.rs` except `seals_and_vertex` in `retry.rs`.

| Go test | Rust test or remaining owner |
| --- | --- |
| TestBedrockBetas | `betas` handles both normalized headers and body values. 3b owns initial aliases |
| TestUserBetasMergeWithTheAgents | 3b header merging precedes `betas` |
| TestUserBetasAlone | 3b header selection precedes `betas` |
| TestSignInBetaStaysWithMagpie | 3b removes sign-in flags before negotiation |
| TestRelayRefusingClaudeCodesNewShapes | `display_and_turns` |
| TestClaudeCodesNewShapesKeptWhereTaken | `display_and_turns`, `scopes` |
| TestSystemMessageRefusedGoesOnTop | `display_and_turns` |
| TestSystemMessageKeptWhereTaken | `display_and_turns` |
| TestCommandCodeThinkingDisplayRefusedGoesWithout | `display_and_turns` |
| TestCommandCodeThinkingRefusalNamesOnlyTheWholeField | `display_and_turns` |
| TestCommandCodeThinkingFieldRefusedGoesWithout | `display_and_turns` |
| TestCommandCodeSystemThenThinkingRefusedEndsFixed | `display_and_turns`. The successive HTTP sends remain in integration |
| TestSafeguardsRefusedLeftOut | `display_and_turns` |
| TestSafeguardsKeptWhereTaken | `display_and_turns`, `scopes` |
| TestDeferredToolBlocksRefusedOnceLeftOut | `reference_tools` |
| TestDeferredInlineDefinitionPreserved | `reference_tools` |
| TestKimiIsSentNoDeferredToolBlocks | 3b applies this before sending |
| TestOpenCodeDeepSeekInlineTools | 3b applies this before sending |
| TestToolReferenceRefusedGoesAsText | `reference_tools` |
| TestToolReferenceNamedOtherwiseLearnsNothing | `reference_tools` |
| TestRefsAsTextLeavesOthers | `reference_tools` |
| TestBoundRefusalRead | `bound_thinking` |
| TestBoundThinkingLeftOut | `bound_thinking` |
| TestOtherRefusalKeepsThinking | `bound_thinking` |
| TestWithoutThinkingBlocks | `bound_thinking` |
| TestPluginBoundThinkingLeftOut | `bound_thinking`. Plugin stream delivery remains in integration |
| TestForeignReasoningWords | `seals_and_vertex` |
| TestForeignSealAcrossGroupMembers | `seals_and_vertex`. 5d-1 `Affinity` owns per-session seal history |
| TestForeignSealGrokToCodexAccount | `seals_and_vertex`. 3c-4 owns account backend selection |
| TestForeignSealAzureSummary | `seals_and_vertex` |
| TestVertexRetriesOnlyForVertex | `seals_and_vertex` checks the one-shot gate. 3c-4 dispatches the Vertex codec |

## Effort

Tests are in `retry_effort.rs`.

| Go test | Rust test or remaining owner |
| --- | --- |
| TestEffortRefusedGoesToAnotherAccount | `accounts`. 5d-6 integration orders the remaining accounts |
| TestEffortTheAccountListsLacks | `accounts` |
| TestEffortRefusedWords | `accounts` |
| TestEffortChangeKeepsTheCache | `updates`, `update_boundaries` |
| TestEffortUpdateRefused | `updates` |
| TestTakesEffortUpdates | `update_boundaries`. The caller supplies the feature flag |
| TestEffortChangeOtherVendor | `update_boundaries` |
| TestStreamEffortRefusalRetriesBeforeContent | `stream_levels`. The stream owner checks prior content |
| TestStreamEffortRefusalRetryBoundaries | `stream_levels`, `levels` |
| TestStreamOtherFailuresDoNotLearnEffort | `stream_levels` |
| TestRefusesThinkingOff | `thinking` |
| TestSub2APIThinkingOffRefused | `thinking` |
| TestClaudeDesktopProbeThinkingNeeded | `thinking` |
| TestWithThinkingEnabled | `thinking` |
| TestGeminiRefusedLevel | `levels` |
| TestGeminiThinkingOffAtItsLowest | `levels`. Initial translated settings belong to 3b |
| TestGeminiThinkingLevelRefused | `levels`. Chat compatibility retries require re-encoding at integration |
| TestGeminiMinimalRefusedTwiceAtOnce | 5d-6 integration must test concurrent attempts against one table |
| TestPassthroughGeminiMinimalRefused | `levels` |
| TestVertexMinimalTurnedAway | `levels` |
| TestVertexMinimalRetryOnlyForVertex | 3c-4 supplies the Vertex account context |
| TestToolsEffortRefusedOnChat | `tools::tools_without_effort` in `retry.rs` |
| TestToolsEffortNoneTaken | `tools::tools_without_effort` checks that trying none does not teach a restriction |
| TestToolsEffortNoneRefused | `tools::tools_without_effort` checks the restore flag. 5d-6 integration retains the first error |
| TestGroupPassesOverToolsRefusedOnChat | 5d-5 owns the next candidate and cooling decisions |
| TestForcedToolChoiceRefused | `tools::forced_choice` checks both rejections, retaining only the named tool |
| TestTranslatedEffortNoneRefused | `levels`, `required_words` |
| TestTranslatedEffortMinimalRefused | `required_words`, `tools::no_level_cycle` |
| TestTranslatedEffortMinimalAccepted | 5d-5 passes through accepted responses without invoking retry |
| TestEffortRequiredWords | `required_words` |
| TestEffortRequiredRefusalAskedAgainAtLow | `required_words` |
| TestOtherBadRequestNotAskedAgainAtLow | `required_words` |
| TestKimiChatThinkingOffRefused | `levels` |
| TestTranslatedThinkingOffRefused | `levels`, `thinking`. 5d-6 integration re-encodes translated requests |
| TestCodexEffortChangeReaders | `levels`, `updates`. Initial Codex history import belongs to 3b |
| TestCodexEffortChangeShownAndSent | 5d-5 reports the final on-wire effort, `levels` reads the last update |
| TestCodexEffortChangeReachesChatVendor | 3b translates a client's own updates before retry logic |
| TestAutoEffortGoesAsUpdate | `updates`, `evict_thread`. Auto effort selection precedes this step |

## Prefill and continuation

`prefill` is in `retry_learned.rs`. Stream decisions are in `retry_resume.rs`.

| Go test | Rust test or remaining owner |
| --- | --- |
| TestTrailingAssistantToNoPrefillModel | `prefill`, `scopes` |
| TestAnthropicPrefillToNoPrefillModel | `prefill` |
| TestTrailingAssistantRelayedToNoPrefillModel | `prefill` |
| TestStreamCutOnNoPrefillModel | `resume_guards`, `prefill` |
| TestUserLastBody | `prefill` |
| TestGeminiContentsNeverEndWithModel | `prefill` for relays. 3b builds translated turns |
| TestGeminiToolResponseTurnHoldsNoText | `prefill`, `gemini_wire` |
| TestAgyBackgroundTextAfterToolResultStaysUser | `prefill` |
| TestStreamCutMidReplyContinues | `resume_marks` |
| TestStreamCutContinuationEchoDropped | `echo` |
| TestStreamCutAfterToolCallEndsAsBefore | `resume_guards` |
| TestStreamCutContinuesOnlySoLong | `resume_guards` |
| TestStreamCutMidThinkingContinues | `resume_marks`, `echo` |
| TestStreamCutMidThinkingContinuesOnAnthropic | `resume_marks` |
| TestStreamErrorMidReplyContinuesAtOnce | `resume_guards`. The stream reader owns early return |
| TestContinuationUnecho | `echo` |
| TestStreamCutOnPlainChatEndsAsBefore | `resume_guards` |
| TestStreamCutContinuesWithDeepSeekPrefix | `resume_marks` |
| TestStreamCutContinuesOnAnthropic | `resume_marks` |
| TestStreamCutTrimsPrefillWhitespace | `resume_marks` |
| TestStreamCutPrefillRefusedEndsAsBefore | `resume_guards`, `cut_refusal` |
| TestStreamCutUsageSumsTries | 5d-6 integration combines usage through the existing hold/splice path |
| TestChatPrefill | `resume_marks`, `resume_guards` use `Rules::prefill` |
| TestPrefillHow | `resume_marks`, `resume_guards` |
| TestBuildChatResumePrefillMarks | `resume_marks` |
| TestChatDoneEndsTranslatedReply | 5d-5 translated stream termination |
| TestAnthropicStopEndsTranslatedReply | 5d-5 translated stream termination |
| TestResponsesCompletedEndsTranslatedReply | 5d-5 translated stream termination |

## Reproduction

From the workspace root, pipe `python3 tests/unit-rust/tests/retry/oracle.py OLD SCRATCH --seed 53919` into `cargo run --locked -p moepie-unit-tests --example retry_compare`. `OLD` contains the reference `internal/` tree. Use an empty scratch directory and a local Go cache containing gjson v1.19.0. The generator extracts the old functions into an offline harness. Its provider has no proactive changes. It assumes decoded messages, standard JSON and no embedded stream status. The comparison checks retry decisions and bytes separately. The account, channel and stream predicates have no output body. Echo cases compare released text. No network exchange or shared preferences are simulated.

Each populated cell has 64 inputs per named rule. Each decision group has 32 positive and 32 negative inputs. Echo has 32 complete matches and 32 divergent prefixes per wire. The comparator fails on any changed byte, including object key order.

| Rule | Chat | Responses | Messages | Gemini |
| --- | ---: | ---: | ---: | ---: |
| Output cap, token floor, remaining context, sampling, channel (each) | 64 | 64 | 64 | 64 |
| Optional fields, prefill (each) | 64 | 64 | 0 | 64 |
| Strict, effort, account, stream (each) | 64 | 64 | 0 | 0 |
| Echo | 64 | 0 | 64 | 0 |
| Message reasoning, token name, tools with effort (each) | 64 | 0 | 0 | 0 |
| Passthrough, foreign seals (each) | 0 | 64 | 0 | 0 |
| Display, references, bound thinking, beta (each) | 0 | 0 | 64 | 0 |
| Gemini level | 0 | 0 | 0 | 64 |
| Total | 960 | 832 | 640 | 512 |

Seed 53919 produced 1,152 rewrites and 1,152 stops, 512 predicate checks and 128 echo cases. All 46 groups agreed byte for byte on the generated outputs. The status counts were 200 (128), 400 (1,201), 404 (104), 422 (700), 500 (672), 502 (51) and 503 (88). Sampling covered `temperature` (131) and `top_p` (125). Optional fields covered `verbosity` (24), `prompt_cache_options` (21), `metadata` (19), `parallel_tool_calls` and `thinking` (18 each), `store` (16), `enable_thinking` (15), `service_tier` and `stream_options` (14 each), `safety_identifier` (13), `prompt_cache_key` (12) and `prompt_cache_retention` (8).

The oracle tests the legacy helper functions on a fixed set of refusal patterns. The account, channel and stream decisions use a known account, an alternative API and no embedded status, respectively. The Gemini case fixes the replacement level to low after testing the old matcher. Multi-step negotiation, elapsed time, eviction, configuration updates, Vertex signatures, forced tool selection, compact prompts, split Gemini tool results, resumption eligibility and protected client fields have direct unit tests outside the randomized comparison.
