# Same-route retry coverage

The source is `internal/gateway` at `53919f2f82`. Each name below includes the Go `Test` prefix. The decision tests exercise sent requests. `run/passing.rs` drives real HTTP requests through the main loop and a loopback provider.

`four_entries_pay_each_refusal_and_rewrite_before_switching` and `four_entries_exhaust_the_edit_then_switch_or_return_the_last_error` check Chat, Messages, Responses and Gemini callers against Chat. Each checks attempt order, the retry bytes, the paid failure and final ledger row, provider slots and outstanding reservations. `tools_trial_is_fresh_on_each_account`, `edits_do_not_leak_to_the_next_account_or_delayed_visit` and `room_survives_a_delay_only_for_its_owner` cover visit-local state. `rejected_tools_trial_returns_first_error_and_prevents_a_new_trial`, `commit_optional_fields_only_on_complete_delivery` and `translated_choice_replays_the_accepted_cap` distinguish immediate facts, conditional facts and replay. `refused_channel_uses_the_other_api_without_switching_account` checks permanent and temporary API selection.

`last_lane_delays_are_bounded_even_when_patience_is_off` covers short 503 and 429 waits and a lone region rejection. Other eligible accounts go first after a region rejection. A second rejection skips the remaining accounts for that provider and model (`gateway.go` 4173–4191). `run/patience.rs` covers cooldowns, multiple busy lanes and both overloads on a retained lane. `run/review.rs` checks the small-window fallback after short retries.

