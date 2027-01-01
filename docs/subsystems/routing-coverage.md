# Routing policy coverage at 53919f2f82

This is the batch 5b test map. Names on the left omit `Test` and the file suffix `_test.go`. Rust destinations are under `tests/unit-rust/tests/routing*`. A gateway test maps to its policy assertions here. Batch 5d owns the corresponding request, retry, disconnect, trace and affinity assertions. Batch 7 owns management HTTP and wiring. No baseline-only HTTP scenario can move to the shared suite until those callers exist, including `provider RPM exceeds queue deadline` and `/v1/magpie/concurrency`.

## Gateway integration

Keep one `routes::Scheduler` and one `routes::admission::Admission` per gateway. Serialize synchronous planning and release the scheduler before awaiting admission. A preview uses the same scheduler and `Mode::Peek`, Chat as the incoming protocol, and an empty `RuleRequest`. An actual plan uses `Mode::Advance` once. Both use one `Planning::now` for allowance, cooldown, price, pause and sample lookups.

1. Pass `groups::Snapshot::find`'s group and expanded members to `Scheduler::group`, or use `Scheduler::provider` for a single provider. Resolve each member to a `Pool` in user order. Supply the effective `max_accounts`, account and key weights, model availability, protocol, native endpoint availability, current allowance and any precomputed exclusions. The caller resolves busy load, free status and whether this model would spend last-resort credits. Use `Candidate::key` for the rest and sample identity, `route` for a distinct rotation identity, and `who` for a distinct lane identity. Empty overrides inherit `key`. Supply opaque IDs only.
2. Read `Plan::rows` in order. `aside` includes secondary protocols and reserves. A positive `reserve` identifies the account limit. `Plan::out` retains all exclusions, including `Held` entries omitted by the old editor. A preview adapter can filter those entries. `Plan::depends` names manual selection or context fit. Plugin availability and execution belong to the plugin host. Unknown strategies preserve listed order.
3. The gateway owns turn history and session affinity. Use `Plan::stays` and the effective session settings there. Call `Scheduler::kept` before moving a kept row to the front. Pass the same time in `RuleRequest::at`, the previous input floor and member context sizes to `decide_rule`. Call `Plan::apply_rule` on the current order. Repeat with relative members for a leading subgroup. After combining fallback plans use `rest_last`, then `probe_one` once for the combined request.
4. Configure each lane with `Limits::checked` and `Admission::configure` at load and on changes. Use the runtime's monotonic clock for `Admission::new`. `alternative` only considers eligible later rows. Keep the permit from `acquire` until the response stream closes. Dropping an acquisition future cancels its wait. `Permit::charge` consumes the first prepaid transport call, then meters retries. Use `Admission::meter` for independent calls. Use `Refusal::retry_after` for RPM rejections. The gateway supplies error text and does not rest a route on a local queue refusal.
5. Call `Scheduler::note_rest` with the classified rest and the shared OpenRouter free-pool flag. Manual lifts call `unsink` at the same scope. Call `samples.completed` or `samples.note` at completion and `samples.served` for recent usage. Speed and turn state are in memory only.

## Pool order

`routes/routes.go` supplies the seat contract. `strategies.go`, `fastest.go`, `round.go` and `peek.go` map to the built-ins and their per-pool state. `gateway/routing.go` from `weighAs` maps to seat construction, protocol preference and final ordering. The caller supplies already resolved model prices, free status and allowance readings.

