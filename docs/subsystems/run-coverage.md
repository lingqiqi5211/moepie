# Request runner and 0.1.17 crosswalk

## Call order (5d-5a implementation plan)

1. `chat::infer`, `chat::turn` (also each socket turn), `messages`, `gemini` and `interactions` produce one `Ask`. `Purpose::Count` shares planning, preparation and send, with a local estimate where applicable and no generation accounting. The CLI input decoder validates the existing `--config` syntax and converts it to `ProviderSet`. Discovery reads `catalog::Snapshot`. Remove the temporary Catalog and single-provider lookup in the cutover commit.
2. `run::serve` pins one generation, directory and outbound client set. `Session::identify` uses original headers and the parsed conversation. `tool_loop::detect` precedes any vendor call. `resolve` identifies the target without rotating. `planning::readings` refreshes account readings and provider budget status. The account usage reader belongs to the account host (T2), with a bounded refresh before planning for careful caps. 7-2 supplies the authenticated identity. Never infer a key ID from a caller-controlled label.
3. `planning::select` calls `plan` in Peek, then Advance. Resolve each `Need` outside the scheduler lock from the previous rule, filtered context and a request-wide classifier budget. Route the internal call with the same snapshot and access scope without recursive classification. Repeat even on a new Need in Advance. Apply image, sealed task and checkpoint eligibility before pin, with sealing evidence supplied by 3c. Only successful Advance can create an opening. An opening guard owns `routing_key` from then until remember or release, including cancellation and candidate preparation errors.
4. `order::next` refreshes rests, skips held tails and tries a ready alternative if a lane is full. `run::attempt` reserves provider budget and acquires concurrency and RPM admission. `prepare` uses the selected key and endpoint, combines requested, rule and classifier effort, and chooses the outward model. `send` uses the pinned client's `send_until` across DNS to headers. Retire before a regional retry. Reset the body silence deadline on each chunk at 30 minutes (gateway.go translatedQuietLongest, including long silent reasoning). The old 60 second upload stall timer has no reqwest equivalent.
5. `hold` examines uncommitted replies. `outcome` passes the original status, headers and body to `outage::classify`, records rests under the same short lock, and filters passing delays. `order` owns same-member ordering, undo of matching refusals, limited retries, deferred unlisted and small batches and preservation of earlier non-quota errors. `deliver` uses the existing translation and continuation codecs. The native Chat observer only decodes the usage field, retains at most 8 MiB per request and releases its capture on overflow. No plan or exclusion rows enter the error envelope.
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
| 12 | exhaustion is the start of patience | run, exhaustion boundary. Rounds and wait limits in 5d-5b |
| 13 | quiet clients cannot afford a wait | run, quiet boundary. Patience timers in 5d-5b |
| 14 | listed credentials before unlisted | run, unlisted |
| 15 | use the full vendor delay for rest | run, delay. Output cap in 5d-5b |
| 16 | retain a distant reset for final error encoding | run, reset. End-turn rewrite in 5d-5b |
| 17 | first token timeout is slow only | run, slow |
| 18 | internal headers never cross either edge | run, headers |

## Executable checks and ownership

The names below are filters for `cargo test --locked -p moepie-unit-tests --test run -- <filter>`. For 12, 13, 15 and 16 these check the input to the later policy, without claiming the policy itself. Every call through `Rig::post` checks the downstream header boundary. The fake vendor also rejects private request headers.

| Checklist | Filters |
|---|---|
| 1, 2, 4 | `safety_prompt_protection_region_and_context_order`, `demoting_mates` |
| 3, 5 | `overflow_skips_small_windows`, `region_is_retried_once` |
| 6 | `alike_forbidden`, `same_server_error` |
| 7, 8, 9 | `exhausted_overload`, `held_tails`, `overload_is_bounded` |
| 10, 11 | `disconnect_releases`, `kept_lane` |
| 12, 13 | `held_tails` (first exhaustion), `disconnect_releases` (silent downstream disappears) |
| 14 | `unlisted_only`, `small_routes` |
| 15, 16 | `held_tails`, `quota_rest_in_minutes` |
| 17, 18 | `slow_headers`, `slow_starts`, `last_lane`, `naming_header`, `four_clients` |

`eligibility_filters` checks the image capability and the host's sealed-task and checkpoint vetoes before pinning. The host owns reading those two forms of evidence. `intent_reenters`, `fixed_member_effort`, `explicit_effort` and `repeated_tool_results` cover classification, effort and preflight rejection. `settlement_of_paid_refusal`, `paid_handoff`, `stream_timing`, `queued_lane`, `fifty_requests`, `restart_preserves`, `cancelled_and_stale` and `refresh_pins` check leases, delivery, recovery and shutdown. `different_gateway_keys` checks continuation isolation. The explicit configuration path uses memory-only services and refuses redirects. The persistent server host calls `Running::with_host` once per directory and drains HTTP and socket turns before `shutdown`.

Each listener retains one current frame. Older frames survive only for the requests using them. The billing worker indexes leases by a monotonically increasing ID, with 4096 permits shared by reads and tickets. A lease returns through the same FIFO on settlement or drop. The worker checks for outstanding tickets on shutdown. Each request has a finite candidate queue, a single deferred batch per kind, one region retry per provider and model, and one retained-lane retry. The outage table owns pending probes under its own lock. The worker claims only available slots and checks the original deadline before applying a result.

`provider_fallback_matches_the_ten_reference_statuses` replays `baseline/policy.rs::fallback` through provider settings, since the CLI fixture decoder rejects a `fallback` field. It checks status and message for 400, both credentials and model names for 401, 402, 403, 404, 429, 500, 502, 503 and 529, and the next request after a bare 429. The original reference assertions remain unchanged.

