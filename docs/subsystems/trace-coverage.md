# Trace, waits, classification and repeated tool calls

These gateway helpers have no HTTP entry point yet. The table maps 0.1.17 test names (without the `Test` prefix) to unit tests in `tests/unit-rust/tests/`. A unit test covers the decision or data it names. The final column identifies the remaining integration work.

## State and ownership

- One `Trace` per listener. Admission assigns an ID. `Request` owns the live entry until `finish` or drop. Live counts are bounded by admission concurrency, independent of history eviction. Record a lane from its opaque account key and model, end the previous attempt before switching, and keep the guard through streaming. `Trace::new` retains 60 rows, up to 120 while live, with an 8 MiB record budget. On every change, evict completed rows first. The byte estimate counts owned capacities and excludes the live counters and container bookkeeping.
- `skip` works before and after `show` or `routed`. Early skips precede the plan's exclusions. Supply delivered model, served tier and time to first token at `end_attempt`. `finish` fills any missing values (empty names or zero time) on the last attempt. Its status and error describe delivery separately. With no attempt the session view uses `finish` alone.
- Browser extension keys cannot read any trace view. Pass `Reader` an origin assessed by the outer access guard. Only an unrestricted direct local reader can inspect the full trace and active calls. `latest` is a narrower session view. A shared connection requires an authenticated identity and prior sharing authorization. Restricted readers see only rows from their own key. Never supply raw headers, prompt text, tool arguments or upstream error messages as labels. Session and key comparisons use internal digests. Lane IDs are digests. Folders retain at most two components.
- `Waiting` belongs to one request and holds only counters. Supply elapsed time, record body and queue transitions, and rearm from `check().next` on transitions and wakeups. Call `show` on the guard when requested. `routed` replaces its placeholder. `stop` disarms the watch. A timeout is returned once. The caller must claim the response before writing it.
- One `Classifier` per listener. Set `Question.scope` to the opaque authorization scope. The digest also includes model, ordered case-folded kinds, previous intent, effort and messages, effort flag and current text. Outstanding entries live until the leader returns or drops, bounded by concurrent requests. Completed answers expire logically after 10 minutes. Transport failures and full transport timeouts rest the model for 30 seconds in the same scope. Each retained map has a 4096-entry limit across scopes. The model row holds both the latest failure and the cooldown cause. Evict inactive rows first, oldest first within each class. If all rows are cooling, only another cooldown may replace one. `failure` uses scope and model. `group_failure` uses scope and group and checks the current model. Success clears the corresponding issue. Invalid answers and exhausted shared waits do not rest a model.
- On a new turn, pass masked input and the session word filter to `context`, fill previous intent and effort, use `Question::for_group`, and copy the decision into `RuleRequest.intent` before `decide_rule`. Pass `Inquiry { agent, group, question }` and the same mutable `Budget` to `classify` for every group in a request. Mark `Wait::Classifier` around the entire call. Both transport and waiting on another request consume the budget. A waiter timing out leaves the leader running and records its own timeout at the current time. When the leader drops or exhausts its nested budget, waiters compete for one new call with their remaining time. An exhausted caller may still read a cache hit and never changes retained state. The callback owns transport, account restrictions and protocol adaptation. Use `ROUTER_AGENT` on internal calls. Check `tool_loop::detect` before contacting a vendor. `Loop::answer` uses the reply codec, and only the client should see `called`.

## Trace and active calls (`trace.rs`)