| Go file | Cases | Rust test or owner |
| --- | --- | --- |
| routes/routes | RegisterStacks, ApplyFailsOpen | Plugin batch for stacked callbacks, malformed permutations and panic recovery. `builtins` checks unavailable strategies use listed order. |
| routes/routes | Smart, SmartPassesAnUnreachedWindow | `smart_windows` checks tiers, discovery, hour buckets and skipped windows |
| routes/routes | Rotate | `turns_and_peek` checks wrap, pool independence and reset |
| routes/routes | LeastUsedAndOrdered, Pace, CreditsFirstOfTheSpent | `usage_and_pace` checks tokens, exact order, pace bands and credit precedence |
| routes/routes | Weighted | `weighted_keys` checks smooth shares and stable tail |
| routes/cheapest | CheapestOrdersByPriceNow | `free_and_price` checks unknown prices, tolerance and cache ties |
| routes/freefirst | FreeFirstPutsFreeAheadOfPaid, FreeFirstIsByFree, FreeFirstIsABuiltin | `free_and_price`, `builtins` check stable partition and strategy selection |
| routes/drain | DrainStaysOnTheNextWhenTheFirstRenews, DrainStaysThroughARateLimit, DrainAllSpentAndGone, DrainedGoesOnThoughItRenewed, DrainIsBuiltin | `drain`, `builtins` check 100%, refusal, renewal, removal, reset and wrap |
| routes/peek | PeekMovesNothing | `turns_and_peek` checks all four stateful strategies. `reclaim_idle_sink_keeps_planned_keys_and_model_order` checks that preview leaves idle sink history eligible for eviction while actual planning refreshes it. |
| routes/wallet | WalletsGoByWhatTheyHaveLeft, WalletLeftWithinItsTier, WalletsOfSeveralProvidersEachGoByWhatTheyHaveLeft | `wallets` checks currency, owner, empty wallet, tiers and usage ties |
| routes/fastest | FastestOrdersBySpeedLately, FastestIsBuiltinFast | `fast_bands`, `builtins` check median, missing speed, 200-token estimate, ten percent bands, rests and exhaustion |
| routes/fastest | FastestGivesTheUnmeasuredATurn, FastestProbesWhenNoneMeasured, ProbeKeptGivesTheTurnBack | `probe_turns` checks every fifth, pool isolation and refunds |
| gateway/routing | Routing, SmartRouting, SmartFiveHoursAlone, UnknownClaudeGoesFirst | `readings`, `smart_windows`, `turns_and_peek` check per-model readings, Claude discovery, reset order and untouched input. Failure classification and retry ladders belong to 5c. |
| gateway/routing | RoutingKeepsModelAllowancesSeparate, ModelCoolingDownRestsTheModelOnly | `readings`, `sink_scope` check separate models on one identity. Parsing failures belongs to 5c. |
| gateway/routing | UnifiedResetSaysWhenOnlyForARefusal | 5c reset parsing |
| gateway/weekly_pace, month_reach, used_window | WeeklyPace, SmartSpendsAWeekTheMonthCantWait, UsedRenewsWithItsOwnWindow | `usage_and_pace`, `smart_windows`, `readings` with 5c window arithmetic |
| gateway/workbuddy_runs_out, wallet_balance | SmartSpendsWorkBuddyCreditsRunningOutFirst, SmartSpendsCreditsLapsingFirstWhenRenewingTogether, WalletWithMoreLeftGoesFirst, GroupWalletsGoByWhatTheyHaveLeft | `smart_windows`, `wallets`, `readings` |
| gateway/key_limits, lone_allowance, trace_sort_keys | KeysWeighedByTheirWindows, GroupWeighsKeyWindows, LoneOneTellsWhatItHasLeft, TraceCarriesSmartSortKeys | `readings` covers decision inputs. `f1b_key_allowance_cold_route_does_not_wait_and_ranks_by_real_windows` and `f1b_named_group_samples_only_the_permitted_key` check ranking. The routing acceptance test still needs the lone-key explanation and trace sort fields. |
| gateway/drain | DrainKeepsTheOneThatTookOver, DrainComesBackAfterARateLimit, DrainIsSaved | `drain`, `sink_scope` for policy. Provider persistence and loading belong to 4a and 8b. |
| gateway/rotation_off, rotate_burst | RotationOnAndOff, RotateSpreadsABurstOfNewConversations | `builtins`, `turns_and_peek` for order. Module switch wiring goes to 7 and session scheduling to 5d. |

## Groups, weights, Sink and samples

`gateway/weighted.go` charges keys and group members independently. `gateway/group_plan.go` previews the next request. `gateway/sink.go` applies to each level before the final rest partition. `gateway/speed.go` uses the ledger decode window at reply completion. Rules use the 5a snapshot. The UI's Stays mode is `Group.affinity`. Batch 5d identifies sessions and stores turn decisions. The policy takes the previously selected rule and whether the leading candidate was kept.

