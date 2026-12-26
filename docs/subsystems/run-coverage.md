# Request runner and 0.1.17 crosswalk

## Call order (5d-5a implementation plan)

1. `chat::infer`, `chat::turn` (also each socket turn), `messages`, `gemini` and `interactions` produce one `Ask`. `Purpose::Count` shares planning, preparation and send, with a local estimate where applicable and no generation accounting. The CLI input decoder validates the existing `--config` syntax and converts it to `ProviderSet`. Discovery reads `catalog::Snapshot`. Remove the temporary Catalog and single-provider lookup in the cutover commit.
2. `run::serve` pins one generation, directory and outbound client set. `Session::identify` uses original headers and the parsed conversation. `tool_loop::detect` precedes any vendor call. `resolve` identifies the target without rotating. `planning::readings` refreshes account readings and provider budget status. The account usage reader belongs to the account host (T2), with a bounded refresh before planning for careful caps. 7-2 supplies the authenticated identity. Never infer a key ID from a caller-controlled label.
3. `planning::select` calls `plan` in Peek, then Advance. Resolve each `Need` outside the scheduler lock from the previous rule, filtered context and a request-wide classifier budget. Route the internal call with the same snapshot and access scope without recursive classification. Repeat even on a new Need in Advance. Apply image, sealed task and checkpoint eligibility before pin, with sealing evidence supplied by 3c. Only successful Advance can create an opening. An opening guard owns `routing_key` from then until remember or release, including cancellation and candidate preparation errors.
4. `order::next` refreshes rests, skips held tails and tries a ready alternative if a lane is full. `run::attempt` reserves provider budget and acquires concurrency and RPM admission. `prepare` uses the selected key and endpoint, combines requested, rule and classifier effort, and chooses the outward model. `send` uses the pinned client's `send_until` across DNS to headers. Retire before a regional retry. Reset the body silence deadline on each chunk at 30 minutes (gateway.go translatedQuietLongest, including long silent reasoning). The old 60 second upload stall timer has no reqwest equivalent.
5. `hold` examines uncommitted replies. `outcome` passes the original status, headers and body to `outage::classify`, records rests under the same short lock, and filters passing delays. `order` owns same-member ordering, undo of matching refusals, limited retries, deferred unlisted and small batches and preservation of earlier non-quota errors. `deliver` uses the existing translation and continuation codecs. The native Chat observer decodes the top-level model and usage fields, retains at most 8 MiB per request and releases its capture on overflow. No plan or exclusion rows enter the error envelope.
6. `record` ends trace attempts and records usage. On success refresh all candidate rests before `stands_in`, call `success`, `Served::note`, `remember` and each `rule_answered`. A dropped body marks disconnect and releases all guards. The listener owns bounded trace, affinity, classifier, scheduler and admission state across generations. Request-local queues and fingerprints are bounded by plan size and retry counts.
7. Startup loads both outage tables before creating the single writer per data directory. Fail closed on load errors. ProbeQueue lives with RestTable, claims at most the available slots, returns cancelled work and discards stale jobs. Shutdown drains requests and probe tasks, flushes affinity and accounting, then awaits the writer and reports errors.

## Accounting decision before implementation

One blocking worker owns the ledger, its borrowed `Limiter` and reservations indexed by live request and attempt IDs. Reserve the authenticated key and issuer together once. Reserve a separate provider ticket for each attempt, even if the list of limits is empty. On a paid handoff, `provider.settle(&handed_call, None)` commits a row carrying both key IDs and releases only the provider ticket. The original key reservation remains live. Drop an unpaid provider ticket. On final completion `key.settle(&call, Some(&mut provider))` commits the total try count and removes both holds atomically. Retry settlement with the same objects. Never append the same row separately. Cancellation returns outstanding tickets and shutdown drains the worker.

## Failure checklist and test destinations

The cases below name test targets. The second segment owns the policy checks explicitly marked 5d-5b. Its entry points are exhaustion of the order, eligibility before a delay, offline attribution before classification, the peer send boundary and final error encoding after cooldown.

