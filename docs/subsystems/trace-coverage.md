# Trace, waits, classification and repeated tool calls

These gateway helpers have no HTTP entry point yet. The table maps 0.1.17 test names (without the `Test` prefix) to unit tests in `tests/unit-rust/tests/`. A unit test covers the decision or data it names. The final column identifies the remaining integration work.

## State and ownership

- One `Trace` per listener. Admission assigns an ID. `Request` owns the live entry until `finish` or drop. Live counts are bounded by admission concurrency, independent of history eviction. Record a lane from its opaque account key and model, end the previous attempt before switching, and keep the guard through streaming. `Trace::new` retains 60 rows, up to 120 while live, with an 8 MiB record budget. On every change, evict completed rows first. The byte estimate counts owned capacities and excludes the live counters and container bookkeeping.
- Pass `Reader` an origin assessed by the outer access guard. Only an unrestricted direct local reader can inspect the full trace and active calls. `latest` is a narrower session view. A shared connection requires an authenticated identity and prior sharing authorization. Restricted readers see only rows from their own key. Never supply raw headers, prompt text, tool arguments or upstream error messages as labels. Session and key comparisons use internal digests. Lane IDs are digests. Folders retain at most two components.
- `Waiting` belongs to one request and holds only counters. Supply elapsed time, record body and queue transitions, and rearm from `check().next` on transitions and wakeups. Call `show` on the guard when requested. `routed` replaces its placeholder. `stop` disarms the watch. A timeout is returned once. The caller must claim the response before writing it.
- One `Classifier` per listener. Set `Question.scope` to the opaque authorization scope. The digest also includes model, ordered case-folded kinds, previous intent, effort and messages, effort flag and current text. Outstanding entries live until the leader returns or drops, bounded by concurrent requests. Completed answers expire logically after 10 minutes. Transport failures and full timeouts rest the model for 30 seconds. Each retained map has a 4096-entry limit with oldest-first replacement. Group issues are indexed by group and checked against the current classifier model. Success clears the corresponding issue. Invalid answers and exhausted shared waits do not rest a model.
- On a new turn, pass masked input and the session word filter to `context`, fill previous intent and effort, use `Question::for_group`, and copy the decision into `RuleRequest.intent` before `decide_rule`. The supplied callback owns transport, account restrictions, protocol adaptation and one request-wide `Budget`. Use `ROUTER_AGENT` on internal calls. Check `tool_loop::detect` before contacting a vendor. `Loop::answer` uses the reply codec, and only the client should see `called`.

## Trace and active calls (`trace.rs`)

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| TraceTellsTheRoute, SessionRoute | `session_follows_handoff_and_completion`, `owner_only_and_scoped_session` | 5d-5 supplies attempts, 7-5 exposes queries and parses headers |
| TraceOrderIsAList | `placeholder_yields_to_route` | Empty order serializes as an array |
| RetryAfterRests | `session_follows_handoff_and_completion` records a rested 429 | 5c and 5d-5 select cooldowns and make the next attempt |
| TraceCarriesSmartSortKeys, TraceTellsTheCount | `folder_and_order_metadata` | 5b supplies the seat and quota values |
| ShortFolder, RouteKeepsItsFolderShort | `folder_and_order_metadata` | Folder inheritance stays within caller, agent and session |
| GatewayTraceIsLoopbackOnly, OwnerReadOnLoopbackAlone | `owner_only_and_scoped_session` | 7-5 supplies origin, including proxy detection |
| TraceWaitHearsABurstOnce | `coalesces_updates_without_missing_wake` | Poll coalesces for 250 ms |
| TraceKeepsInflight | `trim_done_before_live_and_bound_growth` | Live lane ownership survives eviction |
| Busy, CodexBusy, ConcurrencyTellsTheWholeGateway, ConcurrencyListsEachRequest | `drop_error_and_panic_release_once`, `session_follows_handoff_and_completion` | 5d-5 retains the guard through delivery, 7-5 serves the read API |
| BusyModelGoesBehind, BusyModelNotKeptAtNewTurn, BusyModelListedAsAnotherID, BusyAccountGoesBehind | `session_follows_handoff_and_completion` checks lane handoff | 5b and 5d-5 order the available lanes and identify account aliases |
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
| UnroutedShownGivesWayToItsRoute, UnroutedQuickRequestLeavesNoTrace, UnroutedShownAsItsCaller, UnroutedCodexPathShowsItsModel | `placeholder_yields_to_route` | 5d-5 and 3c-4 supply normalized caller and model |
| UnroutedTimersLetGoOfRequest, UnroutedContextLetsGoOfRequest | `show_then_claim_once`, `drop_error_and_panic_release_once` | No request pointers in `Waiting`. Recheck actual timer and body lifetimes in 5d-5 |
| UnroutedMsgSaysTheMaskingModel, UnroutedMsgNamesTheModelOnlyWhenItIsOn | Deferred | Masking provider messages require the privacy integration |