| Gateway file | Cases | Rust test or owner |
| --- | --- | --- |
| weighted_group, weighted_low | WeightedGroup, WeightedGroupGivesALowGroupItsShare | `weighted_groups` checks intact units, 3/1/4, 4/1 with low quotas, rests and recharging |
| weighted_keys | WeightedKeys, SetKeyWeight | `weighted_keys` for default, shares, rests and recharging. Provider editing, key promotion and persistence go to 4a and 8b. |
| sink | RateLimitedSinksToTheBack, GroupRateLimitedSinks | `sink_scope` checks stable sequence, lift, rate vs quota and routing exceptions |
| sink, group_defaults | NestedGroupSinksItsOwnOrder, GroupSinkFollowsTheDefault | `nested_sink` checks inner, middle and outer policy and defaults. GroupFirstTokenFollowsTheDefault goes to 5a and 5d. |
| try_now | TryNowPutsASunkAccountBack, TryNowToldToTheRoutingPage, RenewedToldToTheRoutingPage | `sink_scope` for lift. Reporting goes to 5d and 7. |
| group_plan | GroupPlanIsTheNextRequestsOrder, GroupPlanSaysWhatDecides, GroupPlanCheapest | `preview` checks repeated peeks, turns, member shares, manual, fit, unavailable plugins and price. Plugin availability comes from the host. |
| speed | SpeedLatelyDecaysAndGoesStale, SpeedFirstGroupSendsTheFastestLately | `speed_samples`, `speed_plan` check half-life, stale clocks, model isolation and sampled order |
| speed | SpeedFirstTriesTheOthersWhenNoneIsMeasured, SpeedFirstProbeSkipsKeptConversations | `probe_turns`, `speed_plan` check cold probes and keeping a conversation |
| cheapest, freefirst_group | CheapestFirstGroupFollowsPeakHours, CheapestFirstIsAGroupsOnly, FreeFirstGroupSpendsTheFreeMemberFirst, InOrderStillGoesByTheListOverTheFreeOne, FreeFirstReachesAGroupInItLeftOnTheDefault | `preview`, `provider_units`, `free_and_price`. Peak prices come from 4b. Provider option validation belongs to the settings owner. |
| group_own_routing, groupnest, group_manual, group | ProviderKeepsItsOwnRoutingInAGroup, GroupsInGroups, GroupInGroupKeepsItsOwnRouting, ManualGroup, RoutingGroups, KeyPoolsByProtocol | `provider_units`, `preview`, `selection_reasons` check snapshot expansion, provider precedence, fit and back seats |
| group | OpenRouterSharedPoolRateLimitRestsOneModel, OpenRouterFreeAccountRateLimitKeepsProviderRest, OpenRouterSharedPoolDirectReplyHidesRoutingHeader | `sink_scope` for the shared-pool exemption. 5c determines rest scope. 5d handles response headers and retry. |
| group | Affinity, GeminiFallbackSessionAffinity, RotateSpreadsSessions | 5d owns conversation state. The policy tests cover refunds in `weighted_groups` and `speed_plan`. |
| key_limits | Sub2APIKeyLimitIsQuota, KeyOutOfItsWindowRestsUntilReset, KeyPoolErrorDoesNotRestForWindow, KeyBackOnceItsWindowIsNotFull, RestingKeyReadAgainInAnOrderedGroup | `f1b_wallet_refresh_reads_sub2api_and_restarts_from_kept_card`, `f1b_single_key_remains_eligible_until_actual_refusal_and_recovers_on_read` and `f1b_key_allowance_refusal_queues_one_read_and_discards_the_inflight_sample` check refresh and recovery. Verify pool errors and ordered groups separately during cooldown acceptance. |
| resting_probe | ProbeOne, GroupAsksOneRestingMemberNotEach, LoneRestingMemberStillAsked, RetrievalGroupAsksOneRestingMember | `selection_reasons` checks earliest single probe, lone seat and stable ties. 5d applies it to each request path. |
| rules_pause, rules_pause_folder | PauseKeepsAMemberOutInItsHours, EveryMemberPaused, PauseOutranksASendToRule, PauseByFolder | `paused_members` plus 5a rule predicates |
| rules, rules_time | RuleDecidesAtTurnStartAndHolds, RuleTokensFloorFromUsage, RuleWaitsForATurnItDidNotSeeBegin, RuleTurnOutgrowsItsModel, RuleTurnOutgrowsUnlistedMember, RuleTurnOutgrowsAnOverriddenWindow, RuleTurnOutgrowsNinetyFivePercentOfAnOverriddenWindow, RuleTimeWindowAtTurnStart, RuleTimeWindowInItsZoneAtTurnStart | `held_rules` for turn inputs, 95% and larger context. Clock zones in 5a. Session history, token counting and context lookup in 5d. |
| rules, rules_more, rules_failover | RuleFailover, RuleUnreadyMember, RuleImages, RuleEffortAndAgent, NoRulesUnchanged, RuleFirstAndOfMember, RuleImagesUnlistedMember, RuleTurnHoldsItsModelOnASharedAccount, RuleFailsOverToTheNextRule, RuleSeveralModelsInOrder, RuleEffortReachesTheRulesNextModel, RuleCompactPassesOverTheRulesSmallModel, HeldRuleFailsOverWithinItsMember | `rule_priority`, `held_rules` for multiple targets, subsequent rules, effort, compact and held leaders. Request rewriting belongs to 5d. |
| rule_named, rule_shared, rule_nested_rotate | RuleNamesAModelAGroupInItHasToo, RuleNamesAGroupSharingModelsWithOneAhead, RuleNamesAGroupSharingSomeModels, RuleGroupSharingModelsKeepsItsRulesAndTurn, RuleNamingARotateGroupKeepsItsTurns | `nested_rules`, `named_and_partly_shared_rules`, `three_level_rule_keeps_alternate_paths` check direct names, partial overlap, alternate homes and internal turns |
| rules | RuleSubagentHasItsOwnTurn, RuleEveryProtocol, TurnInPastTrailingSystem, ImageRuleDoesNotLeakImageToTextOnlyFallback, ImageRuleFallbackCantHaveTheImageDescribedByTheFailedMember, ImageRuleFallbackOmitsOlderImages | 5d message inspection, session identity, image fallback and protocol integration |
| rule_effort | RuleSetsItsModelsEffort, IntentRuleSetsEffort, RuleEffortUnsetOrUnknownLevels, IntentEffortSurvivesTheGroupsFailover, NestedRuleEffortStaysInItsGroup, RuleEffortAnthropicMember | `rule_priority` for requested effort. Classifier, available levels and outgoing body go to 5d. |