`run/continuing.rs` checks the live handoff. `held_effort_uses_only_the_status_from_the_event` distinguishes an unnamed error from an explicit 502. `two_cuts_keep_one_response_and_one_usage_total` checks the actual capped Messages body, a partial echo, contiguous Responses sequence numbers, one response start and one usage row. `chat_prefix_keeps_message_blocks_and_uses_the_beta_root` covers a Chat error after text, a reasoning prefix, the beta path and Messages block indices. `coded_error_after_text_cannot_resume` and `refused_prefill_preserves_the_cut_and_disables_future_resume` verify terminal errors and suppression of later attempts.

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
| TestChatTokenFieldRetriedWhenNamed | `tokens`, `scopes`, `rename_first`, `duplicate_token` |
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
| TestEffortRefusedWords | `accounts`, `stream_and_account_quotes` |
| TestEffortChangeKeepsTheCache | `updates`, `update_boundaries` |
| TestEffortUpdateRefused | `updates` |
| TestTakesEffortUpdates | `update_boundaries`. The caller supplies the feature flag |
| TestEffortChangeOtherVendor | `update_boundaries` |
| TestStreamEffortRefusalRetriesBeforeContent | `stream_levels`. The stream owner checks prior content |
| TestStreamEffortRefusalRetryBoundaries | `stream_levels`, `levels` |
| TestStreamOtherFailuresDoNotLearnEffort | `stream_levels` |
| TestRefusesThinkingOff | `thinking` |
| TestSub2APIThinkingOffRefused | `always_thinking`, `thinking` |
| TestClaudeDesktopProbeThinkingNeeded | `probe`, `replay_enabled` and the nested desktop error at `desktop_probe:255` |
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
| TestToolsEffortNoneRefused | `tools::tools_without_effort` checks the restore flag. `rejected_tools_trial_returns_first_error_and_prevents_a_new_trial` checks the client error |
| TestGroupPassesOverToolsRefusedOnChat | 5d-5 owns the next candidate and cooling decisions |
| TestForcedToolChoiceRefused | `tools::forced_choice` checks both rejections, retaining only the named tool |
| TestTranslatedEffortNoneRefused | `levels`, `required_words` |
| TestTranslatedEffortMinimalRefused | `required_words`, `tools::no_level_cycle` |
| TestTranslatedEffortMinimalAccepted | 5d-5 passes through accepted responses without invoking retry |
| TestEffortRequiredWords | `required_words` |
| TestEffortRequiredRefusalAskedAgainAtLow | `required_words` |
| TestOtherBadRequestNotAskedAgainAtLow | `required_words` |
| TestAnthropicPassthroughModelThatAlwaysThinks | `always_thinking`, legacy gateway:671 |
| TestAnthropicPassthroughDashScopeThinkingRestricted | `thinking`, legacy gateway:696 |
| TestAnthropicPassthroughAlwaysThinksInChinese | `always_thinking`, legacy gateway:720 |
| TestAnthropicPassthroughMiniMaxArkThinkingOffRefused | `thinking`, legacy gateway:739–740 |
| TestAnthropicPassthroughKimiThinkingOffRefused | `thinking`, legacy gateway:780 |
| TestAnthropicPassthroughAlwaysThinksInEscapedChinese | `unicode_messages`, legacy gateway:815 |
| TestOpenRouterMandatoryReasoningRetries | `thinking`, `mandatory_minimal` |
| TestPassthroughEffortNoneRefused | `levels`, legacy gateway:883 |
| TestPassthroughMinimalRefusedNoneTaken | `quoted_levels`, legacy gateway:925 on Chat and Responses |
| TestOtherOffNamed | `quoted_levels`, legacy gateway:951–954 |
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
| TestStreamCutMidReplyContinues | `resume_marks`, `two_cuts_keep_one_response_and_one_usage_total` |
| TestStreamCutContinuationEchoDropped | `echo`, `two_cuts_keep_one_response_and_one_usage_total` |
| TestStreamCutAfterToolCallEndsAsBefore | `resume_guards` |
| TestStreamCutContinuesOnlySoLong | `resume_guards` |
| TestStreamCutMidThinkingContinues | `resume_marks`, `echo` |
| TestStreamCutMidThinkingContinuesOnAnthropic | `resume_marks` |
| TestStreamErrorMidReplyContinuesAtOnce | `resume_guards`, `chat_prefix_keeps_message_blocks_and_uses_the_beta_root` |
| TestContinuationUnecho | `echo` |
| TestStreamCutOnPlainChatEndsAsBefore | `resume_guards` |
| TestStreamCutContinuesWithDeepSeekPrefix | `resume_marks` |
| TestStreamCutContinuesOnAnthropic | `resume_marks` |
| TestStreamCutTrimsPrefillWhitespace | `resume_marks` |
| TestStreamCutPrefillRefusedEndsAsBefore | `run/continued.rs` checks the unrecognized wording in `continuation_error_other_prefill_wording_reaches_chat`. `refused_prefill_preserves_the_cut_and_disables_future_resume` covers the recognized refusal. |
| TestStreamCutUsageSumsTries | `usage_snapshots`, `continued_start` cover translated continuation through `Echo::filter` |
| TestChatPrefill | `resume_marks`, `resume_guards` use `Rules::prefill` |
| TestPrefillHow | `resume_marks`, `resume_guards` |
| TestBuildChatResumePrefillMarks | `resume_marks` |
| TestChatDoneEndsTranslatedReply | 5d-5 translated stream termination |
| TestAnthropicStopEndsTranslatedReply | 5d-5 translated stream termination |
| TestResponsesCompletedEndsTranslatedReply | 5d-5 translated stream termination |

## Integration order