| # | Old behavior | Target |
|---|---|---|
| 1 | safety refusal promotes mates without rest | run, safety |
| 2 | prompt refusal demotes mates without rest or passing delay | run, prompt |
| 3 | overflow excludes short windows, 413 only excludes this member | run, context |
| 4 | response protection skips the entire provider | run, protection |
| 5 | region gets one fresh connection | run, region |
| 6 | matching 403 or recently successful provider's identical 5xx undo the first rest | run, alike |
| 7 | overload attempts bounded, held last returns delay | run, overload |
| 8 | quota and timed tails bypass transport | run, held |
| 9 | preserve a useful error before a quota failure | run, earlier |
| 10 | cancellation records departure without rest | run, disconnect |
| 11 | one transient retry on a kept, non-strict lane | run, kept |
| 12 | exhaustion starts each member's patience window | run, exhaustion and delayed candidates |
| 13 | quiet clients cannot afford a wait | run, Responses silence before and after comments |
| 14 | listed credentials before unlisted | run, unlisted |
| 15 | use the full vendor delay for rest | run, client-only cap |
| 16 | retain a distant reset for final error encoding | run and responses_socket, end-turn rewrite |
| 17 | first token timeout is slow only | run, slow |
| 18 | internal headers never cross either edge | run, headers |

## Executable checks and ownership

The names below are filters for `cargo test --locked -p moepie-unit-tests --test run -- <filter>`. Every call through `Rig::post` checks the downstream header boundary. The fake vendor also rejects private request headers.

| Checklist | Filters |
|---|---|
| 1, 2, 4 | `safety_prompt_protection_region_and_context_order`, `demoting_mates` |
| 3, 5 | `overflow_skips_small_windows`, `region_is_retried_once` |
| 6 | `alike_forbidden`, `same_server_error` |
| 7, 8, 9 | `exhausted_overload`, `held_tails`, `overload_is_bounded`, `last_overload_answers`, `sent_failure_uses_earliest`, `sent_failure_preserves_vendor` |
| 10, 11 | `disconnect_releases`, `kept_lane` |
| 12, 13 | `round_waits`, `budget_expires`, `overload_obeys`, `comment_commits`, `responses_declines`, `cancellation_during_pause`, `drain_interrupts` |
| 14 | `unlisted_only`, `unlisted_after`, `unlisted_not_opened`, `sole_listed`, `resort_waits`, `resort_rechecks` |
| 15, 16 | `held_tails`, `quota_rest_in_minutes`, `cap_changes`, `reset_threshold`, `distant_reset`, `millisecond_and_date`, `reset_keeps` |
| 17, 18 | `slow_headers`, `slow_starts`, `last_lane`, `naming_header`, `four_clients` |

`eligibility_filters` checks the image capability and the host's sealed-task and checkpoint vetoes before pinning. The host owns reading those two forms of evidence. `intent_reenters`, `fixed_member_effort`, `explicit_effort` and `repeated_tool_results` cover classification, effort and preflight rejection. `settlement_of_paid_refusal`, `paid_handoff`, `stream_timing`, `queued_lane`, `fifty_requests`, `restart_preserves`, `cancelled_and_stale` and `refresh_pins` check leases, delivery, recovery and shutdown. `different_gateway_keys` checks continuation isolation. The explicit configuration path uses memory-only services and refuses redirects. The persistent server host calls `Running::with_host` once per directory and drains HTTP and socket turns before `shutdown`.

Each listener retains one current frame. Older frames survive only for the requests using them. The billing worker indexes leases by a monotonically increasing ID, with 4096 permits shared by reads and tickets. A lease returns through the same FIFO on settlement or drop. The worker checks for outstanding tickets on shutdown. Each request has a finite candidate queue, a single deferred batch per kind, one region retry per provider and model, and one retained-lane retry. The outage table owns pending probes under its own lock. The worker claims only available slots and checks the original deadline before applying a result.

`provider_fallback_matches_the_ten_reference_statuses` replays `baseline/policy.rs::fallback` through provider settings, since the CLI fixture decoder rejects a `fallback` field. It checks status and message for 400, both credentials and model names for 401, 402, 403, 404, 429, 500, 502, 503 and 529, and the next request after a bare 429. The original reference assertions remain unchanged.

