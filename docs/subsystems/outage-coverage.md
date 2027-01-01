# Outage and allowance coverage

Reference `53919f2f82` (0.1.17), paths relative to `internal/`. The index names the Rust test for the pure rule or state transition. A mixed gateway test also exercises delivery, account selection or retries in 5d. For provider tests, compare the reading, refresh and card assertions in [quota coverage](quotas-coverage.md). Partial matches identify checks still needed before subscription acceptance. The source scan includes adjacent tests that mention the same terms.

## Calling the core

Supply a stable key ID, the resolved vendor (including the vendor behind a relay), the account agent and the actual upstream model in `Target`. Set `Options::antigravity_turn` only when the request adapter recognizes the relevant system prompt. Pass the original response to `classify` or preserve the marked status, pool and retry facts before translation. Input consists of a whole body or received SSE events. The caller keeps partial frames. A normal body returns `None`. Check `empty_reply` separately when the request permits empty turns.

For a live stream call `Fault::event` with the prior output flag from the delivery loop. Use `Fault::response_output` for Responses and `Fault::chat_output` for Chat. Tool and search progress, audio and refusals count as output. Empty deltas, missing text and thinking alone leave the flag unchanged. Chat `content: false` counts just as it does in a whole message. A whole turn with reasoning can still pass the separate `empty_reply` check. For a buffered SSE body `fault` and `classify` carry that state across records themselves. Visible text or a tool call protects a partial answer from a late `finish_reason: "error"` or an empty completion summary. Explicit errors and safety refusals still count. A late `content_filter` describes how that reply ended. Once output has been released, never replay the request or start a second answer based on this decision. Before release, 5d applies its refusal and retry policy.

Text matching scans the first 32 KiB of the error body or event, because the patterns are slow on a long body. JSON is parsed whole, so an error code or message behind a long echo of the request still counts. The caller bounds what it holds. Within that limit a body with `\u` escapes also contributes its decoded strings. When they do not fit, the error message goes first. Pass original bytes to retain escaped stream status hints. Markers `X-Magpie-Refused` and `X-Magpie-Zdr-Refused` carry `1` across an adapter. Preserve the explanation separately. Only Google HTTPS verification links are retained in `Rest.link`, including their query string. Keep links out of logs. `Decision.plain` is an opaque comparison value for one request. Ordinary 403 responses compare by status. For 5xx errors the value includes a digest of up to 512 normalized bytes before redaction.

A decision carries a rest only when it says something about the account or the model. A lost sign-in (`Reason::Auth`) has no rest and no moment to wait for, so skip the account until it signs in again. A failure that is not `retryable` never has a rest either. An empty reply, a reply ended by `finish_reason: "error"`, an uncounted empty `response.completed` and a Codex connection reset are `Transient`: ask the next member and leave the account alone.

A policy error inside HTTP 200 has status 400, `Reason::Refused`, `FailureClass::Request` and no rest in all three forms. This intentionally differs from 0.1.17 `errorReply`, which could infer 502 for whole JSON without a named status. A successful message quoting the same words remains an answer.

## Wiring the store in 5d-5

1. Before accepting requests, load `RestTable` with known key IDs and `Served` with the same directory and time. Invalid JSON alone schedules no write. Propagate a load error, including `InvalidData` for more than 4,096 eligible durable records. Starting with a partial table could overwrite valid history.
2. In the Tokio runtime create one `OutageStore::new(dir, rests, served, clock)` for the listener. Share it across requests and provider reloads. Only one owner writes `rests.json` per directory. Separate processes that share `served.json` must all use `served.lock`. The writer holds `fs_store::FileLock` from the read through atomic replacement, merging by latest timestamp. Filesystems without lock support provide process-local exclusion only.
3. Call `with` for synchronous table operations. Use a fresh time and preloaded allowances. A decision is a proposal. Record its rest once. On success call `RestTable::success` and `Served::note`. Use `renewed` with the restart flag for explicit reset events and without it for an ordinary new reading. Claim probes with `due` and return the original deadline to `probed`. Keep network requests and file access outside `with`.
4. The writer takes a snapshot under the lock, releases it and waits for replacement before taking another snapshot. Credit ladders and Google suspensions trigger an immediate write. Last success times by stable ID batch for two seconds and expire after 30 days. Failed writes schedule another attempt after two seconds without a request. `next_write` reports pending deadlines and excludes in-flight writes.
5. Stop admission, drain requests and probe updates, then await `shutdown()` once before dropping the runtime. This waits for any active write and flushes pending changes even before their deadline. Report a final IO error to the caller. The writer exits after this attempt.

## Capacity and regression tests

`RestTable` has 4,096 ordinary rest slots and 1,024 separate `Unserved` slots for client-supplied model names. Each pool has a matching limit for failure counts. Each expiry index has one record per rest. Slow starts, overloads, recent answers, lifts, successful probes and probe misses each have at most 4,096 keys. `size()` counts at most 34,816 logical entries across these maps. The limits count keys. The byte size depends on the input.

On mutation, release expired rests when they no longer affect a decision. Rate history affects the next 30 minutes. Credit and quota history stays through day 35 after expiry. Failure counts outlive short rests, with 35 days of history for backoff and 30 minutes for slow starts and overloads. Read-only classification checks those deadlines even before the next sweep. Recent provider answers expire at five minutes and successful key probes at 30 minutes. A probe followed by another outage suppresses further probes through day 35 after the miss, unless a successful request clears it first. The next mutation reclaims expired slots before insertion. `slow_start` returns its current proposal even if a longer rest stays in the table. In that case 0.1.17 `restSlow` returned the older rest. If every slot in a pool is needed, preserve existing keys and decline new entries in that pool. The current decision still reaches the caller, but a later request may retry an unrecorded key or start a fresh ladder. Removing transient entries alone never schedules a durable write.

| Case | Rust tests |
|---|---|
| In-flight changes, shutdown, lock contention and retry without traffic | `persistence::{files_written_after_the_lock,shared_file_busy,retry_without_a_new_change,served_has_its_own_timer,shutdown_forces_retry_before_deadline}`, `state::served_batches` |
| Model floods, retained rungs, expiry, full pools and untouched missing or malformed files | `pressure::{short_rest_survives,backoff_survives,durable_rung_survives,at_capacity_only_expired_slots_are_reused,unknown_names_have_their_own_slots,full_failure_map_leaves_the_unknown_pool_available,retained_credit_expires_after_the_last_day,oversize_file_is_not_partially_loaded,transient_pressure_never_writes}` |
| Counter expiry, error kind changes and replacement of an indexed rest | `pressure::{expired_slow_starts_free_slots_immediately,staggered_runs_expire_at_their_own_deadlines,rate_history_survives_an_unrelated_sweep,counters_follow_the_same_model_across_error_kinds,stale_expiry_cannot_remove_a_replacement}` |
| Read before sweep, exact deadlines, probe slot reuse and slow-start decisions at capacity | `pressure::{ladders_expire_without_a_sweep,counts_expire_without_a_sweep,answers_free_their_slots_in_five_minutes,slow_start_returns_its_own_decision}`, `state::{expired_misses_do_not_block_a_new_probe,successful_probe_reuses_a_slot_as_it_expires}` |
| Equivalent Chat replies, thinking before completion and HTTP 200 refusals with and without a named status | `replies::{same_chat_as_a_whole_and_as_events,output_precedes_empty_summary,thinking_before_an_empty_completion,named_refusals_agree,policy_errors_agree_without_a_named_status,nim_string_error_uses_the_envelope}` |
| Responses output, empty deltas followed by text and Chat boolean content across whole JSON, buffered and live SSE | `hold::thinking::{visible_responses_events,empty_responses_events,false_chat_content_is_output}` |
| API paths, document URLs and adjacent text, escaped quotes, Basic credentials and symbolic passwords | `redaction::{review_examples,escaped_credentials_in_unknown_fields,basic_and_labelled_passwords}` |
| Long URL and slash-delimited keys, drive and UNC paths, adjacent API routes, literal escapes, status words and quoted Bearer values | `redaction::review_examples` (including `redaction/boundaries.rs`) |
| Comma-separated diagnostic assignments preserve subsequent fields through the display limit | `redaction::dense_assignments_keep_the_next_field` |
| Overlapping secrets, slash-separated Base64, readable prose and refusal fields before classification | `redaction::{generated_secrets_and_prose,ordinary_words_stay,refusal_fields_are_safe_before_classification}` |

Each detector scans the original error text. Overlapping and adjacent spans share one mask. Empty spans leave the text intact. A readable API route or URL can still contain a long key. An adjacent local path gets its own check. Drive letters must not follow an ASCII letter. Quoted Windows paths can include spaces. In a list of `/key=value,` fields the first comma ends each value.

After `is`, common status words stay visible. Explicit assignments can still hide ordinary words or punctuation up to the next quote or space. Short unlabelled passwords, credentials indistinguishable from status words or API paths, and secrets containing whitespace outside quotes can escape detection.

## Functions