1. Enumerate candidate routes. Bind provider, model, outbound protocol, account and API key ID (when present) **before** calling `Table::known(route, now_ms)` for each candidate. If all channels are marked, try the configured model API or the provider's first API. If preparing an alternate fails or revisits an API, classify the original failure. Use `learned::takes` to defer a login until just after the first eligible peer with the same provider, model and fixed effort. Keep it as a fallback. On an account-level refusal, promote peers that are not resting, leave the login available at other levels and return 400 if nobody remains. Refresh the snapshot on any identity change. Keep one table per listener beside the credential-specific auth and coding preferences in `vendor::Learned`. Preserve the latter's 1,024-entry LRU. Retry rules and refused block digests have separate FIFO limits of 4,096 and 16,384. Writes prune expired entries, reads ignore them. Channel marks last five minutes, account marks through one hour, other marks one day.
2. The gateway owns one `RouteRequest` per candidate. Decode it from the unchanged input with `request::for_upstream` when entering that route. Drop it when leaving, even if the next candidate uses the same wire. `unforce_parsed` and `vertex_parsed` edit that owned request in place. Apply learned `Forced` via `unforce` before encoding. Check `Filled` before supplying a default output limit. Encode and normalize betas once. For Messages, save the encoded body as `Sent.before_adaptive` before `Rules::body` when thinking is present. The rule restores the original enabled budget under the current cap, keeping it strictly below `max_tokens` or disabling thinking if fewer than 1,024 tokens fit. It respects rejected display and thinking fields and removes synthesized effort. Client adaptive requests stay adaptive. Apply `retry::prepare` with the route snapshot and keep its borrowed or edited bytes and headers. For Responses without `NoUpdates`, call `Threads::prepare` once. Only when it inserts updates, retain the prior bytes as `before_updates`. Threads use conversation, cache key, provider, credential and model, limited to 4,096 entries, one day and 128 changes each. `NoUpdates` also distinguishes API keys by routing ID. `Bound` uses the login account when present and remains shared across a provider's API keys.
3. Create a fresh `Budget` alongside the candidate's `RouteRequest` and ordered `Replay` list. Discard these when leaving that candidate, including before a delayed return. Only 4xx and eligible 502 corrections use this budget. Two edits to the request itself survive all visits. Raise the output floor once and remove foreign encrypted items in at most two steps (reasoning, then compaction). Replay these edits in order across delays, endpoints and credentials. `run/continued.rs` counts sends for constant refusals, a changed minimum on the next account and repeated refusals after a delay. Like `plainFor` and `roomFor`, remember update rollback and available reply room separately for the matching account and model during the request. `Patience::overload` alone counts overloads before any immediate retry, affinity retry or queue decision. Check `spent` (two overloads per account and model) and check `too_quiet` before waiting. Parse each refusal once with `Refusal::parse`. Pass the actual sent bytes, headers, ownership markers and levels to `Budget::decide_parsed`. Before downstream content use `stream_parsed` for held failures. `hold::Failure` retains the raw event and its `named: Option<u16>`. Use effective status for the refusal. Only the event itself can supply a named status. Explicit 502 blocks correction. An unnamed 502 can carry a foreign seal, a thinking requirement, a refused off level or an account restriction. The last records the account fact without lowering an explicit high level.
4. Record `now` and report `seal` against rejected bytes even on the last attempt. Keep the first tools refusal through a trial of none and honor `restore_tools_error`. Only a returned body authorizes another byte-level send. Carry `next`, bytes and headers forward. Move `Sent.filled` on rename. The removal replay stores the actual deleted name, including a renamed field. Roll back only gateway updates on the current bytes and clear `before_updates`. Commit accumulated `on_success` only on route success. For terminal failures, check temporary channel marks only if another API is available. Permanent `Endpoint` needs positive wrong-endpoint evidence.
5. Keep each accepted `Decision.replay` on this route in send order, at most 12. Both initial encoding and re-encoding apply the route's signature and reasoning restoration rules. Apply the Zen free Chat wire format after every body change, including continuation. If `unforce_parsed` or Vertex-only `vertex_parsed` changes the IR, re-encode with the initial route snapshot. **Skip `Threads::prepare` on this re-encode** even while `NoUpdates` is still pending. Pass `before_updates: None` for that clean encoding. A rollback replay then leaves it intact. Then call each `Replay::apply` on the preceding result with matching provenance. Stop on failure. This preserves accepted facts, room and token floor, removal of a gateway fill, between-tools mode, mandatory-off cleanup, missing effort, the tools trial, seal removal and update rollback. Keep temporary edits out of the learning table. Only the token floor and seal removals from step 3 follow the request to another route.
6. After partial output, call `resume::plan` only for translated Chat and Messages upstreams. Supply the **actual successful send after retries**, before appending any continuation turn. Reuse that base for both cuts with accumulated text and usage. Switch DeepSeek to the beta API root when `Resume.beta` is set. Merge Messages text into an existing assistant tail. Keep signed blocks and use protocol history repair to move text before calls and answer interrupted calls. Keep the downstream encoder open. Feed decoded events through `Echo::filter` before encoding. On a second cut, decide whether to continue **before** draining any partial echo. Call `echo.end(End::Retry)` to discard an unconfirmed prefix if another attempt will follow. On a normal stop, `Echo::filter` returns any pending text before the stop event. If the last segment breaks, pass any held tool text through the filter. Leave a prefix that still matches the prefill unconfirmed, as `continuation.unecho` does. A mismatch releases the full new text. Echo suppresses the new Start and emits cumulative Usage by adding each attempt snapshot to the fixed `Cut.usage` baseline. Pass `Echo::usage()` directly into the next cut and accounting. Forward both events when a partial prefix is released. Raw passthrough has no continuation after text. The earlier handover before text uses `hold/splice` for Messages indices and Responses IDs and sequence numbers.

   `run/continued.rs` checks that group members resume transport cuts only. Direct model requests may also resume an uncoded stream error even with multiple credentials. The comment clock survives the transition from initial selection to continuation. Only newly delivered text or thinking refreshes the Responses quiet deadline. A failed prefill closes its own trace and ledger attempt at the upstream status. Its usage joins the single reply total. Keep the interruption when the gateway declines to send or an HTTP 400/422 explicitly refuses prefill. Otherwise surface the sanitized continuation error. Connection failures, non-streaming replies and HTTP 5xx can consume the remaining continuation attempt. Never append a generated JSON answer to partial text.

   `run/passing/continuing.rs` owns the response until completion or disconnect. `reply::Translation::read_filtered` and `interrupted_filtered` pass decoded batches to `Transcript::filter` after tool recognition and before client encoding. On a terminal interruption call `release_filtered` to flush held tool text through the echo filter. In Go, `streamTranslated` creates `textCallSee` per segment but shares one `zenReply`. Its `releaseShell` can send an incomplete call at the next start. Rust discards the partial call on restart to avoid combining arguments from separate attempts. When a plan is accepted, discard the partial echo before the wait, even if the next send fails. `restart_upstream` resets framing, decoder, text tool recognition and Zen buffers while preserving the tool bindings and client encoder. `Round::wait` releases admission and renews the key reservation. The reply holds the previous provider reservation until renewal succeeds, then replaces it before sending. If renewal fails, the existing reservation covers the delivered usage. Each resumed send has its own trace attempt. The reply settles once. Accumulated text and thinking are bounded together by `reply::LIMIT`. After a tool call, image, search or overflow, the stream keeps delivering without further continuation.

   Version 0.1.17 moved `cache_control` to the new assistant prefix when rebuilding a Messages continuation. Moepie keeps it on the original prompt so the request can reuse the cached prompt and avoid a separate cache write for a short prefix.