`kept_lane_records_a_substitute` checks the saved answer after both accounts of the first member enter cooldown during the same request. `native_chat` checks the difference between a safety stop with and without a successor, a large rejection before quota, and the delivery of a 70,000-byte prefix before EOF. It also checks late accounting on a 7 MiB reply and status 499 on cancellation. The final native Chat lane hands successful JSON to the incremental codec after its 64 KiB preview. A failed HTTP status or named status still needs classification, and a lane with a successor can still switch before delivery.

The two ignored memory cases run in fresh processes with `MOEPIE_TEST_PARALLEL=1` and `4`. `memory::long_session` uses 1024 messages with IDs and 4096 bytes of text each, with `MOEPIE_TEST_PLAIN` as a copy-only control. The normal run checks byte equality for both hosts. `memory::large_replies` consumes 7 MiB Chat replies through loopback and checks stored usage. Process peaks include the fake vendor, client and allocator.

## Caller guard integration

`access.rs` carries `Caller.agent`, the verified identity, the validated trail and the relay headers into the request's `Gateway` clone, including for upgrades. `guarded_trail` exercises the four protocol errors and the 31/32 hop boundary. `guarded_socket` checks that both turns start with the same incoming hops. `caller_drives_routing_pauses_and_member_names` checks route and pause rules plus Claude and Codex `member_model` exemptions. `stream_ends_before_the_last_save_including_usage_and_rests` checks `busy().codex` and the recorded agent and key ID. A subagent ID belongs only to the subagent field. A classifier inherits account restrictions, blocked providers and both key budgets, even though the group picks the model.

## Settlement, waiting and review fixes (5d-5b)

Failed settlements retain the call, both reservations and a permit from the same 4096-slot pool. The worker tries one transaction at a time with a 25 ms lock timeout. It retries pending calls before granting another reservation. Each key or provider reservation waits in FIFO order for up to five seconds, the same retry budget as the direct writer at close. A dropped receiver cancels the waiter. `locks::brief_write_lock`, `write_lock_has_one_deadline` and `corrupted_hold_table` distinguish contention from corruption. `immediate_shutdown_retries_fifty` holds the database write lock during shutdown. Reservations drain through second 22 of the 30-second storage timeout, leaving five seconds for the direct writer and three for I/O and joins. `ledger::retry_keeps`, `locked_writer_denies`, `final_attempt_reports` and `cancelled_stream_retries` check recovery, uncapped writes and shutdown errors. An invalid provider budget makes that provider ineligible. Classifier requests inherit account restrictions and reserve against the caller's limits. `scoped_classifier` checks both conditions, including a key with room for one request.

`run::order` remembers distinct attempted credential and model pairs until the request ends. On a final overload or 429 it keeps an explicit upstream delay. Without one, it computes the earliest ask time across those pairs, provided all are resting (`fallback.go` `soonestBack`). On a replan that only encounters cooling lanes, `last_overload_answers` checks the current remaining delay rounded up. Version 0.1.17 repeated the upstream explanation after such a wait. Moepie intentionally returns `all routes temporarily unavailable` to both ordinary and restricted callers so a shared cooldown cannot disclose another request’s upstream details.

`quiet_keepalive_test.go` covers waiting before headers, switching while silent, comments on held and passing streams, protocol exclusions and the five-minute cutoff. See `gateway_wait::headers`, `run::waiting`, `run::patience` and `hold`. A single `hold::Comments` shares the last successful write across admission, header waits, backoff and response reads. It sends after three seconds and every five seconds while held, with a one-item channel. Only upstream silence cuts off these comments after five minutes. Responses keeps its separate four-minute release and retry decisions. `shutdown::drain_refuses_new_work` checks that pending keys own a final record and drain is distinct from exhaustion.

`run::patience` holds at most one busy entry per candidate and effort and counts overloads by credential and model. It tries ready lanes before delayed ordinary lanes and carries delayed overloads into later rounds. `deferred_non_overload` checks both ordering and whole-second rounding. The limit is 12 rounds within each member's patience window, measured from first exhaustion. It releases reservations and admission before waiting and reacquires them before sending. Disconnect or drain ends the wait. All entries die with the request. `kept_retry` covers a separate short retry. `run::order` keeps unsupported members only for the current plan. `unlisted_precedes`, `checkpoint_does`, `full_queue` and `last_resort` check when the three kinds of fallback may run.