`folder_and_order_metadata` distinguishes a drive component from a two-letter folder or a longer name ending in a colon. `tiers_are_wire_facts` checks both sides of the 32-byte boundary. `live_history_accepts_the_exact_byte_limit` checks eviction at 8 MiB and one byte over with 61 live requests. `empty_poll_respects_request_and_server_deadlines` checks a one-second wait and the 25-second cap.

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| TraceTellsTheRoute, SessionRoute | `session_follows_handoff_and_completion`, `owner_only_and_scoped_session` | 5d-5 supplies attempts, 7-5 exposes queries and parses headers |
| TraceOrderIsAList | `placeholder_yields_to_route` | Empty order serializes as an array |
| RetryAfterRests | `session_follows_handoff_and_completion` records a rested 429 | 5c and 5d-5 select cooldowns and make the next attempt |
| TraceCarriesSmartSortKeys, TraceTellsTheCount | `folder_and_order_metadata` | 5b supplies the seat and quota values |
| ShortFolder, RouteKeepsItsFolderShort | `folder_and_order_metadata`, `folder_is_scoped_and_follows_moves` | Folder inheritance stays within caller, agent and session |
| GatewayTraceIsLoopbackOnly, SessionRoute | `owner_only_and_scoped_session`, `budget_limits_local_and_shared_reads`, `browser_key_cannot_read_even_its_own_session` | 7-2 and 7-5 supply authenticated origin and proxy checks |
| OwnerReadOnLoopbackAlone | Deferred to the trace client | Restricting outbound addresses when reading another process is outside the listener's read API |
| TraceWaitHearsABurstOnce | `coalesces_updates_without_missing_wake`, `broadcast_between_check_and_first_poll_is_observed`, `withdrawn_placeholder_is_not_a_new_route`, `empty_wakes_do_not_end_or_extend_poll` | Poll rechecks visible routes after each 250 ms burst. The broadcast test checks Tokio's notification contract |
| TraceKeepsInflight | `default_history_keeps_live_rows_up_to_hard_limit`, `trim_done_before_live_and_bound_growth` | Live lane ownership survives eviction |
| TraceTellsTheRoute, SessionRoute | `pending_skip_survives_routing`, `shown_skip_survives_routing`, `last_attempt_and_finish_share_delivery_facts` | 5d-5 supplies planning and delivery facts |
| Busy, CodexBusy, ConcurrencyTellsTheWholeGateway, ConcurrencyListsEachRequest | `drop_error_and_panic_release_once`, `session_follows_handoff_and_completion` | 5d-5 retains the guard through delivery, 7-5 serves the read API |
| BusyModelGoesBehind, BusyModelNotKeptAtNewTurn, BusyModelListedAsAnotherID, BusyAccountGoesBehind | Outside trace coverage | 5b owns plugin busy-load ranking and alias handling. 5d-5 wires it into selection |
| UpstreamTierShapes, ChatGPTBackendTierUnknown, OpenAIAPITierKept | `tiers_are_wire_facts` | 3c-4 supplies the backend identity |
| TierRecordedPerTry, TraceRecordsTheEffortSent | `session_follows_handoff_and_completion`, `tiers_are_wire_facts` | 5d-5 records what was sent after any retry |
| CodexOwnModelTraced, CodexOwnModelServedTraced | `session_follows_handoff_and_completion` distinguishes request and served models | 3c-4 wires the account backend |
| TraceNamesMovedAccount | No account labels in this view | Account display belongs to the later UI |

## Pre-routing deadlines (`waiting.rs` and `trace.rs`)

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| UnroutedUnknownHoldAnsweredSooner, UnroutedRequestShownThenAnswered | `show_then_claim_once`, `placeholder_yields_to_route` | Show at 15 s, unknown hold at 30 s, total at 120 s |
| UnroutedSlowBodyNotCutOff, UnroutedTrickledBodyAnswered408, UnroutedBodyArrivingBetweenReads | `body_timeout_during_and_between_reads` | 5d-5 reports reads and content length and stops the reader on 408 |
| UnroutedBodyRoomWaitNot408 | `body_room_is_not_an_upload` | Body buffer admission counts as queue time |
| UnroutedSlotWaitNotCutOff | `waits_overlap_without_double_counting` | Queue and classifier waits can overlap |
| UnroutedMaskingNotCutOff, UnroutedMostLeavesOutMasking | `masking_pauses_both_clocks` | Nested masking suspends both deadlines |
| UnroutedShownGivesWayToItsRoute, UnroutedQuickRequestLeavesNoTrace, UnroutedShownAsItsCaller, UnroutedCodexPathShowsItsModel | `placeholder_yields_to_route`, `unpublished_drop_does_not_wake_readers` | 5d-5 and 3c-4 supply normalized caller and model |
| UnroutedTimersLetGoOfRequest, UnroutedContextLetsGoOfRequest | `show_then_claim_once`, `drop_error_and_panic_release_once` | No request pointers in `Waiting`. Recheck actual timer and body lifetimes in 5d-5 |
| UnroutedMsgSaysTheMaskingModel, UnroutedMsgNamesTheModelOnlyWhenItIsOn | Deferred | Masking provider messages require the privacy integration |

## Intent (`classify.rs`)