## Intent (`classify.rs`)

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| IntentRoutesATurn, IntentChoosesAmongRules, IntentNotAskedWhenItCantMatter | `rules_receive_intent_only_when_it_matters` | Also checks recursion. 5d-5 supplies turn and group context |
| ConcurrentClassificationSharesAnswer, ConcurrentClassificationSharesFailure | `concurrent_answers_and_failures_are_shared` | One callback per outstanding question |
| ConcurrentClassificationDistinctKeys | `distinct_questions_can_start_while_the_first_is_pending` | Unrelated calls may proceed |
| ConcurrentClassificationPanicReleasesWaiters | `cancellation_and_panic_release_waiters` | Includes cancellation and immediate retry |
| IntentAnswerKept, ClassifyKeepsAnAnswerPerTurnBefore | `cache_key_and_expiry` | Also isolates access scopes |
| ClassifierFailureIsKept, ClassifierFailureIsTheGroupsOwn, IntentClassifierFails, IntentClassifierFailsKeepsThePreviousIntent, IntentOddAnswerDoesNotRest | `model_rest_group_failure_and_previous_fallback` | Only safe failure categories are retained |
| ClassifierTimeoutSetting, NestedGroupsShareTheClassifierWait, DecisionKeyCutShortIsNotRested | `nested_wait_has_one_deadline`, `model_rest_group_failure_and_previous_fallback` | 5d-5 supplies the configured duration and shares it across groups |
| TurnBeforeEachProtocol, TurnBeforeCuts, UserText | `prior_text_only_across_protocols`, `unicode_cut_and_prompt_and_numbers`, `excludes_injected_turns_and_non_text_parts` | Scalar limits apply after filtering |
| UserTextSkipsWhatTheAgentPutIn, LastUserTextSkipsWhatTheAgentPutIn, IntentHoldsPastWhatTheAgentPutIn, IntentSkipsWhatTheCodexAppPutIn | `excludes_injected_turns_and_non_text_parts` | 5d-5 must pass the existing session filter and apply turn affinity |
| ChatClassifierIsToldWhatCameBefore, ChatClassifierPicksTheEffort, IntentClassifierEffort | `unicode_cut_and_prompt_and_numbers` | 5d-5 issues the selected prompts and applies effort |
| IntentClassifierGroup, ClassifierModelHeldToTheKeysAccount | `cache_key_and_expiry` covers scope separation | 5d-5 must enforce account restrictions and route the injected call |
| ClassifierAsksThinkingOff, ClassifierThinkingAsEachVendorTakes, VisionEffortUnchangedByClassifier | `unicode_cut_and_prompt_and_numbers` covers optional reasoning | 3b and 5d-6 adapt vendor fields and retry explicit refusals |
| JevIsToldWhatCameBefore, JevSeesTheTurnBefore, JevIsToldTheTurnMaskedWhenTheGroupGoesUnmasked | `prior_text_only_across_protocols` covers prior extraction | Provider-specific classifier and masking integration supply the callback and its masked input |

## Repeated tools (`tool_loop.rs`)

| Old test | Unit test | Integration boundary |
| --- | --- | --- |
| ToolLoopIsStoppedOnEveryProtocol, ToolLoopStoppedOnCodexsOwnSignIn | `after_eight_whole_and_streaming` | Four protocols, eight completed exchanges. 5d-5 and 3c-4 must return locally before dispatch and record the rejection |
| ToolLoopShortOrOffGoesOn, ToolLoopLetsProgressBy | `progress_followup_off_and_short_pass` | Seven turns, disabled guard, new user instructions and changing results pass |
| ToolLoopSums | `changed_call_result_error_or_user_words_break_the_run`, `parallel_calls_pair_by_id_not_order`, `after_eight_whole_and_streaming` | Compare paired calls and results structurally, including failures, with run noise removed |
| TailOfAsListed, TailOfListsNoItems, TailOfReadsInPlace | `bounded_raw_tail_preserves_envelope` | Check exact output, borrowing and retained capacity. The visitor keeps 64 slices. These checks do not measure allocator traffic |

The differential probe uses the same wire bodies, classification inputs and simulated time points for both versions. It compares loop lengths, both decoded JSON prompts, intent and effort parsing, elapsed unknown time, visibility and HTTP timeout status. The wait reference uses the legacy clock and body predicates with the original timer thresholds. It does not exercise HTTP timers.