`compacting_test.go` CompactRuleWords and RuleCompact map to `compact_rule` for header and prompt matching and owner preservation. `image_input_test.go` TextOnlyModelOmitsHistoricalImages and TextOnlyModelOmitsToolImages map to `only_text_lanes` and `tool_images`. AnthropicTextOnlyToolResultImage and GeminiTextOnlyBodyKeepsNonImageFileData map to `wire_examples`. KnownTextOnlyModelRejectsImagesBeforeUpstream maps to `eligibility_filters` and `native_handles`. Capability discovery and image description belong to their respective hosts. `fit_fixed`, `native_gemini`, `count_honors`, `count_switches` and `local_count` check effort and count forwarding against the Go request path.

## First reply errors

`run::first_error` follows `streamless_member_test.go` for a translated error returned as a whole JSON object. Both buffered and streaming callers move to another lane if possible. Neither a short retry nor a later patience round repeats the same failure. The gateway still accepts valid whole JSON answers in translation, as covered by `translation::errors`. Native error envelopes and real SSE failures can retry. HTTP 200 does not supply the delay for that retry. `translation::gemini::endings` checks `continuation_test.go` with one assistant prefill, an echoed prefix, and both refusal wordings.

## Account routing and compaction

`run::account::outage` checks the prompt refusal in `TestAntigravityTurnedAwayRestsNobody`, the disabled account in `TestAntigravitySuspendedRestsAsDisabled`, and the model scope of a missing Google model or shared pool limit. The same suite checks Codex effort changes within a thread and distinguishes a failed login refresh from a slow first token. The account adapter supplies the vendor from the credential. Configured HTTP endpoints still use their host.

`run::account::backend` covers `TestCodexNativeCompactionPoolFailover` and `TestCodexCompactKeepsFailingIsHeld`. A reported checkpoint error reaches the ordinary correction and routing logic. A summary retry that loses its route can return a local summary and still counts toward the failure limit. `run::first_error` checks the delay headers on both sides of the first visible content. `run::review` includes skipped cooling lanes in the earliest retry time, and `run::edges` applies `OwnQuotaRest` to fixed offsets, local time and invalid settings.

## Client and transport policy (5d-5b)

`run::planning` reserves key and issuer together at entry and again after waiting. `limits::key_refusal`, `key_ledger_unavailable` and `paid_attempt_exhausts` distinguish 429 from 503, including restricted callers. `count_does_not_reserve`, `load_only` and `responses_socket_checks` cover count, load, warmup and repeated generation. `paid_wait_writes` checks the final record after a paid handoff, including cancellation. `direct_shutdown` accounts for unlimited requests while the writer drains.

`run::reset` uses the capped delay for the final client error. The outage table retains the original vendor delay. The HTTP error carries at most the filtered plan and reset fields, or the typed Google retry delay. `run::offline` keeps a last response timestamp and one five-second sample per listener. A recent response suppresses checks for 15 seconds. At most three distinct direct public endpoints from the pinned configuration are checked concurrently, each for up to two seconds. Proxies and HTTP rejections remain separate.

`run::peer` rejects returning or overlong trails and appends one random listener ID only on a remote dispatch. `only_peers_decline_same_origin_redirects` and `peer_deadline_returns_the_original_redirect` check that even a same-origin 307 reaches gateway policy intact. Ordinary providers retain their same-origin redirect handling. The guard supplies the validated hops, outbound headers and caller through `Gateway::with_caller`. `run::wire` selects the requested name, member ID or vendor name. The first comment commits the then-current member headers. Restricted callers get the requested name without those headers. `completion` captures the first vendor model of up to 1024 bytes before rewriting. Native streams can retain changing names. Translation uses the upstream request name until it observes a vendor model.

## Go tests (prefix Test omitted)