| Go file | Functions | Rust test or owner |
|---|---|---|
| `gateway/routing.go` | `now`, `creditsLast` | 5b (strategy, queues and ranking) |
| `gateway/routing.go` | `served`, `servedCandidate`, `clearRest`, `asksAt`, `renewed`, `restarted`, `liftRests`, `narrowWhenRead`, `RestOf`, `Unrest`, `UnrestAll`, `verifyHeld`, `restrictedHeld` | rest_lifecycle, state::held_and_lifted |
| `gateway/routing.go` | `plainForbidden`, `plainUnavailable`, `overloadedSaid`, `refusalWords` | retry_facts, blame::comparable_outages |
| `gateway/routing.go` | `answeredLately`, `unforbid`, `restSlow` | failure_runs, state::slow_starts_climb, state::undone_failures_leave_nothing |
| `gateway/routing.go` | `forbiddenAlike` | 5d (route selection, retries and stream delivery) |
| `gateway/routing.go` | `creditBackoff`, `restAfter`, `restAfterMarked`, `full`, `onCredits`, `creditsAgain`, `spendsCredits` | quota_and_credit, edges::local_policy_limits |
| `gateway/routing.go` | `wordsOf`, `carriedStatus`, `failedNamed` | carried_errors, replies::escaped_words_reach_every_rule, replies::long_escaped_bodies, replies::named_status_on_a_stream |
| `gateway/routing.go` | `failure`, `minuteLimit` | request_or_model |
| `gateway/routing.go` | `dashScopeRate`, `failureOf`, `grokBalanceOut`, `copilotAccount`, `copilotQuotaOut`, `copilotBackoff`, `restrictedSaid`, `restrictedRefused`, `claudeAccountOff`, `googleSuspended`, `googleSignIn`, `isWorkBuddy`, `openRouterSharedPool` | vendor_scope, model_scope, edges::vendor_boundaries |
| `gateway/routing.go` | `init`, `allowance` | Partial. `f1b_renewal_live_notices_a_new_cycle_and_respects_routing_share` and `f1b_key_allowance_cold_route_does_not_wait_and_ranks_by_real_windows` cover key renewal and ranking. Pending gateway verification that account and key renewal and restart notices clear the correct rests and that late pool readings narrow only the original hold. |
| `gateway/routing.go` | `resetsIn`, `resetsAt`, `heldClock`, `heldClockIn`, `resetsZhipu`, `resetsAfter`, `soonWritten`, `backIn`, `backSoon`, `clineModelLimited`, `clineBackIn`, `spanWritten`, `longestSaid`, `resetsWritten` | written_resets |
| `gateway/claude_room.go` | `claudeNoRoom` | `blame::a_full_claude_process_pool_rests_nobody` checks the exact, case-sensitive 503 marker on both direct and relayed errors. The local process limit causes no rest or same-account retry. |
| `gateway/routing.go` | `restError` | safe_explanations, redaction::cut_inside_a_secret, redaction::review_examples |
| `gateway/routing.go` | `vendorOverloaded`, `demandRefused`, `demanded`, `restFail`, `restOverload`, `overloadRest`, `forgetOverload`, `overloadRested`, `backingOff`, `freeRateAlone`, `rateRest` | rate_and_overload, state::held_and_lifted |
| `gateway/routing.go` | `modelCooledDown`, `modelLimited`, `antigravityPoolSpent`, `modelLimitedBy`, `claudeModelRate`, `modelNamed`, `claudeFamilyLimit`, `namesModel`, `remoteModelRest` | model_scope, edges::adapter_facts, blame::overlapping_model_names |
| `gateway/routing.go` | `vendorSaidWhen`, `keepRetry`, `keepRetryOut`, `resetsNoted`, `retryAfter` | retry_headers, rejected_window_survives_translation |
| `gateway/fallback.go` | `overloadedFailure`, `vendorTimed`, `quotaStatus` | rate_and_overload |
| `gateway/fallback.go` | `liftedLocked`, `liftedRests`, `resting`, `restOf` | rest_lifecycle, state::held_and_lifted |
| `gateway/fallback.go` | `quotaSaid`, `modelRefused`, `codeAssistModelMissing`, `modelRetired`, `promptRefused`, `shapeRefused`, `pluginShapeRefused`, `regionRefused`, `regionNote`, `protectionRefused`, `zdrRefused`, `tooLongUnsaid` | request_or_model, edges::local_policy_limits |
| `gateway/fallback.go` | `notePluginShape`, `windowOf`, `windowIn` | 5d (route selection, retries and stream delivery) |
| `gateway/fallback.go` | `explained` | safe_explanations |
| `gateway/fallback.go` | `retryable`, `lateRests`, `bodyArrivalTimeout`, `passing`, `walled` | retry_facts, blame::unretried_failures_rest_nobody |
| `gateway/fallback.go` | `outputEmpty`, `refusedNote`, `refusedDetail`, `said`, `policyRefusal`, `nimScreened`, `refusedReply`, `readWhole`, `geminiPartSays` | policy_events, carried_errors, replies::whole_reply_ended_by_error, replies::counted_empty_replies |
| `gateway/fallback.go` | `replyEvent` | `Fault::response_output`, `hold::thinking::{visible_responses_events,empty_responses_events}` for prior output. Delivery remains in 5d. |
| `gateway/fallback.go` | `thought`, `anthropicDeltaThinks`, `anthropicDeltaSays`, `errorCode`, `filterRefused`, `refusedCode` | 5d (hold and release events or synthesize a client response) |
| `gateway/fallback.go` | `streamEvent`, `errorReply`, `namedStatus`, `namedEventStatus`, `namedStatusOf`, `textStatus`, `magpieSaid`, `streamStatus` | carried_errors, replies::escaped_stream_errors, replies::malformed_stream_errors |
| `provider/routing.go` | `Unwaited`, `Allowances` | Partial. `direct_key_turn_skips_idle_and_in_flight_codex_usage` and `f1b_key_allowance_cold_route_does_not_wait_and_ranks_by_real_windows` cover nonblocking dispatch. Pending account cache verification of the bounded first wait, last per-account fallback, stale reads and nested unwaited release. |
| `provider/routing.go` | `OnCredits`, `Left`, `Lapse`, `Pooled`, `restartedBy`, `routedAllowance`, `allowanceOf` | pools_and_balances |
| `provider/routing.go` | `WeekUsedUp`, `applies`, `For`, `Fullest`, `Count`, `Renewal`, `renewing`, `Unreached`, `Full` | window_math |
| `provider/routing.go` | `Restarts`, `heldUp`, `restarted`, `Pace` | pace_and_restart |
| `gateway/rest_store.go` | `restsPath`, `ladderRest`, `disabledKept`, `keptRest`, `saveRests`, `loadRests`, `restKeysStored` | durable_rests, persistence::files_written_after_the_lock |
| `gateway/rest_probe.go` | `probeable`, `probeBefore`, `probeMissed`, `probeAnswered`, `probeLater`, `probeDue`, `restingAt`, `probed` | probe_timing, state::failed_probe_steps, state::only_an_outage_spends_the_probe |
| `gateway/rest_probe.go` | `keepProbingRests` | 7 (outer guards and service wiring) |
| `gateway/retry_after_cap.go` | `retryCapped` | 5d (route selection, retries and stream delivery) |
| `gateway/retry_after_cap.go` | `WriteHeader`, `Write`, `endFar`, `Flush`, `Unwrap` | 5d (HTTP writer) |
| `gateway/retry_after_cap.go` | `capRetryAfter` | state::retry_after_caps |
| `gateway/limit.go` | `tokenFloor`, `withTokenFloor` | token_floor |
| `provider/served.go` | `OnServedMoved`, `servedMoved`, `servedOf`, `ours`, `servedPath`, `ServedID`, `writeBehind`, `NoteServed`, `FlushServed`, `flushServed`, `LastServed`, `readServed` | served_history, state::served_batches |
| `provider/served.go` | `withServed`, `at`, `cardsServed` | `served_normalizes_subscriptions_and_expires_after_thirty_days`, `legacy_blank_name_uses_the_single_matching_subscription` and `identical_key_labels_keep_distinct_times_and_require_both_grants` check normalized identities and key scope. `f1b_peer_refresh_and_history_are_available_only_to_trusted_local_control` checks peer exclusion. T3 owns tray and Usage display. |

## Tests

Each row lists the matched Go test functions without the `Test` prefix. Rust tests live in `tests/unit-rust/tests/allowance.rs`, `outage.rs` and `outage/{blame,cases,edges,persistence,pressure,redaction,relay,replies,state}.rs`. A test name identifies a representative assertion for that rule. The route runner in 5d owns request fingerprinting, hold decisions and protocol-specific delivery. Account adapters read the windows and populate the cards. The quota tests under `assembly/own` check this path through the gateway.

