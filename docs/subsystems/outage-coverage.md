# Outage and allowance coverage

Reference `53919f2f82` (0.1.17), paths relative to `internal/`. The index names the Rust test for the pure rule or state transition. A mixed gateway test also exercises delivery, account selection or retries in 5d. A mixed provider test also exercises real readings, refresh or card assembly in T2-5. Those parts remain with their owners. The source scan includes adjacent tests that mention the same terms.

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
| `gateway/routing.go` | `init`, `allowance` | T2-5 (reading, refreshing and displaying quotas) |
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
| `provider/routing.go` | `Unwaited`, `Allowances` | T2-5 (reading, refreshing and displaying quotas) |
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
| `provider/served.go` | `withServed`, `at`, `cardsServed` | T2-5 (resolve card labels to key IDs and mark the most recent card) |

## Tests

Each row lists the matched Go test functions without the `Test` prefix. Rust tests live in `tests/unit-rust/tests/allowance.rs`, `outage.rs` and `outage/{blame,cases,edges,persistence,pressure,redaction,relay,replies,state}.rs`. A test name identifies a representative assertion for that rule. The route runner in 5d owns request fingerprinting, hold decisions and protocol-specific delivery. The account adapters in T2-5 own reading windows and applying them to quota cards.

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
| `gateway/claude_ratelimit_headers_test.go` | ClaudeSubscriptionReplySaysTheAllowance, ClaudeAllowanceHeadersThroughTheGateway | T2-5 (reading, refreshing and displaying quotas) |
| `gateway/claude_room_test.go` | ClaudeRoomFullIs503, ClaudeNoRoomPassesOnAndRestsNobody | `blame::a_full_claude_process_pool_rests_nobody` covers classification. Skipping other Claude accounts belongs to 5d-5. Process admission, eviction and memory limits belong to the Claude bridge. |
| `gateway/claude_renewed_test.go` | ClaudeAccountBackOnceItsWindowRenews | rest_lifecycle |
| `gateway/claude_signin_test.go` | ClaudeSignInNotToldItsSignInFailed | 5d (route selection, retries and stream delivery) |
| `gateway/claude_subscription_test.go` | ClaudeLimits | T2-5 (reading, refreshing and displaying quotas) |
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
| `gateway/codex_limits_test.go` | CodexReplyHoldsTheCap, CodexLimitsHeard | T2-5 (reading, refreshing and displaying quotas) |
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
| `gateway/quotas_remote_test.go` | RemoteMagpieShowsBackgroundReadings | T2-5 (reading, refreshing and displaying quotas) |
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
| `gateway/remote_key_limits_test.go` | RemoteMagpieKeyLimitCards, KeyLimitTellsOnlyTheCaller | T2-5 (reading, refreshing and displaying quotas) |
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
| `provider/account_caps_test.go` | CapHeld, WindowCapHeld, CapNeverSpendsACodexReset, CodexSwitchedAtCap | T2-5 (reading, refreshing and displaying quotas) |
| `provider/account_plan_allowance_test.go` | AccountPlanKeyAllowance, StepPlanKeyAllowance | T2-5 (reading, refreshing and displaying quotas) |
| `provider/account_settings_test.go` | AccountSettingsKept | T2-5 (reading, refreshing and displaying quotas) |
| `provider/agy_usage_test.go` | AgyUsageQuota | T2-5 (reading, refreshing and displaying quotas) |
| `provider/allowance_await_test.go` | ResetAllowanceKnownAtOnce | T2-5 (reading, refreshing and displaying quotas) |
| `provider/allowance_fullest_test.go` | FullestRenewsWithTheShare | window_math |
| `provider/allowance_last_test.go` | AllowancesBeforeFirstReading, UnwaitedAllowancesDontWait | T2-5 (reading, refreshing and displaying quotas) |
| `provider/allowance_pooled_test.go` | AllowancePooled, PluginPoolCountsBareIDOfSizes, AllowancePooledModelNoWindowCounts | pools_and_balances |
| `provider/allowance_renewed_test.go` | ClaudeAccountToldRenewed, RenewedFrom, StartedAgain | T2-5 (reading, refreshing and displaying quotas) |
| `provider/antigravity_quota_routing_test.go` | AntigravityQuotaRoutesBaseModel | pools_and_balances |
| `provider/cards_heard_claude_test.go` | CachedCardsTellHeardClaudeLimits | T2-5 (reading, refreshing and displaying quotas) |
| `provider/cards_kept_test.go` | CachedCardsTellBackgroundReadings, CachedCardsTellKeyReadings | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_auth_test.go` | ClaudeCodeSignInLostByKind | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_limits_test.go` | NoteClaudeLimits | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_out_soon_test.go` | ClaudeRefusalInSessionReadsAtOnce, ScanClaudeLimits | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_scoped_test.go` | ClaudeWindowsModelScoped, ClaudeUsageSonnetOnly | pools_and_balances |
| `provider/claude_setup_token_test.go` | ClaudeSetupTokenSignsClaudeCodeInToNothing | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_usage_fallback_test.go` | ClaudeUsageFailureDoesNotHideAccountErrors, ClaudeUsageUnavailableAfterAccountSwitch | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_usage_saved_test.go` | RefreshSavedClaudeUsage, RefreshEveryReadsSavedClaude | T2-5 (reading, refreshing and displaying quotas) |
| `provider/claude_usage_test.go` | ClaudeResetTimeWithinItsWindow | T2-5 (reading, refreshing and displaying quotas) |
| `provider/cline_probe_test.go` | ProbeReadsTheStream | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_app_out_test.go` | CodexMayBeUsedUpReadsAtOnce, CodexReadNowSwitchesAtOnce | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_autoreset_test.go` | AutoResetUnreadableKeptAside | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_credits_test.go` | CodexCreditsBalance, RenewedAccountForgetsItsAllowance | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_expiring_test.go` | SpendExpiringCodexResetsRenewsExpiredToken, SpendExpiringCodexResets, ExpiringResetLeftAlone, ExpiringResetSpentPastAFailedRead | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_held_signed_out_test.go` | CodexHeldInOtherFolderSignedOutThenSignedInAgain | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_held_test.go` | CodexUsedUpIsWhatTheAppHolds, CodexHeldKeptOnlyTillTheReset, CodexHeldWithNoWindowUpKeptTillAFreshRead | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_homes_test.go` | CodexOtherHomeAccountReadsQuota | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_http1_test.go` | CodexBackendOwnRequestsOverHTTP1 | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_limits_test.go` | AllowancesCountFromTheReading, NoteCodexLimitsHoldsTheCap | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_price_test.go` | AutoReviewUsesSharedCatalogPrice, AutoReviewFreeOnChatGPTSignIn | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_quiet_test.go` | CodexLookReadsTheActiveAccountOnly, CodexAccountCallsGoAsCodex | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_reset_deadline_test.go` | PaceUntilAutoUsedReset, RestartsWhenHeldUp | pace_and_restart |
| `provider/codex_reset_deadline_test.go` | ResetRunsOutForRouting | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_reset_lead_test.go` | ResetLeadFollowsSetting | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_resets_test.go` | CodexResetsCounted, ConsumeCodexReset, UseCodexReset, UseCodexResetCard | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_resets_used_test.go` | ResetUsesKept | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_signed_out_test.go` | CodexUsageRevokedRefreshedFirst | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_signin_gone_test.go` | CodexRefreshGoneRule | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_switch_back_test.go` | CodexSwitchedBackWhenItHasRoom | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_switch_order_test.go` | CodexLoginOrderedAndKept | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_switch_test.go` | CodexSwitchedWhenUsedUp, CodexHeldAccountSwitchedUnderTheShare | T2-5 (reading, refreshing and displaying quotas) |
| `provider/codex_warmup_test.go` | CodexWarmRequest | T2-5 (reading, refreshing and displaying quotas) |
| `provider/copilot_lapsed_test.go` | CopilotEditorRefusedSignsOut | T2-5 (reading, refreshing and displaying quotas) |
| `provider/copilot_usage_test.go` | CopilotUsageReadsEverySeat | T2-5 (reading, refreshing and displaying quotas) |
| `provider/credits_daily_shapes_test.go` | CreditWindowShapes | T2-5 (reading, refreshing and displaying quotas) |
| `provider/discovery_test.go` | AccountDiscoveryOffReadsNoSignIn | T2-5 (reading, refreshing and displaying quotas) |
| `provider/five_hours_alone_test.go` | FiveHoursAlone | pace_and_restart |
| `provider/google_test.go` | AntigravityQuotaPools, AntigravityQuotaModelApartFromGroup, AntigravityQuotaModelsReadAsGroupWeek | T2-5 (reading, refreshing and displaying quotas) |
| `provider/keep_login_as_test.go` | KeepLoginAsChosen | T2-5 (reading, refreshing and displaying quotas) |
| `provider/key_allowance_started_test.go` | KeyAllowanceElapsedResetStartsAgain | T2-5 (reading, refreshing and displaying quotas) |
| `provider/logins_inuse_test.go` | InUseOf, InUseOfFollowsGatewayWhenSpent, LoginRoom | T2-5 (reading, refreshing and displaying quotas) |
| `provider/logins_on_test.go` | LoginUsageEachAccount, LoginUsageMixedCache, SubscriptionUsageEachAccount, LoginUsageSharedWithUsagePage, LoginUsageReadOnceAtATime | T2-5 (reading, refreshing and displaying quotas) |
| `provider/models_perkey_test.go` | KeyWithNoListStillServes | T2-5 (reading, refreshing and displaying quotas) |
| `provider/models_test.go` | OffKeyIsNotFetched | T2-5 (reading, refreshing and displaying quotas) |
| `provider/month_reach_test.go` | MonthOutOfReachRanksByWeek | pace_and_restart |
| `provider/ollama_usage_test.go` | ReadOllamaBalance, ReadOllamaBalanceMissing, OllamaCloudCards, ReadOllamaLegacyPlan | T2-5 (reading, refreshing and displaying quotas) |
| `provider/plan_key_allowance_test.go` | PlanKeyAllowance | T2-5 (reading, refreshing and displaying quotas) |
| `provider/plan_refresh_test.go` | CodexPlanRefreshPersistsAndSurvivesRememberLogins | T2-5 (reading, refreshing and displaying quotas) |
| `provider/planquota_test.go` | ReadOpenCodeGo, PlanQuotas, ReadKimiCode, PlanQuotasKimiCodeMonthEveryRoute | T2-5 (reading, refreshing and displaying quotas) |
| `provider/plugin_usage_absent_test.go` | PluginWindowWithoutUsedIsNoReading, AWindowWithoutUsedIsNoAllowance, RoutingKnowsNoAccountThatSaidNoShare, PluginHostPassesAnAbsentUsedOn, AWindowsCountIsItsShare | T2-5 (reading, refreshing and displaying quotas) |
| `provider/plugin_usage_balance_test.go` | PluginWalletBalanceIsAReading | T2-5 (reading, refreshing and displaying quotas) |
| `provider/plugin_usage_balance_test.go` | AllowanceLeftIsTheLeastBalance | pools_and_balances |
| `provider/plugin_usage_test.go` | PluginUsage, PluginUsageLapse | T2-5 (reading, refreshing and displaying quotas) |
| `provider/pool_read_test.go` | UsageReadAndReadAgain, NearCap | T2-5 (reading, refreshing and displaying quotas) |
| `provider/quota_asked_test.go` | AllowancesReadOnlyWhenAsked, AllowancesReadByThemselvesByDefault | T2-5 (reading, refreshing and displaying quotas) |
| `provider/quota_count_test.go` | AllowanceCount | window_math |
| `provider/quota_deferred_test.go` | QuotaDeferredReadIsNotFailure | T2-5 (reading, refreshing and displaying quotas) |
| `provider/quota_history_background_test.go` | BackgroundLoginReadNotesQuotaHistory, BackgroundReadsNoteHistoryOnce, HistoryWriteHoldsNoWaiter | T2-5 (reading, refreshing and displaying quotas) |
| `provider/quota_history_waiter_test.go` | HistoryWriteHoldsNoReadingWaiter, CachedBatchNoteSkipsTheRead | T2-5 (reading, refreshing and displaying quotas) |
| `provider/quota_notread_test.go` | KeptWindowResetSinceItsReadingIsNotFull | window_math |
| `provider/quota_refresh_order_test.go` | RefreshUsageKeepsNewerSubscription | T2-5 (reading, refreshing and displaying quotas) |
| `provider/quota_span_test.go` | QuotaSpanCarriesEveryWindowField | T2-5 (reading, refreshing and displaying quotas) |
| `provider/reset_at_test.go` | QuotaResetAtSaved | T2-5 (reading, refreshing and displaying quotas) |
| `provider/routing_test.go` | AllowanceOf | pools_and_balances |
| `provider/routing_test.go` | AllowancePace | pace_and_restart |
| `provider/routing_test.go` | AllowanceFor | window_math |
| `provider/routing_test.go` | AllowancesFirstWaits, AllowancesStaleMidRead, CopilotUsageResets | T2-5 (reading, refreshing and displaying quotas) |
| `provider/served_test.go` | NoteServedInATestWritesAtOnce, NoteServedWritesBehind | served_history |
| `provider/served_test.go` | QuotasLastServed, CardsLastServed | T2-5 (attach times to plan and balance cards) |
| `provider/signin_revoked_test.go` | SignInRevokedWords | T2-5 (reading, refreshing and displaying quotas) |
| `provider/signin_usage_afresh_test.go` | CodexSignInAgainReadsUsageAfresh | T2-5 (reading, refreshing and displaying quotas) |
| `provider/stepfun_plan_test.go` | ReadStepPlan | T2-5 (reading, refreshing and displaying quotas) |
| `provider/stepfun_usage_test.go` | ReadStepPlanUsage | T2-5 (reading, refreshing and displaying quotas) |
| `provider/sub2api_usage_test.go` | Sub2APIKeyLimitsOnItsCard, KeyAllowanceNeverWaits, KeyAllowanceFailedReadKeepsLast, KeyAllowanceForgottenMidRead, KeyAllowanceStaleMidRead, KeyAllowanceSeededFromItsCard, KeyAllowancePerKeyAndForgotten, KeyAllowanceRenewed | T2-5 (reading, refreshing and displaying quotas) |
| `provider/subscription_usage_test.go` | CodexQuotaUsesProviderWindowDuration | T2-5 (reading, refreshing and displaying quotas) |
| `provider/switch_only_test.go` | CodexSwitchOnlyStillSwitchesTheSignIn, SwitchOnlyMovesASignInKeptOnOne | T2-5 (reading, refreshing and displaying quotas) |
| `provider/warm_now_test.go` | WarmNowSendsTheScheduledWarmUp | T2-5 (reading, refreshing and displaying quotas) |
| `provider/window_pace_test.go` | WindowPace | pace_and_restart |
| `provider/workbuddy_runs_out_test.go` | WorkBuddyCreditsRunOutForRouting | pools_and_balances |
| `provider/zhipu_two_keys_test.go` | ZhipuSecondKeyKeepsItsCard | T2-5 (reading, refreshing and displaying quotas) |
| `routes/drain_test.go` | DrainStaysOnTheNextWhenTheFirstRenews, DrainStaysThroughARateLimit | 5b (strategy, queues and ranking) |
| `routes/routes_test.go` | Weighted | 5b (strategy, queues and ranking) |