`zero_budget_preserves_prior_records_even_on_cache_hits`, `fresh_waiters_share_one_retry_after_spent_or_cancelled_leader`, `cancelled_leader_does_not_extend_waiters_deadline` and `waiter_timeout_uses_its_own_timestamp` use paused time to separate request deadlines from model health. `invalid_answers_cannot_displace_a_cooling_models_cause` fills the model table with non-transport failures. `unicode_cut_and_prompt_and_numbers` compares all four prompt level numbers with their decoded answers. `followup_prompt_only_mentions_available_context` drops a stale intent and omits an absent assistant reply.

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| IntentRoutesATurn, IntentChoosesAmongRules, IntentNotAskedWhenItCantMatter | `rules_receive_intent_only_when_it_matters` | Also checks recursion. 5d-5 supplies turn and group context |
| ConcurrentClassificationSharesAnswer, ConcurrentClassificationSharesFailure | `concurrent_answers_and_failures_are_shared` | One callback per outstanding question |
| ConcurrentClassificationDistinctKeys | `distinct_questions_can_start_while_the_first_is_pending` | Unrelated calls may proceed |
| ConcurrentClassificationPanicReleasesWaiters | `cancellation_and_panic_release_waiters` | Includes cancellation and immediate retry |
| IntentAnswerKept, ClassifyKeepsAnAnswerPerTurnBefore | `cache_key_and_expiry` | Also isolates access scopes |
| ClassifierFailureIsKept, ClassifierFailureIsTheGroupsOwn, IntentClassifierFails, IntentClassifierFailsKeepsThePreviousIntent, IntentOddAnswerDoesNotRest | `model_rest_group_failure_and_previous_fallback`, `failures_and_cooldown_are_scoped`, `scoped_failure_tables_evict_the_oldest_entry` | Only safe failure categories are retained |
| ClassifierTimeoutSetting, NestedGroupsShareTheClassifierWait, DecisionKeyCutShortIsNotRested | `nested_wait_has_one_deadline`, `shared_wait_respects_remaining_budget_without_cancelling_leader`, `model_rest_group_failure_and_previous_fallback` | 5d-5 supplies the configured duration and shares it across groups |
| TurnBeforeEachProtocol, TurnBeforeCuts, UserText | `prior_text_only_across_protocols`, `tool_only_reply_stops_at_previous_user`, `unicode_cut_and_prompt_and_numbers`, `excludes_injected_turns_and_non_text_parts` | Scalar limits apply after filtering |
| UserTextSkipsWhatTheAgentPutIn, LastUserTextSkipsWhatTheAgentPutIn, IntentHoldsPastWhatTheAgentPutIn, IntentSkipsWhatTheCodexAppPutIn | `excludes_injected_turns_and_non_text_parts` | 5d-5 must pass the existing session filter and apply turn affinity |
| ChatClassifierIsToldWhatCameBefore, ChatClassifierPicksTheEffort, IntentClassifierEffort | `unicode_cut_and_prompt_and_numbers`, `thinking_without_a_level_requests_auto_effort` | 5d-5 issues the selected prompts and applies effort |
| IntentClassifierGroup, ClassifierModelHeldToTheKeysAccount | `cache_key_and_expiry` covers scope separation | 5d-5 must enforce account restrictions and route the injected call |
| ClassifierAsksThinkingOff, ClassifierThinkingAsEachVendorTakes, VisionEffortUnchangedByClassifier | `unicode_cut_and_prompt_and_numbers` covers optional reasoning | 3b and 5d-6 adapt vendor fields and retry explicit refusals |
| JevIsToldWhatCameBefore, JevSeesTheTurnBefore, JevIsToldTheTurnMaskedWhenTheGroupGoesUnmasked | `prior_text_only_across_protocols` covers prior extraction | Provider-specific classifier and masking integration supply the callback and its masked input |

## Repeated tools (`tool_loop.rs`)

`timing_in_user_text_is_progress` keeps ordinary user text verbatim. `incomplete_timing_labels_are_distinct_results` distinguishes missing durations and chunk IDs from actual values. `fewer_than_eight_wire_markers_pass_through` checks the legacy raw marker threshold with an escaped key that decodes to the same JSON.

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| ToolLoopIsStoppedOnEveryProtocol, ToolLoopStoppedOnCodexsOwnSignIn | `after_eight_whole_and_streaming` | Four protocols, eight completed exchanges. 5d-5 and 3c-4 must return locally before dispatch and record the rejection |
| Additional native histories | `responses_previous_id_keeps_visible_exchanges`, `responses_user_image_handle_keeps_visible_exchanges`, `responses_output_handles_distinguish_progress`, `gemini_allowlist_does_not_hide_past_calls` | Only visible turns count. Distinct image handles indicate progress. Unlike legacy `afterParse`, the guard also checks past Gemini calls when an `ANY` allowlist leaves no callable function. Translation still rejects these inputs |
| ToolLoopShortOrOffGoesOn, ToolLoopLetsProgressBy | `progress_followup_off_and_short_pass` | Seven turns, disabled guard, new user instructions and changing results pass |
| ToolLoopSums | `changed_call_result_error_or_user_words_break_the_run`, `parallel_calls_pair_by_id_not_order`, `after_eight_whole_and_streaming` | Compare paired calls and results structurally, including failures, with run noise removed |
| TailOfAsListed, TailOfListsNoItems, TailOfReadsInPlace | `bounded_raw_tail_preserves_envelope` | Check exact output, borrowing and retained capacity. The visitor keeps 64 slices. These checks do not measure allocator traffic |

The differential probe uses the same wire bodies, classification inputs and simulated time points for both versions. It compares loop lengths, both decoded JSON prompts, intent and effort parsing, elapsed unknown time, visibility and HTTP timeout status. The wait reference uses the legacy clock and body predicates with the original timer thresholds. It does not exercise HTTP timers.
