# Routing policy coverage at 53919f2f82

This is the batch 5b test map. Names on the left omit `Test` and the file suffix `_test.go`. Rust destinations are under `tests/unit-rust/tests/routing*`. A gateway test maps to its policy assertions here. Batch 5d owns the corresponding request, retry, disconnect, trace and affinity assertions. Batch 7 owns management HTTP and wiring. No baseline-only HTTP scenario can move to the shared suite until those callers exist, including `provider RPM exceeds queue deadline` and `/v1/magpie/concurrency`.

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
| routes/peek | PeekMovesNothing | `turns_and_peek` checks all four stateful strategies |
| routes/wallet | WalletsGoByWhatTheyHaveLeft, WalletLeftWithinItsTier, WalletsOfSeveralProvidersEachGoByWhatTheyHaveLeft | `wallets` checks currency, owner, empty wallet, tiers and usage ties |
| routes/fastest | FastestOrdersBySpeedLately, FastestIsBuiltinFast | `fast_bands`, `builtins` check median, missing speed, 200-token estimate, ten percent bands, rests and exhaustion |
| routes/fastest | FastestGivesTheUnmeasuredATurn, FastestProbesWhenNoneMeasured, ProbeKeptGivesTheTurnBack | `probe_turns` checks every fifth, pool isolation and refunds |
| gateway/routing | Routing, SmartRouting, SmartFiveHoursAlone, UnknownClaudeGoesFirst | `readings`, `smart_windows`, `turns_and_peek` check per-model readings, Claude discovery, reset order and untouched input. Failure classification and retry ladders belong to 5c. |
| gateway/routing | RoutingKeepsModelAllowancesSeparate, ModelCoolingDownRestsTheModelOnly | `readings`, `sink_scope` check separate models on one identity. Parsing failures belongs to 5c. |
| gateway/routing | UnifiedResetSaysWhenOnlyForARefusal | 5c reset parsing |
| gateway/weekly_pace, month_reach, used_window | WeeklyPace, SmartSpendsAWeekTheMonthCantWait, UsedRenewsWithItsOwnWindow | `usage_and_pace`, `smart_windows`, `readings` with 5c window arithmetic |
| gateway/workbuddy_runs_out, wallet_balance | SmartSpendsWorkBuddyCreditsRunningOutFirst, SmartSpendsCreditsLapsingFirstWhenRenewingTogether, WalletWithMoreLeftGoesFirst, GroupWalletsGoByWhatTheyHaveLeft | `smart_windows`, `wallets`, `readings` |
| gateway/key_limits, lone_allowance, trace_sort_keys | KeysWeighedByTheirWindows, GroupWeighsKeyWindows, LoneOneTellsWhatItHasLeft, TraceCarriesSmartSortKeys | `readings` for decision inputs. Trace formatting and LoneSpentKeyKeepsItsConversation go to 5d, refreshing readings to T2-5. |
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
| resting_probe | ProbeOne, GroupAsksOneRestingMemberNotEach, LoneRestingMemberStillAsked, RetrievalGroupAsksOneRestingMember | `selection_reasons` checks earliest single probe, lone seat and stable ties. 5d applies it to each request path. |
| rules_pause, rules_pause_folder | PauseKeepsAMemberOutInItsHours, EveryMemberPaused, PauseOutranksASendToRule, PauseByFolder | `paused_members` plus 5a rule predicates |
| rules, rules_time | RuleDecidesAtTurnStartAndHolds, RuleTokensFloorFromUsage, RuleWaitsForATurnItDidNotSeeBegin, RuleTurnOutgrowsItsModel, RuleTurnOutgrowsUnlistedMember, RuleTurnOutgrowsAnOverriddenWindow, RuleTurnOutgrowsNinetyFivePercentOfAnOverriddenWindow, RuleTimeWindowAtTurnStart, RuleTimeWindowInItsZoneAtTurnStart | `held_rules` for turn inputs, 95% and larger context. Clock zones in 5a. Session history, token counting and context lookup in 5d. |
| rules, rules_more, rules_failover | RuleFailover, RuleUnreadyMember, RuleImages, RuleEffortAndAgent, NoRulesUnchanged, RuleFirstAndOfMember, RuleImagesUnlistedMember, RuleTurnHoldsItsModelOnASharedAccount, RuleFailsOverToTheNextRule, RuleSeveralModelsInOrder, RuleEffortReachesTheRulesNextModel, RuleCompactPassesOverTheRulesSmallModel, HeldRuleFailsOverWithinItsMember | `rule_priority`, `held_rules` for multiple targets, subsequent rules, effort, compact and held leaders. Request rewriting belongs to 5d. |
| rule_named, rule_shared, rule_nested_rotate | RuleNamesAModelAGroupInItHasToo, RuleNamesAGroupSharingModelsWithOneAhead, RuleNamesAGroupSharingSomeModels, RuleGroupSharingModelsKeepsItsRulesAndTurn, RuleNamingARotateGroupKeepsItsTurns | `nested_rules` checks duplicate paths and internal turns |
| rules | RuleSubagentHasItsOwnTurn, RuleEveryProtocol, TurnInPastTrailingSystem, ImageRuleDoesNotLeakImageToTextOnlyFallback, ImageRuleFallbackCantHaveTheImageDescribedByTheFailedMember, ImageRuleFallbackOmitsOlderImages | 5d message inspection, session identity, image fallback and protocol integration |
| rule_effort | RuleSetsItsModelsEffort, IntentRuleSetsEffort, RuleEffortUnsetOrUnknownLevels, IntentEffortSurvivesTheGroupsFailover, NestedRuleEffortStaysInItsGroup, RuleEffortAnthropicMember | `rule_priority` for requested effort. Classifier, available levels and outgoing body go to 5d. |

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
| gateway/rpm | MaxRPMAgentGoneWhileWaiting, RPMWaitsAndGiveBacksTogether | `rpm_cancel`, `interleavings` check refunds, contention, reconfiguration and cleanup |
| gateway/rpm | MaxRPMCountsRetriesAndCounts, RPMTicketOfATry | `attempt_ticket` checks no double counting, retries and cross-provider charges. 5d meters transport calls and token counts. |
| gateway/lane_usage, gateway/plugin_extra_queue | QueueRefusalIsInTheUsageLedger, UnknownModelRefusalIsInTheUsageLedger, PluginSecondAccountKeepsTheQueue | 5d refusal accounting and T2 plugin account loading |