## Gateway review regressions

| Behavior | Tests |
| --- | --- |
| Paid resend loses admission after handover | `resend_denied_after_paid_handoff_keeps_both_rows` |
| Second cut and failed prefill | `planned_retry_discards_unconfirmed_echo_even_if_prefill_fails` |
| New SSE segment discards the incomplete frame and retains reply state | `resumed_model_starts_with_a_clean_frame_and_retains_prior_observations`, `resumed_observer_keeps_reasoning_counters_and_first_model` |
| Connection and proxy failures during continuation end as a transport cut | `resumed_transport_reports_connection_loss_for_connect_and_proxy` |
| Interrupted recognition and final release | `cut_tool_text_is_held_until_the_retry_decision`, `resumed_zen_drops_pending_shell_but_keeps_binding` |
| Region repeat keeps waiting peers until the first round | `region_before_first_round_repeats_with_a_waiting_peer`, `regional_repeat_preserves_busy_peers_and_stops_after_round_start` |
| Alternate API and simultaneous refusals | `failed_alternate_still_classifies_original_channel_error`, `simultaneous_channel_marks_fall_back_to_preference_or_first_api` |
| Re-encoding and field edits | `zen_keeps_wire_rules_across_reencoding_and_field_edits`, `reencoding_keeps_recalled_reasoning_and_gemini_signatures` |
| Plan restrictions, reserve order, last login and privacy | `run/passing.rs` tests starting with `effort_refusal_` |
| Credential scopes | `update_threads_use_the_api_key_but_bound_blocks_do_not`, `update_refusal_is_local_to_one_api_key` |
| Gemini 3 text, image and explicit Antigravity tiers | `gemini_wire_level_and_trace_agree`, `signed_gemini_records_the_level_inside_the_request_envelope`, `account_levels` |
| Messages caps and pre-adaptive Claude | `message_budget_caps_determine_the_recorded_effort`, `capped_message_budget_is_recorded_after_translation`, `legacy_claude_max_uses_only_the_budget` |
| Gemini level edits and login-specific plan refusals | `gemini_envelope_edits_only_the_active_level`, `google_level_refusal_rewrites_and_remembers_the_sent_field`, `google_plan_refusal_changes_login_and_keeps_the_level` |
| Gemini-compatible Chat with thinking off | `gemini_chat_uses_catalog_off_level` |
| Disconnect before or after decoding resumed usage | `resumed_body_dropped_before_first_poll_keeps_held_usage`, `resumed_disconnect_counts_unread_and_repeated_usage_once` |
| Gemini error codes and comments | `gemini_coded_resume_error_stops_before_another_send`, `gemini_does_not_forward_provider_comments` |
| Non-streaming HTTP success after a cut | `continuation_error_non_stream_reply_does_not_append_generated_text` |
| Denied admission and final comment ordering | `resumed_key_denial_counts_the_delivered_segment_once`, `continuation_comments_during_headers_and_first_frame_share_one_clock` |