| Go test file | Cases | Rule or owner |
|---|---|---|
| `gateway/account_cap_test.go` | AccountCapMovesOn, AccountCapEveryAccount, AccountCapSpendsNoCodexReset | 5b (strategy, queues and ranking) |
| `gateway/account_proxy_test.go` | KeyProxy | 5d (route selection, retries and stream delivery) |
| `gateway/account_skip_test.go` | OnAccountSkipMovesToNextAccount, OnAccountSkipEveryAccount | 5d (route selection, retries and stream delivery) |
| `gateway/accounts_at_once_test.go` | AtOnceKeepsFirstInUserOrder, AtOnceFullLaneWaitsForTheKept, AtOnceReserveTakesOverAndGivesBack | 5b (strategy, queues and ranking) |
| `gateway/affinity_fallback_test.go` | FallbackGivesTheConversationBackOnceTheMainIsReady, GroupMemberGivesTheConversationBackOnceTheOneAheadIsBack | 5d (route selection, retries and stream delivery) |
| `gateway/affinity_kept_again_test.go` | KeptConversationAskedAgainBeforeItMoves | 5d (route selection, retries and stream delivery) |
| `gateway/affinity_restart_test.go` | AffinitySurvivesRestart | 5d (route selection, retries and stream delivery) |
| `gateway/agy_cli_suspended_test.go` | AgyCLISuspendedAskedOnce | vendor_scope |
| `gateway/agy_quota_test.go` | AgyCLIQuotaNoticeRestsUntilItsResetAndFallsOver, AgyCLIQuotaNoticeMidReplyStillRests, AgyQuotaNoticeResetIsRead, AgyCLIQuotaRestsTheModelNotTheAccount, AgyCLIQuotaLeavesTheOtherPoolAsked, AgyThirdPartyQuotaRestsTheModelUntilItsReset, AgyThirdPartyQuotaThroughThePlugin, AgyTUIQuotaRestsTheModelNotTheAccount, AgyTUIQuotaThroughThePlugin | model_scope, relay::relay_quota |
| `gateway/allowance_stale_test.go` | RefusedMidReadRestsByWindow | rest_lifecycle |
| `gateway/antigravity_acp_mode_test.go` | AntigravityACPModeRoutesViaPluginAndMixesCleanly | 5d (route selection, retries and stream delivery) |
| `gateway/antigravity_array_items_test.go` | GroupFailsOverGoogleSchema400 | request_or_model |
| `gateway/antigravity_codex_test.go` | AntigravityTurnsCodexsGPT5ThreadAwayOnce | 5d (route selection, retries and stream delivery) |
| `gateway/antigravity_draw_test.go` | AntigravityDrawingQuotaRestsTheImageModel | model_scope |
| `gateway/antigravity_rest_test.go` | AntigravityTurnedAwayRestsNobody, AntigravityTurnedAwayIsForeseen, AntigravityQuotaStillRests, AntigravityTurnedAwayIsOnlyTheRefusal, AntigravityTurnedAwayLeavesItsMatesForLast, AntigravityTurnedAwaySaidInsideTheReply, AntigravityTurnedAwayLastIsNoQuota, AntigravityTurnedAwayInsideTheReplyLast, AntigravityTurnedAwayThenAQuota, AntigravityQuotaOnAClaudeCodeTurnStaysQuota, AntigravityTurnedAwayHintIsTheRoutingPages, AntigravityQuotaRestsUntilItsReset | request_or_model, edges::adapter_facts |
| `gateway/antigravity_suspended_test.go` | AntigravitySuspendedRestsAsDisabled, AntigravitySuspendedAloneRestsAndHolds, AntigravitySuspendedIsGooglesAlone | vendor_scope |
| `gateway/antigravity_suspended_test.go` | AntigravityDisabledOutlivesRestart | durable_rests |
| `gateway/antigravity_unlisted_test.go` | UnlistedAccountAskedAfterModelRefused, UnlistedAccountNotAskedForOtherRefusals | 5d (route selection, retries and stream delivery) |
| `gateway/auththrottle_test.go` | AuthThrottleBurstThenRefills, AuthThrottleSparesValidAndLocal | 7 (outer guards and service wiring) |
| `gateway/backoff_one_request_test.go` | OneRequestDoesNotClimbTheBackoff | relay::model_ladder |
| `gateway/bare_test.go` | BareIDIsTheGroups | 5d (route selection, retries and stream delivery) |
| `gateway/body_arrival_group_test.go` | GroupFailsOverPersistentBodyArrivalTimeoutWithoutResting | retry_facts, edges::local_policy_limits |
| `gateway/body_arrival_timeout_test.go` | BodyArrivalTimeoutPassing | retry_facts, edges::local_policy_limits |
| `gateway/body_text_test.go` | BadTextReachesVendorsAsReplacement | 5d (route selection, retries and stream delivery) |
| `gateway/budget_plugin_test.go` | KeyLimitsOnAndOff | 7 (outer guards and service wiring) |
| `gateway/busy_load_test.go` | BusyModelGoesBehind | 5b (strategy, queues and ranking) |
| `gateway/caller_usage_test.go` | CallerIdentitySurvivesStreamingFailover | 6a/6b (ledger, client reporting) |
| `gateway/canceled_usage_test.go` | CanceledRouteUsageKeepsAttemptedModel | 6a/6b (ledger, client reporting) |
| `gateway/cap_pool_test.go` | CarefulEveryAccountUnread, CapStopSkipsTheFallbacks | 5b (strategy, queues and ranking) |
| `gateway/carried_error_test.go` | CarriedErrorFailsAsItsStatus, CarriedMinuteLimitRestsAMinute, ErrorReply, SnifferBooksA200Error, CarriedErrorBodyRetriedAsRate, CarriedErrorBodyRetriedAsRateOnResponses, CarriedStreamErrorRestsAsRate, CarriedStreamErrorTranslatedAsRate | carried_errors |
| `gateway/chatgpt_credit_rest_test.go` | ChatGPTOutOfCreditsRestsLong | edges::vendor_boundaries |
| `gateway/claude_account_off_test.go` | ClaudeAccountOffMovesToNextAccount, ClaudeOrgDisabledGroupMovesOn, ClaudeAccountOffScoped | vendor_scope, relay::organization_retry |
| `gateway/claude_auth_test.go` | ClaudeAuthFailureFallsBackWithoutRetryingTheLogin, ClaudeCodeNotLoggedInIsNotAskedAgain, ClaudeCodeTemporaryAuthErrorIsAskedAgain, SignInWordsFromAnotherVendorRest | edges::vendor_boundaries, blame::lost_sign_in |
| `gateway/claude_cache_account_test.go` | ClaudeConversationKeepsItsAccountsCache | 5d (route selection, retries and stream delivery) |
| `gateway/claude_codex_fallback_test.go` | ClaudeAccountsSpentFallBackToCodex | 5d (route selection, retries and stream delivery) |
| `gateway/claude_made_first_test.go` | ClaudeMadeFirstSpentGoesToTheOther | 5d (route selection, retries and stream delivery) |
| `gateway/claude_model_access_test.go` | AnthropicModelNoAccessIsTheModels | cases::refusal_words |
| `gateway/claude_model_limit_rest_test.go` | ClaudeNamedModelLimitRestsThatModelOnly | edges::vendor_boundaries |
| `gateway/claude_model_rate_rest_test.go` | ClaudeModelRateRestsThatModelOnly | model_scope |
| `gateway/claude_ratelimit_headers_test.go` | ClaudeSubscriptionReplySaysTheAllowance, ClaudeAllowanceHeadersThroughTheGateway | Partial. `reply_limits_follow_the_verified_isolated_credential_refresh` covers reply sample ownership. `rejected_window_survives_translation` covers rejected reset headers. Pending streamed and whole Claude bridge responses with fresh and cached five-hour and weekly utilization and reset headers, isolated by account and agent. |
| `gateway/claude_room_test.go` | ClaudeRoomFullIs503, ClaudeNoRoomPassesOnAndRestsNobody | `blame::a_full_claude_process_pool_rests_nobody` covers classification. Skipping other Claude accounts belongs to 5d-5. Process admission, eviction and memory limits belong to the Claude bridge. |
| `gateway/claude_renewed_test.go` | ClaudeAccountBackOnceItsWindowRenews | rest_lifecycle |
| `gateway/claude_signin_test.go` | ClaudeSignInNotToldItsSignInFailed | 5d (route selection, retries and stream delivery) |
| `gateway/claude_subscription_test.go` | ClaudeLimits | Partial. `duplicate_and_late_windows_do_not_replace_the_owned_reading` and `native_interactive_stores_its_limit_sample_before_returning_the_error` cover sample ordering and refusal storage. Pending decoder cases for unified windows, a top-level single window, rejection counting as full and an event with no reading. |
| `gateway/cline_free_limit_test.go` | ClineFreeLimitRestsTheModel | model_scope |
| `gateway/codearts_overflow_test.go` | CodeArtsPromptLengthIsAnOverflow | relay::overflow_phrases |
| `gateway/codeassist_missing_test.go` | CodeAssistMissingModelRestsTheModel | edges::vendor_boundaries |
| `gateway/codeassist_names_test.go` | EmptyReplyAskedAgainOnce | blame::replies_with_nothing_in_them |
| `gateway/codex_accounts_test.go` | CodexOwnModelMovesToNextAccount, CodexOwnModelOneAccountRelayed, CodexPausedOwnAccountPassedOver, CodexPoolForwardsCodexHeaders | 5d (route selection, retries and stream delivery) |
| `gateway/codex_accounts_test.go` | ResetsIn | written_resets |
| `gateway/codex_app_out_test.go` | CodexUsedUpRelayedAsksAtOnce | 5d (route selection, retries and stream delivery) |
| `gateway/codex_autoreset_held_test.go` | CodexAutoResetAccountWithNoResetHeld | 5d (route selection, retries and stream delivery) |
| `gateway/codex_autoreset_test.go` | CodexAutoResetNot | 5d (route selection, retries and stream delivery) |
| `gateway/codex_compact_whole_test.go` | CodexCompactCutSummaryFailsOver | 5d (route selection, retries and stream delivery) |
| `gateway/codex_credits_test.go` | CodexNoCreditsEveryAccount, CodexNoCreditsSpendsAReset, CodexNoCreditsResetAfterTheLastRefusal, CodexCreditsAskedAgainAtTheEdge, CodexCreditsNoLongRest | quota_and_credit |
| `gateway/codex_limits_test.go` | CodexReplyHoldsTheCap, CodexLimitsHeard | `capped_seat_usage_get_recovers_once_and_changes_the_next_route` checks next-turn rerouting without another usage GET. `limits_heard` checks event and header extraction, foreign meter exclusion and fragmented duplicate observations. |
| `gateway/codex_native_pool_test.go` | CodexNativeCompactionPoolFailover | 5d (route selection, retries and stream delivery) |
| `gateway/codex_pool_models_test.go` | CodexProviderListsEveryAccountsModels | 5d (route selection, retries and stream delivery) |
| `gateway/codex_quota_group_test.go` | CodexSpentMovesToGrokWithSealedReasoning, CodexSpentGrokFailingIsTold | 5d (route selection, retries and stream delivery) |
| `gateway/codex_refresh_401_test.go` | CodexExpired401RefreshesLogin, CodexOther401DoesntRefresh | 5d (route selection, retries and stream delivery) |
| `gateway/codex_search_test.go` | CodexWebRunSearchesOnChatGPTAccount | 5d (route selection, retries and stream delivery) |
| `gateway/codex_socket_test.go` | CodexSocketErrorIsItsStatus | 5d (route selection, retries and stream delivery) |
| `gateway/codex_timed_off_test.go` | CodexTimedStopComesBack | 5d (route selection, retries and stream delivery) |
| `gateway/codex_workspaces_test.go` | CodexTeamSeatsOfOneEmailWeighedApart | 5d (route selection, retries and stream delivery) |
| `gateway/concurrency_account_test.go` | AccountLimitSharedAcrossGroups, QueueFullAndWaitedOut | 5b (strategy, queues and ranking) |
| `gateway/context_full_test.go` | ContextWindowFullIsAnOverflow | relay::overflow_phrases |
| `gateway/copilot_quota_402_test.go` | Copilot402IsHeldAsQuota, Copilot402HandshakeLeavesTheHost, Copilot402RetryAfterNamesTheTime, Copilot402Climbs, Other402sStayTheirOwn | vendor_scope, quota_and_credit |
| `gateway/count_tokens_test.go` | CountTokensUpstreamErrors, CountTokensKeyFailover, CountTokensTransportFailover | 5d (route selection, retries and stream delivery) |
| `gateway/credit_400_test.go` | CreditRefusalIsRetryableAtAnyStatus, Credit400MovesToTheNextAccount | cases::refusal_words |
| `gateway/credit_scope_test.go` | CreditsExhaustedIsOutOfCredit, OutOfCreditLeavesFreeModels | cases::refusal_words, cases::pools_and_free_models |
| `gateway/custom_tool_test.go` | CustomToolRefusalWordings | cases::refusal_words |
| `gateway/daily_reset_test.go` | QuotaRestsUntilTheTimeOfDaySet | written_resets |
| `gateway/drain_test.go` | DrainKeepsTheOneThatTookOver, DrainComesBackAfterARateLimit | 5b (strategy, queues and ranking) |
| `gateway/draw_test.go` | EditSendsTheImages, CodexDrawMovesToNextAccount, GrokVendorFailuresAreSaid | T4-5 (media and search tools) |
| `gateway/empty_end_test.go` | EmptyStopFailsOverToTheNextMember, EmptyWholeReplyFailsOverToTheNextMember, StreamEventEmptyEnd, ReadWholeEmpty | 5d (route selection, retries and stream delivery) |
| `gateway/factory_pool_rest_test.go` | FactoryStandardOutLeavesCore, PaymentRequiredReadByItsWords, ResetsInWords | cases::pools_and_free_models, cases::refusal_words |
| `gateway/fallback_plans_test.go` | SubscriptionAccountSkippedForModelItLacks | 5d (route selection, retries and stream delivery) |
| `gateway/fallback_test.go` | EscapedWordsReadByTheOtherDeciders, EscapedWordsReadByEveryDecider | replies::escaped_words_reach_every_rule |
| `gateway/fallback_test.go` | FallbackWhenOutOfQuota, FallbackRestsTheFailedProvider, LastFallbackErrorReachesTheAgent, SeveralKeysOnTakeOverFromEachOther, SubscriptionAccountsTakeOver, ClaudeAccountsTakeOver, KeysMadeForOneProtocol | request_or_model |
| `gateway/fallback_test.go` | ModelNotInPlanRestsTheModelNotTheKey | model_scope |
| `gateway/far_reset_test.go` | EveryAccountCappedEndsCodexTurn, FarResetEndsTheTurnInEveryProtocol, FarResetKeepsWhatItCantSayBetter, FarResetEndsCodexSocketTurn | 5d (route selection, retries and stream delivery) |
| `gateway/first_token_test.go` | GroupFirstTokenFailsOver, NestedGroupFirstToken | 5d (route selection, retries and stream delivery) |
| `gateway/foreign_carry_test.go` | ForeignCarriedReasoningAskedAgainWithout | 5d (route selection, retries and stream delivery) |
| `gateway/foreign_seal_test.go` | ForeignReasoningWords | 5d (route selection, retries and stream delivery) |
| `gateway/frequency_limit_test.go` | ShortResetIsARateLimit, ShortResetRestsWhatItSays, ReporterResetFitsTheDefaultPatience, SingleProviderWaitsOutAFrequencyLimit | written_resets |
| `gateway/gateway_test.go` | WrongEndpoint | cases::refusal_words |
| `gateway/gemini_empty_reply_test.go` | LateRestsEmptyReply, GeminiEmptyReplyGroupFailover | cases::notes_for_the_caller |
| `gateway/grok_balance_rest_test.go` | GrokBalanceExhaustedRestsToReset | vendor_scope |
| `gateway/group_defaults_test.go` | GroupFirstTokenFollowsTheDefault, GroupSinkFollowsTheDefault | 5b (strategy, queues and ranking) |
| `gateway/group_own_routing_test.go` | ProviderKeepsItsOwnRoutingInAGroup | 5b (strategy, queues and ranking) |
| `gateway/group_spent_last_test.go` | GroupLastMemberSpentGoesBackToEarlier, GroupRelayBlipDoesNotEndOnSpentLast, GroupSpentLastAccountRests | 5b (strategy, queues and ranking) |
| `gateway/group_test.go` | OpenRouterSharedPoolRateLimitRestsOneModel, OpenRouterFreeAccountRateLimitKeepsProviderRest | vendor_scope, model_scope |
| `gateway/group_test.go` | Affinity, RotateSpreadsSessions | 5b (strategy, queues and ranking) |
| `gateway/groupdots_test.go` | DottedGroupID | 5a (group configuration) |
| `gateway/high_demand_test.go` | HighDemandIsNotOutOfCredit, OutOfCreditStillOutOfCredit, HighDemandRestsAMoment | rate_and_overload |
| `gateway/history_tool_res_cap_test.go` | HistoryToolResCacheBounded | 3a/3b (history and request rewriting) |
| `gateway/hub_mcp_test.go` | HubMCPHeldToKeyLimit | 7 (outer guards and service wiring) |
| `gateway/image_mcp_test.go` | ImageMCPHeldToKeyLimit | 7 (outer guards and service wiring) |
| `gateway/image_tool_test.go` | ImageToolKeptForChatGPT | T4-5 (media and search tools) |
| `gateway/issue_keys_test.go` | IssuedKeysSpendTheirIssuersLimit | 7 (outer guards and service wiring) |
| `gateway/key_credit_rest_test.go` | KeyOutOfCreditRestsLongerEachTime, KeyCreditSoonDoesNotClimb, CreditLadderIsKeysOnly | quota_and_credit |
| `gateway/key_limit_test.go` | KeyLimitRefusesBeforeUpstream, KeyLimitHoldsParallelRequests, KeyLimitWindowResets, KeyLimitReservationsStayInTheirWindow, KeyLimitDaysCycleAndReset, KeyLimitCalendarReset, KeyLimitHoursCycle, KeyLimitSeveralLimits, KeyLimitWindowsThatStartTogetherCountACallOnce, KeyModelLimitHoldsGeminiCallsAtOnce | 7 (outer guards and service wiring) |
| `gateway/key_limits_test.go` | Sub2APIKeyLimitIsQuota, KeyOutOfItsWindowRestsUntilReset, KeyPoolErrorDoesNotRestForWindow, KeyBackOnceItsWindowIsNotFull, RestingKeyReadAgainInAnOrderedGroup | cases::refusal_words, relay::quota_bounds |
| `gateway/key_limits_test.go` | KeysWeighedByTheirWindows, GroupWeighsKeyWindows | 5b (strategy, queues and ranking) |
| `gateway/key_plans_test.go` | KeyPlansEachToItsOwnEndpoint | 5d (route selection, retries and stream delivery) |
| `gateway/key_usage_test.go` | UsageNamesTheKeyThatAnswered | 6a/6b (ledger, client reporting) |
| `gateway/kimi_booster_test.go` | KimiKeyOnItsBoosterIsNotRestedToTheMonth | cases::pools_and_free_models |
| `gateway/limit_rest_off_test.go` | LimitRestOffKeepsAsking, LimitRestOffRestsNothingForALimit | quota_and_credit, edges::local_policy_limits |
| `gateway/limit_test.go` | TokenFloor | token_floor |
| `gateway/login_switch_test.go` | LoginSwitchKeepsEachAccountItself | 5d (route selection, retries and stream delivery) |
| `gateway/lone_allowance_test.go` | LoneOneTellsWhatItHasLeft, LoneSpentKeyKeepsItsConversation | 5d (route selection, retries and stream delivery) |
| `gateway/loop_guard_test.go` | LoopEndsTheReplyOnEveryProtocol | 5d (route selection, retries and stream delivery) |
| `gateway/mcp_calls_test.go` | MCPCallCountsInNoKeyLimit | 7 (outer guards and service wiring) |
| `gateway/minute_limit_test.go` | MinuteLimitIsNotQuota, MinuteLimitRestsAMinute, DashScopeAllocationQuotaIsRate | vendor_scope, edges::vendor_boundaries |
| `gateway/model_ladder_test.go` | ModelLadderClimbsPastSiblingAnswers | relay::model_ladder |
| `gateway/model_named_rest_test.go` | ModelNamedLimitRestsTheModelNotTheKey, LimitNamingNoModelRestsTheKey, ModelNamedReads | model_scope |
| `gateway/month_reach_test.go` | SmartSpendsAWeekTheMonthCantWait | pace_and_restart |
| `gateway/offline_test.go` | OfflineRestsNobody | 5d (route selection, retries and stream delivery) |
| `gateway/opencode_go_refused_test.go` | OpenCodeGoRefusedModelsLeaveTheList | 5d (route selection, retries and stream delivery) |
| `gateway/opencode_zen_free_rest_test.go` | ZenFreeOnGoLimitRestsAsZenSays | vendor_scope |
| `gateway/optional_fields_test.go` | RefusedOptionalNamesOnlyUnsupportedFields | 3a/3b (history and request rewriting) |
| `gateway/ordered_group_back_test.go` | OrderedGroupGivesTheConversationBackToItsFirstMember | 5d (route selection, retries and stream delivery) |
| `gateway/ordered_spent_test.go` | OrderedKeepsAnAccountAt98 | 5b (strategy, queues and ranking) |
| `gateway/overflow_cap_test.go` | RelayInputCapGoesToTheNextMember | 5d (route selection, retries and stream delivery) |
| `gateway/overflow_stream_test.go` | StreamOverflowNotRateLimit, CodexOverflowInGroupNotAskedAgain | request_or_model |
| `gateway/overload_backoff_test.go` | OverloadedPoolNotHammered, OverloadedPoolHonoursRetryAfter, OverloadedRequestsEndWithinPatience | rate_and_overload |
| `gateway/overload_rest_test.go` | OverloadRestsNoAccount, OverloadRestClimbsOnItsOwnLadder | rate_and_overload |
| `gateway/overload_test.go` | LeadOnlyStreamHeldWhileKeptAlive, GroupWaitsOutEveryMemberOverloaded, GroupWaitsOutRelayLoadLimit, FramesThenOverloadedGoesToTheNext, StreamEventUnknownOnlyFrames | 5d (route selection, retries and stream delivery) |
| `gateway/payload_too_large_test.go` | PayloadTooLargeIsNotContextOverflow, PayloadTooLargeTriesAnotherMember | cases::refusal_words |
| `gateway/pinned_account_test.go` | AccountPinnedResting | 5d (route selection, retries and stream delivery) |
| `gateway/plain403_rest_test.go` | Plain403DoesNotRestUntilTheWindow, Plain403OnTwoMatesRestsNeither | relay::refusal_identity |
| `gateway/plain5xx_rest_test.go` | Plain5xxOnTwoMatesRestsNeither, PlainUnavailableWords | relay::refusal_identity, failure_runs, blame::comparable_outages |
| `gateway/plugin_cap_pool_test.go` | PluginCarefulPool | 5b (strategy, queues and ranking) |
| `gateway/plugin_cutshort_test.go` | PluginCutShortIsRetriedNotRested, PluginCutShortEveryMemberCutEndsTheTurn, PluginCutShortLeavesOtherErrorsAlone | cases::refusal_words |
| `gateway/plugin_factory_cap_test.go` | PluginFactoryStandardOnlyCaps | 5b (strategy, queues and ranking) |
| `gateway/plugin_failover_test.go` | PluginFailover, PluginSaysSignIn | 5d (route selection, retries and stream delivery) |
| `gateway/plugin_fallback_test.go` | PluginToldAnotherFollows | 5d (route selection, retries and stream delivery) |
| `gateway/plugin_nameless_test.go` | PluginNamelessCallFailsOverNotRested, PluginOrdinary502StillRests, PluginNamelessWords | cases::refusal_words |
| `gateway/plugin_proxy_down_test.go` | PluginProxyDownDoesNotRest | request_or_model |
| `gateway/plugin_test.go` | PluginProvider | 5d (route selection, retries and stream delivery) |
| `gateway/plugin_zdr_test.go` | ZDRRefusalIsCommandCodesCodeOnly, ZDRRefusalNeverRests | request_or_model |
| `gateway/pool_model_refusal_test.go` | PoolModelRefusalRestsTheModelNotTheKey, PoolLastErrorRead | cases::refusal_words |
| `gateway/pool_rest_test.go` | PoolRefusalRestsTheModelOnly | model_scope |
| `gateway/prompt_refused_test.go` | PromptRefusalRestsNobody | request_or_model |
| `gateway/protection_test.go` | ProtectionBreakOffDoesNotRest | request_or_model |
| `gateway/provider_first_token_test.go` | ProviderFirstTokenFailsOver | 5d (route selection, retries and stream delivery) |
| `gateway/proxy_down_test.go` | ProxyDownDoesNotRest | request_or_model |
| `gateway/queue_keepalive_test.go` | QueuedStreamWaitedOutIsTheStreamsError | 5d (route selection, retries and stream delivery) |
| `gateway/quiet_whole_test.go` | HeldUnsureStreamFailsHeld | 5d (route selection, retries and stream delivery) |
| `gateway/quota_rest_test.go` | QuotaRestsUntilItsReset | quota_and_credit |
| `gateway/quotas_held_key_test.go` | HeldKeyToldNoAccounts | 5d (route selection, retries and stream delivery) |
| `gateway/quotas_remote_test.go` | RemoteMagpieShowsBackgroundReadings | Partial. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` and `f1b_peer_refresh_and_history_are_available_only_to_trusted_local_control` cover held peer reads and refresh authorization. Pending paired-gateway verification that background Codex readings and explicit wallet refresh reach only the trusted caller, with one vendor read per refresh and zero on held or denied GETs. |
| `gateway/quotas_scope_test.go` | HeldKeyToldItsOwnQuotas | 5d (route selection, retries and stream delivery) |
| `gateway/rate_backoff_test.go` | RateLimitBacksOffWhenItComesBack | rate_and_overload |
| `gateway/ratewords_test.go` | RateLimitIsNotQuota | rate_and_overload |
| `gateway/refusal_accounts_test.go` | PolicyRefusalMovesToNextAccount, PolicyRefusalNobodyLeft, ClaudeRefusalMovesToNextKey, PolicyRefusalShapes | relay::policy_codes, relay::refusal_headers |
| `gateway/refusal_details_test.go` | RefusalKeepsStopDetails | cases::refusal_details |
| `gateway/refusal_error_test.go` | HighRiskErrorMessage | relay::policy_codes |
| `gateway/refusal_forbidden_test.go` | FactoryPolicyRejectedIsARefusal, FactoryPolicyRefusalRestsNobody | relay::policy_codes |
| `gateway/refusal_handover_test.go` | RefusalAfterShownThinkingGoesToTheNext, SensitiveContentRefusals, HyphenatedFilterFinishFailsOver | policy_events, relay::policy_codes |
| `gateway/refusal_nim_test.go` | NIMContentSafetyScreeningFailsOver, NIMContentSafetyScreeningIsAPolicyRefusal, NIMContentSafetyScreeningRestsNobody | vendor_scope, replies::nim_string_error_uses_the_envelope |
| `gateway/refusal_retries_test.go` | RefusalRetriesNoneHandsClaudeCodeTheRefusal | policy_events |
| `gateway/refusal_test.go` | RefusalFailsOverToTheNextMember, RefusalMidReplyRestsNobody, StreamEventRefusals | policy_events |
| `gateway/refusal_whole_test.go` | RestAfterPolicyRefusal | policy_events |
| `gateway/region_fallback_test.go` | RegionRefusalIsRetryable, RegionRefusalIsNotTooLong, GroupFailsOverARegionRefusal | request_or_model |
| `gateway/region_fresh_test.go` | AntigravityRegionRefusalAsksTheNextOnANewConnection, AntigravityRegionRefusalAsksTheLastAgain, RegionRefusalRestsNoAccount, RegionRefusalOfTheModelEndsAfterOneMoreAsk, RegionNote | request_or_model, cases::notes_for_the_caller |
| `gateway/relay_agy_quota_test.go` | RelayAgyQuotaRestsTheModelOnTheKey, RelayQuotaInOtherWordsRestsTheKey | relay::relay_quota |
| `gateway/relay_upstream_failed_test.go` | UpstreamFailedWordsFailARelayOver | cases::refusal_words |
| `gateway/remote_key_limits_test.go` | RemoteMagpieKeyLimitCards, KeyLimitTellsOnlyTheCaller | Partial. `limit_envelopes_and_issuer` and `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` cover limit envelopes and peer key selection. Pending paired-gateway verification of independent caller counts, unlimited and multiple rolling windows, guest denial and refresh isolation. |
| `gateway/remote_magpie_held_test.go` | RemoteMagpieQuotaIsAskedNotReplayed, HandAddedMagpieQuotaIsAskedNotReplayed | model_scope |
| `gateway/remote_magpie_key_limit_test.go` | RemoteMagpieRestsTheModel, RemoteMagpieKeyLimitRestsTheKey, AnotherMagpieAddedByHandRestsTheModel, RemoteMagpieKeyLimitRestsTheRemote, RemoteMagpieKeyLimitMarkerStaysHere | model_scope, edges::adapter_facts |
| `gateway/remote_magpie_rest_test.go` | RemoteMagpieQuotaRestsTheModel, RemoteMagpieRateLimitSinksTheModel, MagpieAddedByHandRateLimitSinksTheModel | model_scope |
| `gateway/remote_magpie_rest_test.go` | UnrestAllUnsinksTheModels | 5b (strategy, queues and ranking) |
| `gateway/remote_magpie_restricted_test.go` | RemoteMagpieRestrictedRestsTheModel, RemoteMagpieVerifyAndKeyLimitScoping, RemoteMagpieVerifyHeldOnTheModel | relay::relayed_restrictions, relay::verification_links, edges::adapter_facts |
| `gateway/reqlog_test.go` | FailedRequestKeepsWhatTheVendorSaid, ErrorType | 6a/6b (ledger, client reporting) |
| `gateway/request_encoding_test.go` | KeyLimitReservesDecodedBody | 7 (outer guards and service wiring) |
| `gateway/reset_deadline_test.go` | ResetSpentIsTheDeadline | pace_and_restart |
| `gateway/responses_ws_test.go` | ResponsesSocketGuards, ResponsesSocketDrains, CodexSocketServed | 5d (route selection, retries and stream delivery) |
| `gateway/rest_all_test.go` | AllRestingAnswersFromRest, OwnQuotaRest, QuotaHeldOnlyForKeysOutOfAllowance | quota_and_credit, edges::local_policy_limits |
| `gateway/rest_cap_test.go` | OwnRestCap, RestCapOr, RestCapOff | cases::rest_caps, edges::local_policy_limits |
| `gateway/rest_error_test.go` | RestCarriesTheVendorsWords | safe_explanations, relay::readable_redaction |
| `gateway/rest_probe_serving_test.go` | RestProbeServingLifecycle | 7 (outer guards and service wiring) |
| `gateway/rest_probe_test.go` | RestProbeLiftsAKeyBackUp, RestProbeLeavesOtherRests | probe_timing, state::failed_probe_steps, state::only_an_outage_spends_the_probe |
| `gateway/rest_probe_test.go` | RestProbeOnlyByARunningLoop | 7 (outer guards and service wiring) |
| `gateway/rest_resets_read_test.go` | ReadingKeepsARefusalsRest | rest_lifecycle |
| `gateway/rest_retry_test.go` | RetryAfterALimitIsAsked, HeldLimitAskedAgainInAMinute | quota_and_credit |
| `gateway/rest_store_test.go` | KeyCreditRestOutlivesRestart, KeyCreditRestFileForgets, KeyCreditRestFileCorrupt, KeyCreditRestProvidersUnreadable | durable_rests, cases::files_from_the_last_release |
| `gateway/rest_wall_test.go` | RestsKeepTheWallClock | rest_lifecycle |
| `gateway/rest_write_test.go` | ShorterRestDoesNotReplaceLongerOne, NamedQuotaTimeReplacesAGuess | rest_lifecycle, cases::shorter_rest_waits |
| `gateway/resting_probe_test.go` | ProbeOne | 5d (route selection, retries and stream delivery) |
| `gateway/retired_test.go` | RetiredWords, RefusalSayingRetiredRetiresNothing | request_or_model |
| `gateway/retry_after_cap_test.go` | RetryAfterGoesOutWholeByDefault, RetryAfterCapBoundsTheAgentWait, RetryAfterCapLeavesTheRestWhole, RetryAfterCapBoundsTheVendorsOwn | state::retry_after_caps |
| `gateway/retry_test.go` | GroupFailsOverAnUnservedModel | request_or_model |
| `gateway/retry_test.go` | StreamErrorBeforeContentFailsOver, FinishReasonErrorFailsOver | carried_errors, blame::replies_with_nothing_in_them |
| `gateway/retry_test.go` | EmptyCompletedFailsOver, LastOneLeftIsTriedAgain, RateLimitIsWaitedOut, CanceledRequestRestsNobody | 5d (route selection, retries and stream delivery) |
| `gateway/roomy_test.go` | MemberTooSmallIsNotAsked, MemberTooSmallIsTheLastResort | 5d (route selection, retries and stream delivery) |
| `gateway/routing_test.go` | RoutingKeepsModelAllowancesSeparate, SmartRouting, UnknownClaudeGoesFirst, SmartFiveHoursAlone | 5b (strategy, queues and ranking) |
| `gateway/routing_test.go` | UnifiedResetSaysWhenOnlyForARefusal | retry_headers |
| `gateway/routing_test.go` | ModelCoolingDownRestsTheModelOnly | model_scope |
| `gateway/rpm_test.go` | MaxRPMWaitsForRoomInTheMinute, MaxRPMTooLongIs429WithRetryAfter, RPMReserve | 5b (strategy, queues and ranking) |
| `gateway/rule_effort_test.go` | NestedRuleEffortStaysInItsGroup | 5b (strategy, queues and ranking) |
| `gateway/rules_failover_test.go` | HeldRuleFailsOverWithinItsMember | 5d (route selection, retries and stream delivery) |
| `gateway/rules_test.go` | RuleFirstAndOfMember | 5b (strategy, queues and ranking) |
| `gateway/sampling_refused_test.go` | RefusedSamplingNamesTheField | 3a/3b (history and request rewriting) |
| `gateway/sealed_lead_record_test.go` | SealedTaskStillGoesToTheLeadsProviderAfterItsReplyBrokeOff | 5d (route selection, retries and stream delivery) |
| `gateway/search_api_test.go` | NoSearchAPINoTool, DeepSeekSearchAPI, VolcengineSearchAPI, WSASearchAPI | T4-5 (media and search tools) |
| `gateway/search_contextdev_test.go` | JinaSearchAPI, ContextDevSearchAPI | T4-5 (media and search tools) |
| `gateway/search_mcp_test.go` | SearchMCPHeldToKeyLimit | 7 (outer guards and service wiring) |
| `gateway/search_pool_test.go` | ReadTavilyUsage, SearchKeyRefusedRests, SearchRestFor | T4-5 (media and search tools) |
| `gateway/search_workbuddy_test.go` | WorkBuddyPluginSearches | T4-5 (media and search tools) |
| `gateway/session_route_test.go` | SessionRoute | 5d (route selection, retries and stream delivery) |
| `gateway/shape_fallback_test.go` | GroupFailsOverARequestShape, GroupFailsOverCommandCodesBare400 | request_or_model |
| `gateway/side_spent_test.go` | AutoVisionPassesOverOneOut, SpentModelAcrossAccounts, VisionDoesNotAskSpentDescriber, SearcherPassesOverOneOut | T4-5 (media and search tools) |
| `gateway/signin_revoked_test.go` | RevokedSignInPassedOverTillSignedInAgain, RevokedWordsFromAKeyRestAsBefore | edges::vendor_boundaries, blame::lost_sign_in |
| `gateway/single_busy_test.go` | SingleProviderWaitsOutAShortRateLimit, SingleProviderPassesALongLimitThrough, SingleProviderAgentGoneInTheWait, SingleProviderOwnPatienceWins | 5d (route selection, retries and stream delivery) |
| `gateway/sink_test.go` | RateLimitedSinksToTheBack, GroupRateLimitedSinks, NestedGroupSinksItsOwnOrder | 5b (strategy, queues and ranking) |
| `gateway/slow_probe_test.go` | SlowModelAskedOnceAcrossGroups | 5d (route selection, retries and stream delivery) |
| `gateway/slow_rest_test.go` | SlowStartsRestTheModelOnItsAccount, CanceledSlowStartRestsNothing | failure_runs, state::slow_starts_climb |
| `gateway/small_kept_test.go` | AutoVisionSeesEachChange | T4-5 (media and search tools) |
| `gateway/standalone_review_test.go` | StandaloneNativeFallback | 5d (route selection, retries and stream delivery) |
| `gateway/stream_effort_refusal_test.go` | StreamOtherFailuresDoNotLearnEffort | 5d (route selection, retries and stream delivery) |
| `gateway/stream_error_open_test.go` | StreamErrorKeptOpenFailsOverAtOnce | carried_errors |
| `gateway/stream_error_passing_test.go` | StreamErrorSaysItPasses | retry_facts |
| `gateway/stream_error_shape_test.go` | MalformedStreamErrorsFailTheReply | replies::malformed_stream_errors, replies::counted_empty_replies |
| `gateway/stream_frame_status_test.go` | RelayStreamErrorFrameSaysItsStatus, RelayStreamErrorFrameWithoutStatusAsBefore, NamedStatusOf | carried_errors |
| `gateway/token_wall_test.go` | TokenWallIsNotRetriedInPlace, TokenWallFailsFast | retry_facts |
| `gateway/toolong_ratelimit_test.go` | RateLimitNotContextOverflow, RateLimitReachesClaudeCodeAsRateLimit | relay::overflow_phrases |
| `gateway/toolong_test.go` | EveryVendorsOverflow, ChineseNotTooLong, OutOfBudgetIsntRetriedInPlace | relay::overflow_phrases |
| `gateway/toolong_unsaid_test.go` | OverflowTheVendorDidntSay | request_or_model, edges::local_policy_limits |
| `gateway/tools_effort_none_test.go` | GroupPassesOverToolsRefusedOnChat | 5d (route selection, retries and stream delivery) |
| `gateway/tools_mcp_test.go` | ToolsMCPHeldToKeyLimit | 7 (outer guards and service wiring) |
| `gateway/trace_count_test.go` | TraceTellsTheCount | 5b (strategy, queues and ranking) |
| `gateway/trace_sort_keys_test.go` | TraceCarriesSmartSortKeys | 5b (strategy, queues and ranking) |
| `gateway/trace_test.go` | TraceTellsTheRoute | 5d (route selection, retries and stream delivery) |
| `gateway/trace_test.go` | RetryAfterRests | retry_headers |
| `gateway/try_now_test.go` | TryNowPutsASunkAccountBack, TryNowToldToTheRoutingPage, RenewedToldToTheRoutingPage | rest_lifecycle |
| `gateway/unrest_all_test.go` | UnrestAllLiftsAKeysModels | rest_lifecycle |
| `gateway/unserved_fallback_test.go` | GroupFailsOverAModelWithNoProvider, GroupFailsOverAModelTheRelayDoesNotKnow | request_or_model, cases::refusal_words |
| `gateway/upstream_closed_unsent_test.go` | ClosedBeforeSentEveryTimeSaysWhy, ClosedUnsentFailureScoped | request_or_model |
| `gateway/usage_api_test.go` | UsageOverGateway | 7 (outer guards and service wiring) |
| `gateway/usage_ingest_test.go` | UsageIngestTouchesNoLimit | 7 (outer guards and service wiring) |
| `gateway/used_window_test.go` | UsedRenewsWithItsOwnWindow | window_math |
| `gateway/verify_test.go` | VerifyRefusalRestsTheLastOne, VerifyRefusalFallsBack, AgyCLIVerifyWords, VerifyLinkWhole | relay::verification_words, relay::verification_links |
| `gateway/vision_mcp_test.go` | VisionMCPHeldToKeyLimit | 7 (outer guards and service wiring) |
| `gateway/wallet_balance_test.go` | WalletWithMoreLeftGoesFirst, GroupWalletsGoByWhatTheyHaveLeft | pools_and_balances |
| `gateway/weekly_pace_test.go` | WeeklyPace | pace_and_restart |
| `gateway/weighted_group_test.go` | WeightedGroup | 5b (strategy, queues and ranking) |
| `gateway/weighted_keys_test.go` | WeightedKeys | 5b (strategy, queues and ranking) |
| `gateway/window_rest_test.go` | RoutingHoldsAWindowRestToLongestQuota | relay::quota_bounds |
| `gateway/workbuddy_restricted_test.go` | WorkBuddyRestrictedRestsHours, OnlyWorkBuddyRestrictedRestsAsRestricted, PluginRestrictedAccountSkipped | vendor_scope |
| `gateway/workbuddy_runs_out_test.go` | SmartSpendsWorkBuddyCreditsRunningOutFirst, SmartSpendsCreditsLapsingFirstWhenRenewingTogether | pools_and_balances |
| `gateway/written_reset_test.go` | ResetsWritten, WrittenResetRestsUntilThen, MonthlyWrittenResetRestsTheMonth, RateLimitBelievesItsReset, PluginWrittenResetRests, FailureReadsEscapedWords | written_resets, relay::quota_bounds |
| `gateway/zcode_blocked_test.go` | ZCodeStartPlanBlockRestsRestricted, ZCodeRiskControlNotToldAsFirewall | relay::relayed_restrictions, cases::notes_for_the_caller |
| `gateway/zcode_trial_test.go` | ZCodeTrialRefusalRestsTheTrialAlone | edges::vendor_boundaries |
| `gateway/zenfree_key_test.go` | OpenCodeGoRefusedFreeModelAskedAtZenWithTheKey | 5d (route selection, retries and stream delivery) |
| `gateway/zhipu_resets_test.go` | ResetsZhipu, HeldClock, ZhipuRestsUntilItsReset | written_resets |
| `provider/account_caps_test.go` | CapHeld, WindowCapHeld, CapNeverSpendsACodexReset, CodexSwitchedAtCap | Partial. `window_overrides_and_stop_before_fallback` and `only_an_exhausted_credits_hold_without_an_ordinary_cap_can_recover_week` cover window overrides and the reset guard. Pending local Codex switch checks for applying and lifting caps and T3 mark and edit checks for model-specific, renewed, unlimited and on-demand windows. |
| `provider/account_plan_allowance_test.go` | AccountPlanKeyAllowance, StepPlanKeyAllowance | Partial. `f1b_cloud_account_requests_use_control_plane_and_tencent_team_cycles` verifies Ark control-plane quota. `f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset` verifies Step plan parsing. Pending Ark and Step route checks for API-key versus account-plan sources, correct renewal windows and shared live and persisted card reuse without duplicate reads. |
| `provider/account_settings_test.go` | AccountSettingsKept | Pending signed-in Codex and Copilot save, reload and clear checks for quota rest, rest cap and limit-rest opt-out. T4 owns additional tools, extra body and client patience and first-token settings. T3 owns management editing. |
| `provider/agy_usage_test.go` | AgyUsageQuota | Partial. `renewal_is_single_flight_and_commits_only_live_same_seat_readback` covers renewal. `f1a_d3_google_quota_rotation_requires_the_same_grant_and_policy` covers stale ownership. Pending CLI-backed quota fixture for one read across renewal, exact reset times, pool and model routing and display, and sanitized invalid-output errors. |
| `provider/allowance_await_test.go` | ResetAllowanceKnownAtOnce | Pending Codex reset-to-routing check that the spent window immediately becomes known at zero while the follow-up read is in flight and that a late sample cannot restore the pre-reset share. |
| `provider/allowance_fullest_test.go` | FullestRenewsWithTheShare | window_math |
| `provider/allowance_last_test.go` | AllowancesBeforeFirstReading, UnwaitedAllowancesDontWait | Partial. `f1a_legacy_kept_cards_match_account_pin_without_private_fields` covers persisted card lookup and `direct_key_turn_skips_idle_and_in_flight_codex_usage` covers dispatch without waiting. Pending first in-flight account allowance lookup that returns its own last share and releases nested unwaited guards. |
| `provider/allowance_pooled_test.go` | AllowancePooled, PluginPoolCountsBareIDOfSizes, AllowancePooledModelNoWindowCounts | pools_and_balances |
| `provider/allowance_renewed_test.go` | ClaudeAccountToldRenewed, RenewedFrom, StartedAgain | Partial. `f1b_renewal_live_notices_a_new_cycle_and_respects_routing_share` covers live key renewal. Pending Claude account checks for usage-drop renewal, crossing the reset between samples versus before both, restart notices and zeroed elapsed windows without another unasked CLI read. |
| `provider/antigravity_quota_routing_test.go` | AntigravityQuotaRoutesBaseModel | pools_and_balances |
| `provider/cards_heard_claude_test.go` | CachedCardsTellHeardClaudeLimits | Partial. `newer_limits_win_and_denial_does_not_serve_a_cached_value` covers Claude sample ordering. Pending held-card assertions that a reply alone creates the card, an earlier-started `/usage` cannot replace it, and a later `/usage` and reply update it in order. |
| `provider/cards_kept_test.go` | CachedCardsTellBackgroundReadings, CachedCardsTellKeyReadings | Partial. `f1b_wallet_refresh_reads_sub2api_and_restarts_from_kept_card` covers one key across restart and `f1a_d2_cold_held_refresh_and_provider_refresh_read_the_correct_seats` covers Codex seat reads. Pending background Codex card recovery across restart and two independent key cards copied from routing without a new vendor read. |
| `provider/claude_auth_test.go` | ClaudeCodeSignInLostByKind | Partial. `logout_lapses_only_the_credential_last_seen_at_home` and `cleared_credential_preserves_denial_and_expires_its_cached_reading` cover credential-scoped lapse. Pending refusal classification by kind and status, empty keychain versus fallback file, stale-run isolation, and T3 signed-out row and original error display. |
| `provider/claude_limits_test.go` | NoteClaudeLimits | Partial. `duplicate_and_late_windows_do_not_replace_the_owned_reading` and `newer_limits_win_and_denial_does_not_serve_a_cached_value` cover ordering and denial. Pending card merge checks for an endpoint error preserved after a reply sample, a five-hour-only sample retaining the week and a renewed week superseding it. |
| `provider/claude_out_soon_test.go` | ClaudeRefusalInSessionReadsAtOnce, ScanClaudeLimits | Pending Claude session scan and local switch verification for near-cap inspection, immediate genuine refusal, suppression of old, incomplete, tool-output and new-session lines, and switching only after a confirmed full reading. |
| `provider/claude_scoped_test.go` | ClaudeWindowsModelScoped, ClaudeUsageSonnetOnly | pools_and_balances |
| `provider/claude_setup_token_test.go` | ClaudeSetupTokenSignsClaudeCodeInToNothing | Partial. `setup_tokens_are_reply_only_and_discovery_can_be_disabled` covers reply-only setup tokens. Pending isolated onboarding and deduplication, unknown quota with zero `/usage` calls even on refresh, refusal handling and token-safe errors. T3 owns import and account row checks. |
| `provider/claude_usage_fallback_test.go` | ClaudeUsageFailureDoesNotHideAccountErrors, ClaudeUsageUnavailableAfterAccountSwitch | Partial. `switched_mid_read_drops_other_seats_result_and_keeps_original_time` and `newer_limits_win_and_denial_does_not_serve_a_cached_value` cover account isolation, ordering and denial. Pending repeated temporary failure, expiry without synthetic zero, correct dated report and failure after recovery checks. |
| `provider/claude_usage_saved_test.go` | RefreshSavedClaudeUsage, RefreshEveryReadsSavedClaude | Partial. `isolated_legacy_reading_is_kept_after_its_verified_refresh` and `isolated_usage_reads_through_the_accounts_proxy_and_cleans_up` cover isolated saved-seat refresh. Pending per-seat and refresh-all checks for no passive launches, one read per seat, minimum retry spacing and preserving the outgoing saved credential across a switch. T3 owns refresh actions. |
| `provider/claude_usage_test.go` | ClaudeResetTimeWithinItsWindow | Partial. `resets_follow_the_reported_zone_window_and_clock_changes` covers reset dates, spans and clock changes. Pending fresh and held `/usage` verification that already elapsed full session and weekly windows become zero without a reset timestamp and release routing. |
| `provider/cline_probe_test.go` | ProbeReadsTheStream | Partial. `codex_probe_discovers_the_model_and_requests_a_stream` covers successful streamed probing. Pending probe-reader cases for early Chat, Messages and Responses failures, reasoning before a late error, quiet completion and whole replies. |
| `provider/codex_app_out_test.go` | CodexMayBeUsedUpReadsAtOnce, CodexReadNowSwitchesAtOnce | Pending local Codex app feedback check that a possible exhaustion signal triggers an immediate read of the affected account and a confirmed out-of-quota read immediately selects and installs the usable spare. |
| `provider/codex_autoreset_test.go` | AutoResetUnreadableKeptAside | Partial. `codex_unreadable_week_file_uses_readable_history_and_leaves_a_private_copy` and `sent_reset_timeout_remains_reserved_after_gateway_restart` cover recovery and restart protection. Pending end-to-end corrupt weekly guard recovery with one confirmed spend and a second same-week attempt blocked after reopening. |
| `provider/codex_credits_test.go` | CodexCreditsBalance, RenewedAccountForgetsItsAllowance | Partial. `codex_paid_balance_requires_available_credits`, `credits_last_keeps_the_first_seats_subscription_until_full` and `a_published_rotation_cannot_be_routed_or_claimed_before_its_recheck` cover balance gating, last mode and credential renewal. Pending per-account mode save and clear round trip and immediate allowance invalidation that preserves the other seat and earlier snapshots. |
| `provider/codex_expiring_test.go` | SpendExpiringCodexResetsRenewsExpiredToken, SpendExpiringCodexResets, ExpiringResetLeftAlone, ExpiringResetSpentPastAFailedRead | Partial. `codex_legacy_settings_and_expiring_boundaries` and `the_worker_rechecks_expiring_cards_five_minutes_after_spending` cover expiry timing. Pending worker cases for expired-token renewal before reading, rejection suppression and reimport, expiring-only policy, earliest-card choice and failed reads that must not defer past expiry. |
| `provider/codex_held_signed_out_test.go` | CodexHeldInOtherFolderSignedOutThenSignedInAgain | Partial. `removed_home_stays_untouched_during_relogin_checkout_renewal_and_switch` covers home isolation. Pending refused secondary home relogin followed by fresh quota with the replacement credential and primary home bytes preserved. T3 owns the signed-out row and Sign in again action. |
| `provider/codex_held_test.go` | CodexUsedUpIsWhatTheAppHolds, CodexHeldKeptOnlyTillTheReset, CodexHeldWithNoWindowUpKeptTillAFreshRead | Partial. `pace_and_restart` covers allowance renewal math. Pending Codex app prediction checks that the held observation stands until its window resets, expires after that boundary, and remains effective without a full window until a fresh read. |
| `provider/codex_homes_test.go` | CodexOtherHomeAccountReadsQuota | Partial. `switch_and_renew_keep_the_same_two_legacy_seats` covers multi-home switching and renewal. Pending saved secondary-home quota refresh using the renewed credential, writeback in that home, and removal preserving the primary home. |
| `provider/codex_http1_test.go` | CodexBackendOwnRequestsOverHTTP1 | Partial. `alpn_silence_reconnect_and_slow_upload` checks transport ALPN. Pending loopback wire checks for HTTP/1.1 on Codex models, warm-up, usage and reset, ordinary HTTP/2 on another vendor and correct global versus account proxy CONNECT. |
| `provider/codex_limits_test.go` | AllowancesCountFromTheReading, NoteCodexLimitsHoldsTheCap | Partial. `later_checkout_and_send_time_win_over_late_samples` and `limit_only_reply_preserves_credits_until_the_next_full_reading` cover reply timing and merging. Pending direct checks for age inherited from the Usage reading, separate weekly and five-hour shares, no account synthesized from a reply and immutable previously returned allowances. |
| `provider/codex_price_test.go` | AutoReviewUsesSharedCatalogPrice, AutoReviewFreeOnChatGPTSignIn | Partial. `free_review_stays_first_and_does_not_consume_a_week_card` covers routing and `window_overrides_and_stop_before_fallback` distinguishes the Free plan. Pending billing checks for shared catalog alias and exact-name prices, unknown entries and overrides, plus signed-in free review rate and signed-out and Free-plan pricing. |
| `provider/codex_quiet_test.go` | CodexLookReadsTheActiveAccountOnly, CodexAccountCallsGoAsCodex | Partial. `production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger` covers Codex originator and workspace on turns. Pending background active-only reads, saved-seat renewal cadence and daily model lookups including failures, plus exact Codex headers and OAuth bodies on usage, models, renewal and sign-in. |
| `provider/codex_reset_deadline_test.go` | PaceUntilAutoUsedReset, RestartsWhenHeldUp | pace_and_restart |
| `provider/codex_reset_deadline_test.go` | ResetRunsOutForRouting | Partial. `codex_legacy_settings_and_expiring_boundaries` checks expiry-led restart and invalid or elapsed windows. Pending routing cases for natural week earlier than card expiry, five-hour-only inputs, missing cards, auto-use disabled and allowance ranking at the computed restart. |
| `provider/codex_reset_lead_test.go` | ResetLeadFollowsSetting | Partial. `codex_legacy_settings_and_expiring_boundaries` covers the default lead, a custom lead and scan intervals. Pending configured lead limits and invalid values, and worker and routing agreement just before and at a custom lead. T3 owns settings editing. |
| `provider/codex_resets_test.go` | CodexResetsCounted, ConsumeCodexReset, UseCodexReset, UseCodexResetCard | Partial. `codex_reset_card_list_accepts_a_dated_card_after_an_unreadable_date` covers card decoding and `opted_in_week_reset_reopens_the_held_account` covers automated redemption. Pending inventory request deduplication, manual earliest-card redemption, refusal and empty reply behavior, named-account isolation and quota cache refresh. F2 owns quota commands and T3 owns card actions and tray notice. |
| `provider/codex_resets_used_test.go` | ResetUsesKept | Partial. `codex_confirmed_reset_preserves_legacy_history` and `codex_legacy_reset_journals_preserve_spends_and_refuse_unknown_state` cover durable spends. Pending all three spend reasons and card projection across reopen with unreadable history preserved and excluded from other accounts. |
| `provider/codex_signed_out_test.go` | CodexUsageRevokedRefreshedFirst | Partial. `revoked_usage_rechecks_once_and_excludes_the_rejected_credential`, `oauth_server_error_does_not_lapse_the_home_credential` and `unrelated_usage_errors_keep_the_account_usable_without_oauth` cover recovery and refusal boundaries. Pending primary and saved-seat relogin followed by fresh usage and cleared lapse, and T3 signed-out rows. |
| `provider/codex_signin_gone_test.go` | CodexRefreshGoneRule | Partial. `oauth_server_error_does_not_lapse_the_home_credential` and `delayed_oauth_refusal_does_not_lapse_a_replacement_home_credential` cover transient and obsolete OAuth failures. Pending complete status and reason matrix, persisted lapse reload, unreadable record as unknown and local loop clearing the lapse after relogin. |
| `provider/codex_switch_back_test.go` | CodexSwitchedBackWhenItHasRoom | Pending local Codex automatic switch-back check that it remembers the original account, waits for room, restores that credential and cancels the pending return after a manual switch. |
| `provider/codex_switch_order_test.go` | CodexLoginOrderedAndKept | Partial. `ordering_and_provider_preferences_round_trip_without_mutating_old_generations` covers stored order and preference. Pending local Codex switching at near and full usage in ordered versus smart mode, keep-first and release, rejection of an unavailable provider and return to the original account. |
| `provider/codex_switch_test.go` | CodexSwitchedWhenUsedUp, CodexHeldAccountSwitchedUnderTheShare | Partial. `active_pause_and_known_room_are_evaluated_without_holding_the_store_lock` covers planner eligibility. Pending local Codex and Claude switches on confirmed exhaustion or held status, threshold checks, exclusion of paused, spent and unknown alternatives, credential installation and return after recovery. |
| `provider/codex_warmup_test.go` | CodexWarmRequest | Partial. `codex_warmup_recovers_after_empty_and_full_samples`, `codex_legacy_warm_state_and_daily_slot_survive_restart` and `maintenance_rechecks_settings_and_recovers_from_unknown_and_full_windows` cover planning and recovery. Pending exact wire request and model choice, per-window deduplication after early and card resets and the initial, 15-minute and 45-minute retry sequence. |
| `provider/copilot_lapsed_test.go` | CopilotEditorRefusedSignsOut | Partial. `revoked_exchange_is_persisted_and_secrets_stay_private` and `revoked_oauth_uses_only_a_matching_copilot_cli_login` cover credential refusal and CLI identity. Pending editor, CLI and saved login matrix for transient errors, sibling isolation, restart, successful clearing and deduplicated relogin. T3 owns signed-out display. |
| `provider/copilot_usage_test.go` | CopilotUsageReadsEverySeat | Partial. `f1a_d2_copilot_unlimited_and_live_cards_during_a_pending_refresh` and `uses_quota_to_route_and_auto_carries_the_session_token` cover unlimited and routing. Pending multi-seat fixture comparing all premium, chat and completion windows, missing fields and reset times. |
| `provider/credits_daily_shapes_test.go` | CreditWindowShapes | Partial. `chooses_credit_shapes_and_the_longer_window_per_unit` and `f1c_plugin_daily_uses_both_live_and_manual_readings_and_survives_restart` cover shape selection and persisted daily figures. Pending full display-format and exclusion matrix including scientific, compact, localized, USD, note-only, wallet and zero-grant inputs plus missing-day backfill checks. |
| `provider/discovery_test.go` | AccountDiscoveryOffReadsNoSignIn | Partial. `discovery_off_never_opens_logins_or_creates_a_lock` and `disabled_discovery_survives_restart_and_keeps_both_slots` cover storage and host slots. Pending syscall and child-launch checks across list, switch, forget, enable, sign-in and import while discovery is off, with environment and restored-backup precedence and refusal guidance. |
| `provider/five_hours_alone_test.go` | FiveHoursAlone | pace_and_restart |
| `provider/google_test.go` | AntigravityQuotaPools, AntigravityQuotaModelApartFromGroup, AntigravityQuotaModelsReadAsGroupWeek | Partial. `f1a_google_refresh_and_kept_use_the_existing_google_reader`, `reports_weekly_pool_and_preserves_model_when_its_span_has_no_pool` and `model_lists_and_pool_members_do_not_count_another_size` cover reading and pool projection. Pending full Antigravity fixture for distinct model and family weeks, aliases and tiers, pooled summaries, five-hour fallback and selected-model routing. |
| `provider/keep_login_as_test.go` | KeepLoginAsChosen | Partial. `ordering_and_provider_preferences_round_trip_without_mutating_old_generations` and `desktop_can_keep_agy_on_its_actual_login` cover preferences and one native selection. Pending Codex and Claude checks that keeping the actual login preserves rank, dragging order does not move it, keep-first follows order and an unknown saved account is rejected. |
| `provider/key_allowance_started_test.go` | KeyAllowanceElapsedResetStartsAgain | Partial. `f1b_renewal_explicit_refresh_accepts_an_elapsed_window_without_new_reset` and `f1b_renewal_live_notices_a_new_cycle_and_respects_routing_share` cover elapsed and live renewal. Pending key notice checks that a first read emits no restart and an intervening failure keeps its prior timestamp until the elapsed window is confirmed. |
| `provider/logins_inuse_test.go` | InUseOf, InUseOfFollowsGatewayWhenSpent, LoginRoom | Partial. `active_pause_and_known_room_are_evaluated_without_holding_the_store_lock` covers known room selection. Pending active-card checks for a viable routing spare, no spare, unknown allowance, a single seat and paused or lapsed alternatives. T3 owns the account-in-use projection and display. |
| `provider/logins_on_test.go` | LoginUsageEachAccount, LoginUsageMixedCache, SubscriptionUsageEachAccount, LoginUsageSharedWithUsagePage, LoginUsageReadOnceAtATime | Partial. `f1a_d2_cold_held_refresh_and_provider_refresh_read_the_correct_seats`, `overlapping_renewals_leave_one_owner_for_the_same_recheck` and `f1c_r4_cached_read_does_not_take_the_manual_subscription_refresh` cover seat scope and overlapping reads. Pending mixed hit and miss per-seat counts, shared row and card values in both orderings and waiter cancellation without aborting the shared read. |
| `provider/models_perkey_test.go` | KeyWithNoListStillServes | `membership_preserves_unlisted_keys_and_local_names_in_a_large_pool` checks that unlisted keys remain eligible, successfully listed keys only serve their models and explicit key lists override fallback membership. |
| `provider/models_test.go` | OffKeyIsNotFetched | `off_keys_stay_out_and_only_shared_capabilities_survive` checks disabled-key discovery, shared capabilities and restoration after re-enabling. |
| `provider/month_reach_test.go` | MonthOutOfReachRanksByWeek | pace_and_restart |
| `provider/ollama_usage_test.go` | ReadOllamaBalance, ReadOllamaBalanceMissing, OllamaCloudCards, ReadOllamaLegacyPlan | Partial. `f1b_vendor_wallets_use_legacy_endpoints_and_reply_shapes` and `f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset` cover Ollama wallet and session parsing. Pending per-key Cloud checks for purchased and depleted credits, absent or zero purchase, null period, monthly and legacy weekly windows and one balance request per key type. |
| `provider/plan_key_allowance_test.go` | PlanKeyAllowance | Partial. `f1b_shared_wallet_refresh_keeps_direct_plan_and_limits_members_to_balance`, `f1a_d3_kept_key_cards_require_both_digest_and_legacy_name` and `f1b_key_allowance_empty_success_gets_thirty_minutes_and_failures_still_retry_in_one` cover source separation, cache identity and retry timing. Pending route-level proof that plan and card views reuse one read across restart and transient failure with the correct renewal window. |
| `provider/plan_refresh_test.go` | CodexPlanRefreshPersistsAndSurvivesRememberLogins | Partial. `absent_or_empty_plan_preserves_the_stored_plan` covers plan preservation on renewal. Pending Codex usage refresh changing the saved plan, surviving rediscovery and appearing in the account and credential projections with fresh access claims preferred to stale ID claims. |
| `provider/planquota_test.go` | ReadOpenCodeGo, PlanQuotas, ReadKimiCode, PlanQuotasKimiCodeMonthEveryRoute | Partial. `f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset` and `f1b_zen_points_at_console_without_a_balance_request` cover basic plan readers and Zen exclusion. Pending OpenCode idle, weekly and monthly windows, Kimi monthly windows on every route and import, per-key reset inventories, team fallback and disk-backed plan deduplication. |
| `provider/plugin_usage_absent_test.go` | PluginWindowWithoutUsedIsNoReading, AWindowWithoutUsedIsNoAllowance, RoutingKnowsNoAccountThatSaidNoShare, PluginHostPassesAnAbsentUsedOn, AWindowsCountIsItsShare | Partial. `quota facts preserve absent usage, zero balance, overage, dates and reset scope` and `f1a_d2_mounted_bun_usage_projects_the_bound_account_without_credentials` cover facts and host projection. Pending router assertions distinguishing missing usage from zero and deriving share from count and limit while excluding aside and limit-only windows. |
| `provider/plugin_usage_balance_test.go` | PluginWalletBalanceIsAReading | Partial. `quota facts preserve absent usage, zero balance, overage, dates and reset scope` and `pools_and_balances` cover balance facts and allowance math. Pending Bun-to-router wallet checks for zero and positive balances, absent or invalid values, model-specific amounts and no invented used share or exhausted account. |
| `provider/plugin_usage_balance_test.go` | AllowanceLeftIsTheLeastBalance | pools_and_balances |
| `provider/plugin_usage_test.go` | PluginUsage, PluginUsageLapse | Partial. `f1a_d2_mounted_bun_usage_projects_the_bound_account_without_credentials` and `plugin_sign_in_discards_usage_started_before_definitive_request_evidence` cover mounted usage and ordering. Pending multi-account plan dates, window scopes, resets, free models, errors and model-list lapse, plus both directions of the refusal-versus-success race. |
| `provider/pool_read_test.go` | UsageReadAndReadAgain, NearCap | Partial. `f1b_key_allowance_cold_route_does_not_wait_and_ranks_by_real_windows` and `window_overrides_and_stop_before_fallback` cover routing. Pending account pool checks for last-success timestamps after failed refresh, stale or failed readings under careful mode and persistence of default, enabled and disabled cap behavior. |
| `provider/quota_asked_test.go` | AllowancesReadOnlyWhenAsked, AllowancesReadByThemselvesByDefault | Partial. `f1b_key_allowance_asked_only_reads_for_explicit_refresh_or_actual_refusal`, `f1c_asked_codex_route_uses_local_policy_without_fetching` and `f1c_asked_codex_refusal_reads_only_the_rejected_workspace_once` cover asked mode. Pending default background reads for both keys and accounts and a live toggle preserving dated cards while suppressing all unasked vendor I/O. |
| `provider/quota_count_test.go` | AllowanceCount | window_math |
| `provider/quota_deferred_test.go` | QuotaDeferredReadIsNotFailure | Partial. `f1a_d2_a_deferred_read_dates_the_old_snapshot_for_its_generation` and `f1a_d3_overlapping_quota_outcomes_respect_attempt_and_generation` cover deferred store state, denial and recovery. Pending gateway wire and F2 quota CLI checks for the deferred flag and unchanged sample date and values. |
| `provider/quota_history_background_test.go` | BackgroundLoginReadNotesQuotaHistory, BackgroundReadsNoteHistoryOnce, HistoryWriteHoldsNoWaiter | Partial. `f1a_legacy_snapshot_keeps_unmodified_rows_and_prunes_45_day_history` covers persisted history. Pending background login read test that two successful seats produce one history write and a slow write never blocks a second reader. |
| `provider/quota_history_waiter_test.go` | HistoryWriteHoldsNoReadingWaiter, CachedBatchNoteSkipsTheRead | Partial. `f1c_r4_cached_read_does_not_take_the_manual_subscription_refresh` covers overlapping cached and manual reads. Pending instrumented history I/O proving two waiters are independent of a slow write and a cached batch never opens the history file. |
| `provider/quota_notread_test.go` | KeptWindowResetSinceItsReadingIsNotFull | window_math |
| `provider/quota_refresh_order_test.go` | RefreshUsageKeepsNewerSubscription | Partial. `f1a_d3_overlapping_quota_outcomes_respect_attempt_and_generation` and `later_checkout_and_send_time_win_over_late_samples` cover ordering. Pending concurrent Usage refresh and subscription endpoint check that a late older sample cannot replace a newer card or the persisted fallback. |
| `provider/quota_span_test.go` | QuotaSpanCarriesEveryWindowField | Partial. `f1a_d2_public_fields_and_held_scope_round_trip_without_nested_credentials` covers public card fields. Pending exhaustive gateway and F2 quota CLI checks for all window fields, intentional omissions, durations and report-time reset conversion without invented timestamps. T3 owns UI-only fields. |
| `provider/reset_at_test.go` | QuotaResetAtSaved | Pending provider settings and routing check that a timezone-qualified daily reset persists, rejects invalid time text, replaces the fixed rest, computes the precise cooldown and clears cleanly. T3 owns the editor. |
| `provider/routing_test.go` | AllowanceOf | pools_and_balances |
| `provider/routing_test.go` | AllowancePace | pace_and_restart |
| `provider/routing_test.go` | AllowanceFor | window_math |
| `provider/routing_test.go` | AllowancesFirstWaits, AllowancesStaleMidRead, CopilotUsageResets | Partial. `window_math`, `pace_and_restart` and `f1a_d2_copilot_unlimited_and_live_cards_during_a_pending_refresh` cover math and Copilot readings. Pending bounded first wait and stale-mid-read account cache checks and Copilot completion reset propagation into routing. |
| `provider/served_test.go` | NoteServedInATestWritesAtOnce, NoteServedWritesBehind | `served_history` flushes explicitly. `persistence::served_has_its_own_timer` and `state::served_batches` check the timer and merged file. See [provider coverage](providers-coverage.md) for the Go test-only write and remaining 200-answer check. |
| `provider/served_test.go` | QuotasLastServed, CardsLastServed | `served_history` covers monotonic timestamps, persistence and reload. `only_successful_answers_stamp_live_kept_refresh_and_raw_cards`, `held_reports_mark_both_visible_ties_without_borrowing_a_hidden_key_time` and `cloud_plan_uses_only_enabled_keys_of_the_authorized_provider` cover response copies, ties and plan owners. Concurrent write coalescing remains a separate storage check. |
| `provider/signin_revoked_test.go` | SignInRevokedWords | Partial. `revoked_usage_rechecks_once_and_excludes_the_rejected_credential`, `revoked_exchange_is_persisted_and_secrets_stay_private` and `plugin_sign_in_discards_usage_started_before_definitive_request_evidence` cover refusal evidence. Pending shared status and wording matrix, same-seat sibling credentials, clearing on valid success or changed sign-in, and T3 signed-out row checks. |
| `provider/signin_usage_afresh_test.go` | CodexSignInAgainReadsUsageAfresh | Pending Codex end-to-end check that signing back into the same seat after a vendor 401 discards old usage and fetches a fresh observation before reporting the replacement account. |
| `provider/stepfun_plan_test.go` | ReadStepPlan | Partial. `f1b_missing_cloud_credentials_and_legacy_stepfun_session_are_isolated` covers saved-session isolation. Pending legacy web parser cases for five-hour and weekly timestamps, nonresetting monthly credits and absent packs, plus anonymous rejection, early renewal writeback, changed identity and sign-out. T3 owns bookmarklet import. |
| `provider/stepfun_usage_test.go` | ReadStepPlanUsage | Partial. `f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset` checks the Step key endpoint and one window. Pending key and session checks for plan expiry, credit packs, missing windows, partial responses, refusal versus no plan and correct source selection without extra reads. |
| `provider/sub2api_usage_test.go` | Sub2APIKeyLimitsOnItsCard, KeyAllowanceNeverWaits, KeyAllowanceFailedReadKeepsLast, KeyAllowanceForgottenMidRead, KeyAllowanceStaleMidRead, KeyAllowanceSeededFromItsCard, KeyAllowancePerKeyAndForgotten, KeyAllowanceRenewed | Partial. `f1b_wallet_refresh_reads_sub2api_and_restarts_from_kept_card`, `f1b_key_allowance_cold_route_does_not_wait_and_ranks_by_real_windows` and `f1b_key_allowance_refusal_queues_one_read_and_discards_the_inflight_sample` cover card reuse and nonblocking routing. Pending daily and weekly counts, idle and zero-limit shapes, failed and stale reads, per-key forget during a read and renewal notices. |
| `provider/subscription_usage_test.go` | CodexQuotaUsesProviderWindowDuration | Partial. `limits_heard` checks event and header durations. Pending full Codex usage-to-card check that provider-supplied seconds select five-hour, weekly and generic names and retain the original percentage. |
| `provider/switch_only_test.go` | CodexSwitchOnlyStillSwitchesTheSignIn, SwitchOnlyMovesASignInKeptOnOne | Partial. `direct_disabled_explanations_and_automatic_group_survive_switch_only` and `switch_only_exposes_active_seat_and_keeps_corrupt_home_unchanged` cover channel and Claude account visibility. Pending Codex and Claude local switches in switch-only mode, persisted preference through repeated switches, keep-first and named-seat override, and read suppression for ineligible seats. |
| `provider/warm_now_test.go` | WarmNowSendsTheScheduledWarmUp | Partial. `maintenance_rechecks_settings_and_recovers_from_unknown_and_full_windows` covers scheduled Codex warm-up. Pending manual Codex and Claude warm-up checks for selecting the requested account, matching the scheduled request or isolated CLI invocation, returning vendor refusal and skipping absent or unsupported seats. T3 owns the manual action. |
| `provider/window_pace_test.go` | WindowPace | pace_and_restart |
| `provider/workbuddy_runs_out_test.go` | WorkBuddyCreditsRunOutForRouting | pools_and_balances |
| `provider/zhipu_two_keys_test.go` | ZhipuSecondKeyKeepsItsCard | Partial. `f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset` checks Zhipu parsing and `f1a_d3_kept_key_cards_require_both_digest_and_legacy_name` covers cache identity. Pending two-key restart fixture in which the second key retains its own card on throttling, surfaces a genuine error and remains absent if never read. |
| `routes/drain_test.go` | DrainStaysOnTheNextWhenTheFirstRenews, DrainStaysThroughARateLimit | 5b (strategy, queues and ranking) |
| `routes/routes_test.go` | Weighted | 5b (strategy, queues and ranking) |