## Live changes and trace differences

- `usage_clock_rollback` clamps negative elapsed time before decaying the usage sample.
- `reclaim_zero_usage_only` and `reclaim_idle_sink_keeps_planned_keys_and_model_order` cover two history sweeps. Each table checks for stale entries after 4096 new identities. Usage keeps every nonzero decayed count by credential. Sink keeps account and account/model entries for 45 days after the last sink or participation in an advancing plan. Both identities are refreshed even when the model masks the account. Previews leave history unchanged. This differs from `gateway/sink.go`, which kept unused entries until a manual lift or restart. Returning after that idle interval and a sweep can reset a retired identity's position. Live rows retain their sequence and original sink timestamp.
- `kept_outsider_reports_unready_targets` records an intentional trace difference. If a held turn keeps an unrelated leader while every named target rests, `unready` is true. The old trace left the flag false. The leader stays the same.
- The initial RPM estimate still rejects requests outside the wait budget. A queued request uses actual send times. It can consume a free place if every earlier waiter also fits. A late wake can move the next opening past the deadline. Only the deadline itself can then cause refusal. The Go implementation reserved projected times up front.

## Admission

`provider/concurrency.go` supplies runtime bounds and inheritance. `gateway/concurrency.go` supplies FIFO slots and ready alternatives. `gateway/rpm.go` supplies rolling reservations and per-attempt payment. Validation of persisted picks belongs to provider settings and migration, CLI parsing to 9, quota reset and rest caps to 5c.

| Go file | Cases | Rust test or owner |
| --- | --- | --- |
| provider/rpm, gateway/concurrency | SetRPM, ProviderConcurrency | `limit_settings` checks bounds, explicit zero, default and overrides. File writes and login discovery belong to 4a, 8b and T2. |
| gateway/concurrency | MaxConcurrency, LanesLimitLifted, LanesCountWithNoLimit | `fifo_and_cancel`, `live_limits` check occupancy, FIFO, cancellation, lifting and counting unlimited holders |
| gateway/concurrency_account | AccountLimitSharedAcrossGroups, QueueFullAndWaitedOut, LaneReleasedOnFailure | `fifo_and_cancel`, `wait_bounds`, `live_limits` check shared identity, bounded waits, failure and panic cleanup |
| gateway/concurrency_account, gateway/rpm | FullMemberGivesWay, MaxRPMGroupPrefersMemberWithRoom | `ready_alternative` checks group, provider and reserve boundaries |
| gateway/accounts_at_once | AtOnceKeepsFirstInUserOrder, AtOnceFullLaneWaitsForTheKept, AtOnceReserveTakesOverAndGivesBack | `selection_reasons`, `ready_alternative` for user ranks and reserves. 5d decides when to try another member. |
| gateway/rpm | MaxRPMWaitsForRoomInTheMinute, MaxRPMTooLongIs429WithRetryAfter, RPMReserve, RPMReserveKeepsTheSlack | `rpm_window` checks rolling slots, 61 seconds, cap and rounded retry time. 5d writes the response. |
| gateway/rpm | MaxRPMAgentGoneWhileWaiting, RPMWaitsAndGiveBacksTogether | `rpm_cancel`, `interleavings`, `rpm_reverse_poll_at_deadline`, `rpm_lift_with_shorter_wait`, `rpm_late_wake` check refunds, reverse polling, actual sends per 61 seconds, reconfiguration and deadlines. `retired_lanes_expire_on_unrelated_activity` checks reclamation. |
| gateway/rpm | MaxRPMCountsRetriesAndCounts, RPMTicketOfATry | `attempt_ticket` checks no double counting, retries and cross-provider charges. 5d meters transport calls and token counts. |
| gateway/lane_usage, gateway/plugin_extra_queue | QueueRefusalIsInTheUsageLedger, UnknownModelRefusalIsInTheUsageLedger, PluginSecondAccountKeepsTheQueue | 5d refusal accounting and T2 plugin account loading |