The trace records the level after edits, including the Messages budget that fits under the output cap. Gemini 3 text models map off to low. An explicit Antigravity minimal tier stays minimal on Flash. The remaining image cases follow the encoder's high default. On disconnect the last upstream usage snapshot is added to the fixed total before this segment. Repeated observations replace the same counters. Stream errors are classified from the original event before client formatting. A non-streaming reply retains its HTTP status in that attempt, even when the downstream stream ends in failure.

## Review regressions

The tests in `retry_review.rs` and `retry/review_paths.rs` cover the review findings.

| Finding | Tests |
| --- | --- |
| 1 and level-specific learning | `quoted_levels`, `stream_and_account_quotes` |
| 2 | `rename_first`, `error_codes_are_not_caps`, `parenthesized_limits` |
| Reasoning parameter scope | `reasoning_parameter`, `stream_reasoning_parameter` |
| 3 | `probe`, `between`, `always_thinking` |
| 4–5 | `replay_enabled`, `rollback_keeps_other_edits`, `held_stream`, `echo_boundary` |
| 6–7 | `duplicate_token`, `nested_and_escaped_rename`, `array_edits`, `inserted_text`, `array_origins`, `moved_definition_keeps_raw_numbers`, `marker_collisions_and_reverse_spelling` |
| 8–9 | `exhausted_budget`, `speculative_none_keeps_unrelated_retries`, `repeated_seals`, `seal_distance` |
| 10–11 | `mandatory_minimal`, `combined_levels`, `missing_history` |
| 12–14 | `unicode_messages`, `escaped_keys`, `reference_words`, `reference_boundaries`, `null_parts` |
| Block isolation | `bound_capacity` |

Second review regressions live in `retry/envelopes.rs`. Cases 1–3, 6 and 10 use `inline_and_unknown`, `decoded_text_is_bounded_and_not_empty`, `limit_targets`, `nested_parameters`, `nested_locations`, `escaped_level` and `unicode_choice`. Case 4 uses `preserve_budget`, `continued_start`, `usage_snapshots`, `held_cases` and `reencode`. Cases 5, 7, 8 and 9 use `opaque_history`, `shallow_edits`, `cap_boundaries`, `speculative_required` and `unexpected_ref`. `nested_array_echo` guards against interpreting a validation input as a rejection inside multiple levels of arrays. `review_paths.rs` also checks named status, tool failure recovery and explicit targets. `thread_level_after_downgrade` respects client updates, `raw_carrier_and_model_code` distinguishes the channel code and relay body, and `history_outside_dom_range` keeps large numeric literals opaque.

Third review tests are grouped by behavior. Follow-up tests cover Gemini `contents` and `role` with `parts`, field-local invalid values, explicit effort lists during a tools trial, blank assistant tails and a shared 256 KiB scan allowance for malformed envelopes.

Two known limits remain. Nonstandard relays that put explanations in `provider` or `content`, or a `type` example beside other keys, can lose that text during echo filtering. Messages continuation expects already paired protocol output and only repairs the final turn with literal `tool_use` keys, leaving earlier unpaired calls and escaped spellings alone.