- `fallback_test.go` FallbackWhenOutOfQuota, FallbackRestsTheFailedProvider, LastFallbackErrorReachesTheAgent, SeveralKeysOnTakeOverFromEachOther and ModelNotInPlanRestsTheModelNotTheKey map to run held, earlier, unlisted and overload. NoFallbackForOtherErrors maps to exhaustion. EscapedWordsReadByTheOtherDeciders and EscapedWordsReadByEveryDecider use the outage reply suite. KeysMadeForOneProtocol uses plan and preparation. SubscriptionAccountsTakeOver and ClaudeAccountsTakeOver require the 3c account backend and T2 login adapters.
- `gateway_test.go` AnthropicClientFallsBackFromChatToResponses, ChatClientFallsBackToResponses, ChineseRefusalFallsBackToResponses, ResponsesClientFallsBackToChat, AnthropicClientFallsBackPastOpenCodeFormats, AnthropicClientFallsBackPastCopilotNoEndpoints and WrongEndpoint need 5d-6 same-lane repairs. AnthropicClientChatUpstream, ChatClientAnthropicUpstream, ResponsesClientChatUpstream, GeminiClientChatUpstream, PassthroughRewritesModel, ErrorsAndUnknownModel, ModelsList, HangUpAfterTheLastEvent, RequestValidationBeforeRouting, GeminiRequestValidation and RequestValidationPreservesPayload use gateway conformance and protocol coverage. ModelsListContext, ModelsListReasoning and ModelListSaysWhichAPI belong to discovery (7-5). CodexAccountUpstream belongs to 3c. ConversationID, SessionOf and OpenCodeGetsConversationSession map to session coverage. UsableOrder maps to routing and plan. UsagePromptCountsCacheWrites maps to usage coverage.
- `gateway_test.go` ChatPassthroughSendsDeveloperAsSystem, AnthropicPassthroughTurnsThinkingOffUnlessAsked, AnthropicPassthroughModelThatAlwaysThinks, AnthropicPassthroughDashScopeThinkingRestricted and AnthropicEffortWithoutThinking use quirks coverage. AnthropicPassthroughAlwaysThinksInChinese, AnthropicPassthroughMiniMaxArkThinkingOffRefused, AnthropicPassthroughKimiThinkingOffRefused, AnthropicPassthroughAlwaysThinksInEscapedChinese, OpenRouterMandatoryReasoningRetries, PassthroughEffortNoneRefused, PassthroughMinimalRefusedNoneTaken and OtherOffNamed require 5d-6 learned refusals.
- `member_test.go` ReplyNamesMember, ReplyNamesAskedModel and GeminiReplyNamesAskedModel map to `member_headers`, `translated_member_setting`, `actual_vendor_name` and `native_names`. MemberLine and MemberLines map to `vendor_keeps_late`, `vendor_survives_translation` and native protocol reply tests.
- `patience_test.go` PatienceIsUsedUp and ReplanRoundsOutlastPatience map to `budget_expires`, `round_waits` and `responses_quiet_time`. `offline_test.go` OfflineRestsNobody maps to `offline_rests`, `no_interface`, `reachable_peer` and `proxy_failure`. `remote_magpie_test.go` RemoteMagpieNativeAPI maps to `only_peers`, `malformed_trails` and `loop_response` for forwarding and loop detection. The account adapter owns remote account login.
- `retry_after_cap_test.go` RetryAfterCapBoundsTheAgentWait, RetryAfterCapLeavesTheRestWhole and RetryAfterCapBoundsTheVendorsOwn map to `cap_changes`. RetryAfterGoesOutWholeByDefault maps to `distant_reset` and `millisecond_and_date`.
- `far_reset_test.go` EveryAccountCappedEndsCodexTurn and FarResetEndsTheTurnInEveryProtocol map to `distant_reset_ends_all_four_protocols`. FarResetKeepsWhatItCantSayBetter and PromoWords map to `reset_threshold` and `reset_keeps`. FarResetEndsCodexSocketTurn maps to `responses_socket::distant_reset`.
- `key_limit_test.go` KeyLimitRefusesBeforeUpstream maps to `limits::key_refusal`. The budget suite owns overlapping holds and reset windows. The API adapters own model extraction for counts and load-only calls.