`kept_lane_records_a_substitute` checks the saved answer after both accounts of the first member enter cooldown during the same request. `native_chat` checks the difference between a safety stop with and without a successor, a large rejection before quota, and the delivery of a 70,000-byte prefix before EOF. It also checks late accounting on a 7 MiB reply and status 499 on cancellation. The final native Chat lane hands successful JSON to the incremental codec after its 64 KiB preview. A failed HTTP status or named status still needs classification, and a lane with a successor can still switch before delivery.

The two ignored memory cases run in fresh processes with `MOEPIE_TEST_PARALLEL=1` and `4`. `memory::long_session` uses 1024 messages with IDs and 4096 bytes of text each, with `MOEPIE_TEST_PLAIN` as a copy-only control. The normal run checks byte equality for both hosts. `memory::large_replies` consumes 7 MiB Chat replies through loopback and checks stored usage. Process peaks include the fake vendor, client and allocator.

## Caller guard integration

Set `Gateway.caller` on the request clone from `guard/caller.rs`. Until then the caller is `api`. Verify client-specific route and pause rules, the Claude and Codex `member_model` exemptions and `busy().codex` when connecting the guard. A subagent ID belongs only to the subagent field. A classifier inherits account restrictions, blocked providers and both key budgets, even though the group picks the model.

## Follow-up plan (5d-5b)

1. `billing::work` keeps failed settlements in the original bounded ticket table. A timer and shutdown retry the same immutable call and both borrowed reservations. Uncapped calls use the existing ledger writer via `try_append`. A failed status read cannot deny unrelated uncapped providers. Cap checks still fail closed at admission. Use a short SQLite lock wait for live admissions and settlement.
2. `run::patience` collects transient failures per member, credential and effort. Start the clock at first exhaustion, release admission and both budgets before sleeping, and reacquire on retry. Reuse `hold::KeepAlive` and its quiet deadline. End waiting on disconnect or listener shutdown.
3. `run::reset` applies the configured cap only to final client headers. For a distant 429 preserve native errors where applicable and render the protocol-specific reset at the HTTP and socket boundary. `run::offline` attributes connection failures before cooldown. Check remote hops before dispatch and keep protocol model naming in the reply codecs.

## Go tests (prefix Test omitted)

- `fallback_test.go` FallbackWhenOutOfQuota, FallbackRestsTheFailedProvider, LastFallbackErrorReachesTheAgent, SeveralKeysOnTakeOverFromEachOther and ModelNotInPlanRestsTheModelNotTheKey map to run held, earlier, unlisted and overload. NoFallbackForOtherErrors maps to exhaustion. EscapedWordsReadByTheOtherDeciders and EscapedWordsReadByEveryDecider use the outage reply suite. KeysMadeForOneProtocol uses plan and preparation. SubscriptionAccountsTakeOver and ClaudeAccountsTakeOver require the 3c account backend and T2 login adapters.
- `gateway_test.go` AnthropicClientFallsBackFromChatToResponses, ChatClientFallsBackToResponses, ChineseRefusalFallsBackToResponses, ResponsesClientFallsBackToChat, AnthropicClientFallsBackPastOpenCodeFormats, AnthropicClientFallsBackPastCopilotNoEndpoints and WrongEndpoint need 5d-6 same-lane repairs. AnthropicClientChatUpstream, ChatClientAnthropicUpstream, ResponsesClientChatUpstream, GeminiClientChatUpstream, PassthroughRewritesModel, ErrorsAndUnknownModel, ModelsList, HangUpAfterTheLastEvent, RequestValidationBeforeRouting, GeminiRequestValidation and RequestValidationPreservesPayload use gateway conformance and protocol coverage. ModelsListContext, ModelsListReasoning and ModelListSaysWhichAPI belong to discovery (7-5). CodexAccountUpstream belongs to 3c. ConversationID, SessionOf and OpenCodeGetsConversationSession map to session coverage. UsableOrder maps to routing and plan. UsagePromptCountsCacheWrites maps to usage coverage.
- `gateway_test.go` ChatPassthroughSendsDeveloperAsSystem, AnthropicPassthroughTurnsThinkingOffUnlessAsked, AnthropicPassthroughModelThatAlwaysThinks, AnthropicPassthroughDashScopeThinkingRestricted and AnthropicEffortWithoutThinking use quirks coverage. AnthropicPassthroughAlwaysThinksInChinese, AnthropicPassthroughMiniMaxArkThinkingOffRefused, AnthropicPassthroughKimiThinkingOffRefused, AnthropicPassthroughAlwaysThinksInEscapedChinese, OpenRouterMandatoryReasoningRetries, PassthroughEffortNoneRefused, PassthroughMinimalRefusedNoneTaken and OtherOffNamed require 5d-6 learned refusals.
- `member_test.go` ReplyNamesMember, ReplyNamesAskedModel and GeminiReplyNamesAskedModel map to run naming. MemberLine and MemberLines stay with 5d-5b formatting.
- `patience_test.go` PatienceIsUsedUp and ReplanRoundsOutlastPatience, `offline_test.go` OfflineRestsNobody, `retry_after_cap_test.go` RetryAfterCapBoundsTheAgentWait, RetryAfterCapLeavesTheRestWhole and RetryAfterCapBoundsTheVendorsOwn and `far_reset_test.go` EveryAccountCappedEndsCodexTurn, FarResetEndsTheTurnInEveryProtocol, FarResetKeepsWhatItCantSayBetter, FarResetEndsCodexSocketTurn and PromoWords are 5d-5b policy. RetryAfterGoesOutWholeByDefault maps to run delay.