| Findings | Tests and boundaries |
| --- | --- |
| 1, 2, 9, 10 | `retry/explanations.rs` checks plain tails after 256 scans, unknown wrappers, request echoes, sibling text, scoped flags and both quote styles. A standalone turn containing both `role` and `content` is itself an echo. A lone echo key does not suppress sibling explanations. `generated_explanations_and_echoes` runs 512 seeded mixtures with multiple JSON segments and excess brackets. Parsing stays bounded to 64 KiB, depth 12 and 256 segments. Past the scan limit the unparsed suffix is retained verbatim. `escaped_inline_object` also covers a quoted JSON object inside a plain relay message. |
| 3, 5, 11 | `retry/order.rs` covers learned and sequential edits in both orders, actual deleted names after rename, and opaque numeric values. `updates` proves the rejection survives re-encoding without another thread update. |
| 4 | `forced_choice` and `seals_and_vertex` check the edited candidate and an independent next candidate. |
| 6 | `retry/continuation.rs` checks retry versus final release, text and block tails, signatures, call order, raw arguments and interrupted results. `echo_boundary` checks final release. |
| 7, 8 | `retry/conditions.rs` checks the same off trial in both delivery modes, unrelated priority errors, long `param` and `loc` explanations, request amounts, IDs, codes and multiple limits. |

Two existing behaviors remain unchanged. Top-level map edits sort keys and collapse duplicate siblings to the last value as in Go, except for the direct token rename. Responses inputs containing any Unicode escape can still trigger a scan of the full item list for an escaped `configuration_update`.

## Reproduction

From the workspace root, pipe `python3 -B tests/unit-rust/tests/retry/oracle.py OLD SCRATCH --seed 53919` into `cargo run --locked -p moepie-unit-tests --example retry_compare`. Supply the reference tree containing `internal/`, an empty scratch directory and a local Go cache with gjson v1.19.0. The generator extracts Go helpers offline. It uses standard JSON, a provider without proactive changes, and no embedded stream status. It compares decisions, rewritten bytes, account level lists and the scope of off refusals. Predicate-only rows have no output bytes. Echo compares released text.

The randomized set uses eight formats. The column headed Each counts inputs per format for OpenAI JSON, Anthropic JSON, Gemini JSON, nested relay JSON, plain text, escaped Unicode, English with apostrophes and Chinese. Legacy adds the original test literals and constructed server responses indexed by `legacy.py`. Echo uses chunk sequences only. The protocol counts also include 24 parenthesized cap cases (six per protocol) and 24 JSON errors with nonempty parameters (four mandatory and eight stream errors per Chat or Responses). The stream cases include both `error` and `response.error`. Another 36 envelopes cover inline JSON, multiple segments, unknown keys and field paths (18 caps), `response.error` and `metadata.raw` with explicit parameter names (12 account, stream and effort cases), `enable_thinking` (2), escaped text (3) and unexpected references (1).

The third review adds 105 cases. The 81 Chat cap cases cover excess brackets (16), sibling and wrapped explanations (32), nested echoes (16), long targeted errors with the field before the message (16) and a quoted inline echo (1). Five Messages caps compare both retry orders with Go's `withMaxOutput`. The other cases cover scoped field rejection (4), an opaque number (1), quoted levels (2), forced choice and Vertex refusal predicates (2), fill removal and update rollback after re-encoding (2), partial echo cuts (2), assistant tail merging with and without tools (2) and off trials in both delivery modes (4). For merging, the fixture extracts Go's same-role push and block pairing, and compares canonical JSON. Route isolation, exact raw arguments and ordered replay are also checked directly in Rust. The Go helper does not simulate candidate changes or stream restarts.

| Rule | Chat | Responses | Messages | Gemini | Each | Legacy |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| account | 512 | 532 | 0 | 0 | 129 | 8 |
| beta | 0 | 0 | 514 | 0 | 64 | 2 |
| between | 0 | 0 | 513 | 0 | 64 | 1 |
| bound | 0 | 0 | 522 | 0 | 64 | 10 |
| cap | 618 | 527 | 523 | 520 | 256 | 8 |
| channel | 512 | 518 | 512 | 512 | 256 | 6 |
| echo | 65 | 0 | 65 | 0 | 0 | 0 |
| effort | 527 | 531 | 0 | 0 | 130 | 12 |
| enabled | 0 | 0 | 515 | 0 | 64 | 3 |
| filled | 1 | 0 | 0 | 0 | 0 | 0 |
| floor | 525 | 512 | 512 | 512 | 256 | 13 |
| forced | 0 | 0 | 516 | 0 | 64 | 2 |
| gemini-level | 0 | 0 | 0 | 524 | 64 | 12 |
| merged | 0 | 0 | 4 | 0 | 0 | 0 |
| message | 516 | 0 | 0 | 0 | 64 | 4 |
| optional | 520 | 572 | 0 | 512 | 192 | 61 |
| pass | 0 | 519 | 0 | 0 | 64 | 7 |
| prefill | 515 | 512 | 0 | 513 | 192 | 4 |
| refs | 0 | 0 | 536 | 0 | 66 | 7 |
| required | 539 | 4 | 0 | 0 | 65 | 14 |
| room | 518 | 512 | 513 | 512 | 256 | 7 |
| sampling | 522 | 512 | 512 | 512 | 256 | 10 |
| seal | 0 | 534 | 0 | 0 | 65 | 14 |
| shape | 0 | 0 | 530 | 0 | 64 | 18 |
| stream | 531 | 524 | 0 | 0 | 128 | 11 |
| strict | 520 | 514 | 0 | 0 | 128 | 10 |
| thinking | 0 | 0 | 552 | 0 | 65 | 29 |
| token | 528 | 0 | 0 | 0 | 65 | 8 |
| tools | 515 | 0 | 0 | 0 | 64 | 3 |
| trial | 7 | 0 | 0 | 0 | 0 | 0 |
| update | 0 | 514 | 0 | 0 | 64 | 1 |
| vertex | 0 | 0 | 0 | 515 | 64 | 2 |
| Total | 7,991 | 7,337 | 6,839 | 4,632 | 3,273 | 287 |

With seed 53919, 26,522 of 26,799 cases agree directly with Go. This includes all 287 legacy rows. The comparator verifies 71 intentional corrections, including 30 from prior rounds. Go takes `2013` from `8192 (2013)` and learns `1210` from `error (1210)` across four protocols. Rust keeps 8192 in the first case and stops in the second. Go also retries 12 refusals naming `messages[1].reasoning_content` or `reasoning.summary`. Rust leaves those requests alone. Six nested `text.verbosity` errors no longer trigger reasoning or account changes. Four legacy misses now trigger corrections for escaped Chinese, a doubly escaped effort level, escaped tool choice and an unexpected tool reference.

The third review checks independent expected results for both implementations on all 81 Chat caps and four trials. Of these, 36 differ.

- Go reads 16 echoed caps under unknown wrappers and one in a quoted inline request. Rust ignores all 17.
- The cap lies beyond Go's 120-byte search window in 16 `param` or `loc` errors. Rust reads the complete targeted explanation and excludes the request amount, request ID and error code.
- Go's non-Vertex Chat restore predicate at `gateway.go:7402` accepts the priority list but misses the enabled requirement and Gemini's refusal of none. Go also has earlier thinking and Gemini branches at lines 7322 and 7333, and only Vertex gets the Gemini test at 7402. Rust restores the first tools error for both refusals and leaves priority alone. The trial column compares the restoration predicate, not the complete Go dispatch loop.

The follow-up adds 11 cases. Both implementations agree on two malformed 64 KiB inputs, two blank assistant tails and two effort lists. Five differences have separate expected values for each side. Go accepts two limits echoed by Gemini, treats a priority list as an effort refusal and uses the outer field for two nested `invalid_value` cases. Rust excludes echoed turns, requires an effort target and drops `store` only if the invalid value belongs to a different field.

The remaining 206 differ on the serialized envelope and match Go on the same plain message. The comparator checks the plain decision, bytes and learned values for each such row and fails on any other difference.

- In 87 escaped Unicode rows, the last hex digit of the escaped colon abuts an English word in the raw JSON. Decoding restores the word boundary for 32 message fields, 32 token names, 16 tool references and seven display errors.
- In 112 relay rows, nested escapes hide the channel denial (80) or quoted thinking level (32).
- Two raw JSON rows match an unrelated `invalid` in the envelope after `tool_reference`. The decoded message only mentions a missing field.
- Five account rows retain `none,low` from escaped double quotes where the old parser returned an empty list.

The protocol columns include all formats. Status totals are 200 (128), 400 (12,830), 401 (1), 403 (1), 404 (835), 422 (5,612), 429 (2), 500 (5,377), 502 (409) and 503 (1,604). The tests also check multi-step retries, eviction, protected client fields, compact prompts, Vertex IR edits, continuation limits and stream boundaries directly. The oracle does not simulate live connections, credential changes, clocks or an HTTP server.
