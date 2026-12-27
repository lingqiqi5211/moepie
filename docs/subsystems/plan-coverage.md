# Request planning at 53919f2f82

The planner is step 4. The entry points still use the existing single-route path. `Advance` registers session openings. Transport, tracing, admission permits, budget reservations, retries and completion remain with the caller.

## Ownership checked against routing-coverage.md

| Source under internal/gateway | Planner work after 5b |
| --- | --- |
| gateway.go, desktop.go, unknown_model.go | Resolve `askedAt`, `unprefixed`, `unflat`, `aliased`, group and automatic substitutions, model availability, per-key scope and `unknownModel`. HTTP parsing, sealing, tracing and the attempt loop remain with their owners. |
| fallback.go | Supply `perKeyEvery` credentials, `planPaused` and `groupsAfter` fallbacks, `placed` ranks, `innerFirstToken`, `innerPatience`, `capHeld`, `barredOf`, `pinTo`, `roomy` and refusal data. Use `Scheduler::group`, `provider`, `Plan::rest_last` and `probe_one` for `planLevel`, `keyFit`, `keepAtOnce`, `sinkOwn`, `restLast` and `probeOne`. Admission owns queueing. |
| rules.go, workdir.go | Supply `workDirIn`, `workPlace`, `memberContexts`, `nestedRules`, `ruleEffort` and `pausedError`. Use `decide_rule`, `apply_rule` and `paused_out` for predicates, ordering and rehoming. Session history belongs to 5d-1, classification to 5d-3. |
| provider_budget.go | Check a prepared spend observation and format `budgetReason`, `heldReasons`, `heldAdvice`, `cappedError` and `barredError`. Reading the ledger and `budgetTake` belong to the caller. |

## Calling convention

Build `Directory::new` once when a `live::Generation` is published. Its maps contain provider handles and the spelling aliases of that generation. They are released with it. Pass a matching `View` to `plan`, including the observation time, display time zone, stable credential IDs, and the current budget window holding each provider. Start with an empty request-local `View.turns`. Account discovery supplies logins in user order. Supply a parsed `ir::Request` in `Query.request` for folder and message facts or fill `View.facts` upstream. Set the mode to `Peek` for a preview. The attempt loop owns `Advance`, reservations, probe outcomes and release.

`Plan.order` includes at most one resting probe. `left` also describes omitted cooling rows. `small` and `unlisted` are deferred for the attempt loop. The stable key uses `provider#id` even for one key. Account IDs are opaque. Only send the status, message and optional retry delay from `NoRoute` to the protocol adapter. Never serialize `Plan` or the internal rows. Restricted refusals omit disallowed model, account and provider names, including suggestions and pin hints. This deliberately tightens the old disclosures.

In 0.1.17 `provider/provider.go` (`Ready`, `On`) accepts a signed-in account and excludes switched-off and agent-only providers from requests. `provider/models.go` (`providerEntries`, `heldOffEntries`) and `provider/group.go` (`foundGroups`, `ResolveRoute`) preserve an idle provider's automatic group identity while skipping it on expansion. The host passes IDs with usable gateway logins to `groups::Snapshot::build_with_accounts` on each login change. `build` defaults to an empty set. `signed_in_providers_join_saved_and_auto_groups` covers login, logout, disabled providers, expired and disabled logins. Per-account caps are tested in `window_overrides_and_stop_before_fallback`.

### Request sequence for 5d-5

1. Call `Session::identify` on the original headers, bytes and parsed turns. `resolve(generation, directory, query)` returns the normalized name, target after substitutions, effort and optional group with members. It does no scheduling or authorization. Keep this information private and let `plan` check scope.
2. Supply `View.session = Some((&session, &affinity))`. Run `plan` in `Mode::Peek`. `PlanError::Refused` carries `NoRoute`. For `PlanError::Need(n)`, release the scheduler lock. Use `n.group`, relative `n.members`, `n.facts`, the turn and `affinity.previous_rule(n.key, now_ms)` to decide whether to classify. Insert `Classification { intent, effort }` at `view.turns[n.path]`, using the default when no classifier is needed. Retry with the same request and generation. A sessionless view evaluates static predicates only.
3. After a complete preview call `plan` in `Mode::Advance`. If another request changed the leader, handle `Need` again. A ruled plan with a session first orders the authorized pools in preview mode. Only after all reached rules and the pin succeed does it advance those pools once, account for a kept row, reserve the opening and publish the reached rule states. The extra scheduler pass lets the caller release the lock for classification without cloning the scheduler. No network calls occur in `plan`.
4. Use `Plan.routing_key` for completion or release. Each `Plan.rules` entry carries the full group path, its history key and the decision including automatic `effort` and `wanted`. `Plan::rule_effort` fits explicit `useEffort` to the candidate's supported levels. Call `rule_answered` with each returned key after delivery.

`paths::resolve_uses_the_planners_aliases_and_stand_ins` checks discovery. `direct_target_never_asks_or_records_the_inner_rule`, `only_the_reached_path_commits_and_returns_its_effort` and `an_unresolved_leader_never_consumes_rotation` cover the handshake and paths through unruled ancestors. `a_kept_ruled_member_spends_its_own_weight_once` checks scheduler accounting. `combined::strict_budget_covers_a_later_authorized_key` checks a strict owner beyond the first key. The budget is reported once per provider and only eligible, authorized keys can represent the owner.

## Pin

`X-Magpie-Account` accepts a listed `provider/id`, a bare ID, the existing
internal routing key, a login's `user` or a named API key. A login's `label`
is display text and can be shared by multiple users. Use `pin` to disambiguate.
`pinnedName` decodes percent escapes once. A plus sign stays literal. A
malformed escape (`%ZZ`) or a decoded value with invalid UTF-8 (`%FF`)
keeps the whole original string. Only that one interpretation participates in
selection, including for internal keys. A duplicate header or invalid UTF-8
on the wire fails with 400 after authentication and read-only checks, before
body intake or WebSocket upgrade. After these checks, a single blank header
is removed so Codex uses the same route as a request without the header.
Management reads ignore this selector.

Unlike `accounts_list.go`, discovery escapes a literal percent sign and bytes
outside printable ASCII in `pin`. This keeps `a/%256Eext` distinct from
`a/next` and avoids dropping a UTF-8 selector. `pin_wire_*` checks the 63
Go login cases, list round trips, authentication order, duplicate headers,
UTF-8, cooldown and Codex and Responses sockets. The handshake selector stays
local to planning. The test peer rejects it if it reaches the upstream.

`pinTargets` in Go uses `strings.EqualFold`. Here stable login IDs use the
account library's Unicode lowercase comparison. `Σigma` and `ςigma` can
coexist, and the host receives the original ID. Internal routing keys match
exactly. Provider prefixes ignore ASCII case only, so distinct non-ASCII
provider IDs stay separate. `pin_unicode_login_id_keeps_the_stored_identity`
checks these login and routing key cases, including a literal percent escape.
`pin_unicode_login_id_never_switches_after_quota_failure` checks a restricted
caller and a single upstream attempt on 429.

`pin_provider_case_*` tests use a shared fingerprint, a cooling member and
names that look like pins. The whole provider directory determines the prefix
before scope checks. An exact provider wins. Without one, only a unique
ASCII case-insensitive match is accepted. An ambiguous prefix fails closed.
Before splitting on `/`, the planner checks for an exact internal routing
key among all keys and login IDs in the pinned directory and readings.
This includes hidden, stopped, expired and cooling credentials. An internal
key cannot fall back to a matching username or label. When there is no
such key, an email like `a@example.test` remains a valid username even if
`a` names a provider. `pin_names_*` exercises these cases and blank Codex
headers on loopback. The test host supplies `foo/bar` directly to exercise
slash-containing internal keys. The A1 file store excludes `/` in login IDs.

For other selectors, a known prefix followed by `/` and a nonempty ID
always selects by ID, even when the ID is absent or hidden. For a user or
key named that way, send its own listed `pin`. A name with an unknown
prefix, such as `org/user`, still works as a name.

The following cases follow upstream `bd86391015fb`. Names omit `Test`.

| Go case | Rust regression |
| --- | --- |
| AccountPinned, AccountPinnedByListedID, AccountPinnedPercentEncoded | `pin_fingerprint_scopes_same_key_and_label_to_a_provider` checks a group, two providers with the same key and name, a single enabled key and malformed escapes. |
| AccountPinnedByLoginID, AccountPinnedOffLogin | `pin_stopped_login_by_user_or_stable_id` covers the Responses and Codex paths, encoded user, display name, ID, internal key and the following unpinned request. |
| AccountPinnedOffKey, PinnedAccountLocalModelList | `pin_off_key_alone_never_retries_or_rests` checks one attempt, trace scope, 401, 429, 503 and subsequent routing. `pin_off_denied_or_barred_never_reaches_a_peer` checks the caller restriction and the account's model list. `pin_cannot_restore_a_provider_with_no_regular_lane` keeps the ordinary refusal before `pinTo` when all keys are off. |
| AccountPinnedUnknown, PinnedAccountTellsAHeldKeyOnlyItsOwn | `pin_scope_never_enumerates_hidden_peers`, `account_scope_is_applied_before_any_explanation` and `restricted_pins_are_indistinguishable` distinguish a permitted account's plan and cap from a missing pin. Hidden and unknown accounts both return 404. |
| AccountPinnedResting | `unknown_and_pinned_cooldown`, `pin_cooldown_discloses_only_the_permitted_label` and `pin_caps_keep_other_accounts_private` check recovery time, visibility and zero attempts after refusal. |
| PluginAccountPinnedOff, PluginSendsWithAKeyOff | The same login and key selection paths are covered above. E2 owns the plugin host and the actual plugin call. |

`pin_scope.go` limits hints to the list the caller may see. A restricted caller
without quota permission receives no suggestions or echoed selector. With
permission, a missing pin may repeat the supplied selector once. Internal
selectors containing `#` or `@` remain hidden. The plan drops other candidates
before tracing. A stopped credential is tried only on an explicit unrestricted
request. It does not advance the scheduler or feed failures back into cooldowns.
The gateway deliberately omits the raw selector from traces, including the
upstream `Route.Pinned` field. A selector can contain a login or an internal
routing key. `pin_review_unnamed_hint_is_a_reusable_scoped_pin` checks that a
visible unnamed key is suggested by its listed pin. The masked label remains
for display only. Go lists visible hints in `order` then `left` order. The
Rust gateway sorts and deduplicates the final visible strings on a 404 so
that moving a key to `left` under a budget cannot change the reply.
`a_budget_holds_only_the_keys_that_would_have_served` checks the entire
message and both distinct pins. Routing order and eligibility stay unchanged.

| Upstream behavior | Regression |
| --- | --- |
| `accounts_list.go` `pinOff` follows plan order. The first matching member must pass its own model and eligibility checks. | `pin_review_stopped_uses_the_first_member_after_rules` covers model exclusion, rule effort and member order. `pin_review_stopped_obeys_the_remaining_image_route` checks image filtering and one attempt. `pin_review_stopped_login_remains_within_the_key_scope` checks hidden and absent logins against a visible stopped login. `pin_review_left_rejects_the_first_incompatible_match_without_switching` checks that the first match left in the plan cannot fail image eligibility and then send to a different account. |
| The final attempt still honors hard holds in `gateway.go`. | `pin_review_stopped_key_keeps_a_previous_hard_hold` checks 429 and 403 with no upstream call. `pin_review_stopped_key_can_probe_an_ordinary_backoff_once` checks one attempt. |
| `KeysFor` drops a non-covering plan when another plan lists the model. When none lists it, all remain eligible. | `pin_review_mixed_plan_omits_the_key_not_returned_by_keys_for` checks 404 without a hint about that key. `pin_review_all_plans_miss_and_only_the_named_key_returns` checks the fallback for a new model. |
| The selector is local to the gateway. | `pin_review_messages_count_and_gemini_strip_the_selector` checks Messages, remote token counting and Gemini against a peer that rejects every `X-Magpie-*` header. |

## Test map

Go names omit `Test`. Rust names without a prefix are in `tests/unit-rust/tests/plan.rs`. A mapping identifies the assertions that can run without transport. Wire assertions are deferred until the named integration batch. See also `session-coverage.md` and `routing-coverage.md` for the individual core cases.

| Go cases | Destination |
| --- | --- |
| RoutingGroups, GroupAskedByItsName, UncheckedModelNamedDirectlyStillServed, GeminiFallbackSessionAffinity | `names_and_gemini_auto`, `provider_fallback_and_key_exclusions`. Session continuation after sending belongs to 5d-5. |
| UnknownModelSaysWhatToAsk, ClosestByNameFirst, AccountPinnedUnknown, AccountPinnedResting | `unknown_and_pinned_cooldown` covers suggestions and refusal data. Full catalog ranking still needs the old catalog fixtures. |
| PatternGroupRoutes, EmptyPatternGroupSaysSo, DisabledModelRefusedOnEveryRoute, EveryMemberPaused | `disabled_and_paused_refusals`, `review::disabled_members_are_explained_through_patterns_and_nested_groups`, `review::disabled_manual_model_by_bare_name`, `review::disabled_login_models_require_a_current_login` and 5a pattern expansion. Other HTTP paths require 5d-5. |
| DisabledEmbeddingsModelRefused, DisabledCodexModels, DisabledCodexModelsListed, DecisionGroupKeepsAPickedDecider | Embedding entry, 3c-4 and decision endpoint respectively. Each has separate input and listing policy. |
| WorkDirOfEachAgent, WorkDirOpenCode, WorkDirLastSaidAndOnlyByTheAgent, RuleByFolder, PauseByFolder | `directory_sources_and_last_agent_text`, `nested_folder_rules_and_cycles`, `group_rules::pause_paths` |
| PauseKeepsAMemberOutInItsHours, PauseOutranksASendToRule, RuleTimeWindowAtTurnStart, RuleTimeWindowInItsZoneAtTurnStart | `routing_plan::paused_members`, `group_rules::rule_windows`, `disabled_and_paused_refusals` |
| RuleEveryProtocol, RuleEffortAndAgent, RuleImages, RuleImagesUnlistedMember, NoRulesUnchanged, RuleFirstAndOfMember | `rule_facts_for_all_protocols`, `group_rules::rule_predicates`, `routing_plan::rule_priority`, `names_and_gemini_auto` |
| RuleDecidesAtTurnStartAndHolds, RuleTokensFloorFromUsage, RuleWaitsForATurnItDidNotSeeBegin, RuleTurnOutgrowsItsModel, RuleTurnOutgrowsUnlistedMember, RuleTurnOutgrowsAnOverriddenWindow, RuleTurnOutgrowsNinetyFivePercentOfAnOverriddenWindow, RuleTurnHoldsItsModelOnASharedAccount | `session::store::rules_hold_grow_and_restart`, `routing_plan::held_rules`. Caller supplies the stored hit and usage floor. |
| RuleSubagentHasItsOwnTurn, TurnInPastTrailingSystem | `session::native_scope_and_agents`, `session::trailing_system_preserves_tool_turn` |
| RuleNamesAGroupSharingModelsWithOneAhead, RuleNamesAGroupSharingSomeModels, RuleGroupSharingModelsKeepsItsRulesAndTurn, RuleNamesAModelAGroupInItHasToo, RuleNamingARotateGroupKeepsItsTurns | `nested_folder_rules_and_cycles`, `routing_plan::nested_rules`, `named_and_partly_shared_rules`, `three_level_rule_keeps_alternate_paths` |
| RuleFailover, RuleUnreadyMember, RuleFailsOverToTheNextRule, RuleSeveralModelsInOrder, HeldRuleFailsOverWithinItsMember, RuleCompactPassesOverTheRulesSmallModel | `routing_plan::rule_priority`, `held_rules`. Retrying the next member belongs to 5d-5. |
| RuleSetsItsModelsEffort, IntentRuleSetsEffort, RuleEffortUnsetOrUnknownLevels, RuleEffortReachesTheRulesNextModel, IntentEffortSurvivesTheGroupsFailover, NestedRuleEffortStaysInItsGroup, RuleEffortAnthropicMember | `nested_folder_rules_and_cycles` covers effort scope. 5d-3 supplies classification, 5d-5 chooses retries and 5d-6 encodes effort. |
| ImageRuleDoesNotLeakImageToTextOnlyFallback, ImageRuleFallbackCantHaveTheImageDescribedByTheFailedMember, ImageRuleFallbackOmitsOlderImages | 5d-5 and the protocol owner must prepare each attempted image body. |
| GatewayKeyModelsHoldAKey, GatewayKeyModelsMatchTheServingProvider, GatewayKeyModelsNameAGroup, GatewayKeyAccountsHoldAKey, GatewayKeyAccountsOfANamedProvider | `account_scope_is_applied_before_any_explanation`, `review::restricted_fallback_cannot_hide_the_primary_bar`, `review::named_group_with_no_permitted_account_returns_an_account_denial` and 7-1 scope tests. |
| GatewayKeyModelsHoldCountTokensAndSystemOne, GatewayKeyModelsHoldTheImageAndVideoLists, GatewayKeyAccountsHoldTheImageAndVideoLists, GatewayKeyAccountsListModels, GatewayKeyAccountsDrawOnAllowedAccounts, GatewayKeyAccountsCountTokens, GatewayKeyAccountsHoldASideCall, GatewayKeyAccountsSystemOne, GatewayKeyAccountsSystemOneOnAKey, GatewayKeyAccountsVideoOnAnAllowedKey, GatewayKeyAccountsDrawOnAnAllowedKey | 7-2 and the respective entry adapters. These non-generation requests do not enter `plan` yet. |
| AccountPinned, KeyModelsNarrowCandidates, AccountModelsNeverChosen, KeysMadeForOneProtocol, KeyPoolsByProtocol, AtOnceKeepsFirstInUserOrder, ProviderKeepsItsOwnRoutingInAGroup | `hold_reasons_and_pinning`, `provider_fallback_and_key_exclusions`, `review::inactive_logins_neither_match_a_pin_nor_appear_as_choices`, `review::key_protocol_falls_back_only_when_the_pool_has_no_endpoint`, `review::protocol_pools_and_plan_lists_are_built_from_the_keys` (including `Skip::Planless`), `routing_plan::selection_reasons`, `routing_plan::provider_units`, `reference_53919` |
| AtOnceFullLaneWaitsForTheKept, AtOnceReserveTakesOverAndGivesBack | `routing_admission` owns lane waits. 5d-5 acquires and releases permits. |
| AccountCapEveryAccount, WindowCapsHoldTheAccount, AccountCapLetsAutoReviewThrough, AccountCapHoldsAutoReviewOnAFreePlan, AccountCapMovesOn, AccountCapSpendsNoCodexReset | `window_overrides_and_stop_before_fallback`, `strict_owner_and_credit_refusal`. Reset operations belong to 3c. |
| BudgetPassesTheProviderOver, BudgetRenews, BudgetHoldsParallelRequests, BudgetUnreadableLogHolds, BudgetHoldsEmbeddings | `budget_and_recovery` checks spend, in-flight holds, renewal and the 61-second retry. `review::unread_at_renewal_is_still_held_but_can_fall_back` checks the surviving provider and exclusion in a group and in provider fallback. 5d-5 owns concurrent reservations and the embedding adapter owns its independent budget check. |
| GroupPlanIsTheNextRequestsOrder, GroupPlanSaysWhatDecides, GroupPlanCheapest, GroupFirstTokenFollowsTheDefault, GroupSinkFollowsTheDefault | `rotating_preview_does_not_advance`, `routing_plan::preview`, `group_rules::routing_defaults` |
| GroupSkipsModelRemovedFromProviderPicks, NestedGroupSkipsModelRemovedFromProviderPicks, GroupTakesModelCheckedAgain, ManualGroup | 5a `group_snapshot::nested_paths`, `unlisted_members` and group edit tests. Planner consumes the expanded snapshot. |
| Affinity, RotateSpreadsSessions, GroupBackupGivesTheConversationBack, GroupBackupStandingInWhileTheFirstIsBackAndBehind, GroupMemberPutFirstOnItsMeritsKeepsItsCache, GroupStandInStaysWithinATurn, GroupStandInSurvivesARestart | `strict_owner_and_credit_refusal`, `session::policy::ordered_and_stand_in`, `spread_reserves_and_rotates`, `session::store::eviction_restart_and_rollback`. `preview_reads_openings_without_reserving_them` checks that only Advance registers new sessions. The attempt loop releases an unanswered opening via `Affinity::opened`. `rejected_pin_releases_a_real_opening_and_leaves_previews_alone` checks the planner's early return before the attempt loop. |
| GroupLastMemberSpentGoesBackToEarlier, GroupRelayBlipDoesNotEndOnSpentLast, GroupSpentLastAccountRests, OpenRouterSharedPoolRateLimitRestsOneModel, OpenRouterFreeAccountRateLimitKeepsProviderRest, FallbackWhenOutOfQuota, FallbackRestsTheFailedProvider, NoFallbackForOtherErrors, LastFallbackErrorReachesTheAgent, SeveralKeysOnTakeOverFromEachOther, ModelNotInPlanRestsTheModelNotTheKey, SubscriptionAccountsTakeOver, ClaudeAccountsTakeOver | `only_one_recovering_probe` and `provider_fallback_and_key_exclusions` cover the initial order. 5d-5 owns upstream failures, subsequent attempts and new rests. |
| GroupOnResponsesRelaysArgumentDeltas, GroupOfResponsesServersRelaysOnResponses, OpenRouterSharedPoolDirectReplyHidesRoutingHeader, GroupNonThinkingMemberNoEffort, GroupQuietMemberGeminiThinking, WithoutReasoningAsk, GroupOutputPerMember, WithMaxOutputAnthropicThinking, GroupListedTakesTools, EscapedWordsReadByTheOtherDeciders, EscapedWordsReadByEveryDecider | Protocol and delivery batches own wire conversion, reply filtering and decoding. |

## Review regressions

The `review` module lives in `tests/unit-rust/tests/plan/review.rs`.

| Planning decision | Assertions |
| --- | --- |
| `askedAt`, `unprefixed`, `aliased`, `Served`, `CatalogOf`, `SwitchedOff` | `aliases_preserve_effort_and_desktop_numbers` checks all four number formats, a flat group and `:off`. `hidden_models_resolve_without_appearing_in_suggestions`, `desktop_keeps_a_subscription_unlisted_by_a_group` and `off_provider_by_bare_name` check catalog visibility. |
| `WindowCaps.Holds`, `capHeldOnly`, `groupsAfter`, strict owner | `unread_only_holds_an_effective_limit`, `credit_limit_does_not_opt_into_an_implicit_group`, `strict_owner_and_credit_refusal` check both diagnostic rows and a single explanation for a repeated owner. |
| `modelRuled`, `ruleEffort` | `then_does_not_suppress_the_inner_rule` checks the second rule and winning model. `shared_fallback_effort_follows_the_primary_path` checks both efforts. `Member.Groups()` in `provider/group.go` reads `Via` only. |
| Primary and fallback policy | `direct_policy_and_fallback_flags_are_per_provider` checks both flags and four combinations of defaults, `sink` and `noSink`. |

The `combined` module checks partial pauses with a denied or missing login, strict budget refusals, account providers ignoring API budgets, and public catalog visibility for hidden logins and Desktop numbers. Two intentional scope differences have default tests and separate checks against both replay outcomes. `endpoint_recovery_never_overrides_a_key_model_list` refuses a barred key even when the key has no matching protocol endpoint (403 where Go restores it and returns 200). With a usable second key only the diagnostic differs. `hidden_fallback_cannot_block_authorized_group` allows an authorized group alternative (200) when a hidden explicit fallback would have suppressed it before Go filtered that fallback (429).

## Third review

- `regression::strict_unlisted_owner_stays_held`, `budget_pins_keep_every_eligible_key_and_one_explanation` and `a_budget_preserves_model_exclusions_and_plan_fallback` cover strict binding, labels, key IDs, unread budgets, fallback listings and model exclusions. Rust retains a hold for every key that would have served without the budget and reports each provider once. A key already out for its plan or model list keeps that reason, so a pin on it is refused as before (`a_budget_holds_only_the_keys_that_would_have_served`). Go returns 404 for both named pins in the two-key sample. Rust returns 429. `restricted_decision_model_is_redacted` checks a generic 403 instead of Go's named 400.
- `rule_override_cancels_the_kept_weight` covers a switch between providers and a switch between models on the same key. Go moves the round to the previous owner before applying the rule. Rust skips that adjustment and the corresponding speed probe refund when the rule overrides the choice. `dormant_manual_groups_do_not_partition_sessions` checks root and nested groups. Go's `Live()` drops manual rules but retains automatic effort. Rust ignores both for manual groups.
- The eight `.review` rows combine delivery during classification, image identity, exact lead selection with a helper and a stale write, spreading across words, manual rules and weighted overrides. The delivery hook runs immediately before the original Go write lock. The [session checks](session-coverage.md#state-and-intentional-differences) cover the state differences.

## Replay and timing

From a disposable 53919f2f82 checkout with a sandbox home, point `PLAN_TESTS` at the absolute path of this repository's `tests/unit-rust/tests/plan` and `PLAN_OUT` at a writable absolute file path. The Go overlay injects provider and login snapshots, usage, spend and supported effort levels, fixes the clock for deadlines and stops `serve` before transport. It records refusal text before protocol encoding. The original Go source stays unchanged.

```sh
export PLAN_SEED=5391904 PLAN_OUT
python3 "$PLAN_TESTS/overlay.py" overlay
go test -overlay=overlay/overlay.json -tags nogui -mod=readonly -p 4 ./internal/gateway -run '^TestPlan(Reference|Matrix|Review)$' -count=1 -timeout=180s
# Keep .matrix and .review next to PLAN_OUT when running from the Rust workspace.
MOEPIE_PLAN_REFERENCE="$PLAN_OUT" cargo test --locked -p moepie-gateway --lib -p moepie-unit-tests --test plan --test session reference_53919 -- --ignored --nocapture
```

`matrix::reference_53919_matrix` replays 88 branches eight times each, twice per protocol. Five cases follow the original 65 and 18 combined cases to preserve the random sequence. They cover strict binding with an unlisted key, two named pins, a shared budget message and a restricted decision model. The 18 combined cases pair pauses with account scope or missing logins, strict affinity with budgets, caps with budgets, unread usage with credit holds, ordinary caps with credit holds, and disabled keys with protocol or model restrictions. They also cover load, rest, credits-last and pinning, strict pins, group and global fallbacks, account budgets and the two scope differences above. For the strict budget case the overlay verifies the sole retained owner and calls the original `budgetTake`, `barredOf` and `cappedError` before transport. It supplies login loss at the credential boundary and busy load at the external plugin boundary. The seed varies case order, model IDs, spend, usage, thresholds and reset times. It compares credential order, exclusion detail, requested and effective rule effort, status, message and retry seconds. The first 520 rows include 80 status 429 responses, 72 with a retry delay. The Go snapshot uses inactive saved logins for disabled and expired accounts. Token refresh and expiry detection happen before this boundary. A global cap of 100 is removed by `normalAccountCaps`. A window of 100 remains an explicit override. Key expiry here means an `offUntil` suspension coming due.

`Row::contract` checks the legacy result before accounting for internal and redaction differences. Rust retains internal `Paused`, `barred`, `key disabled` and `not in plan` rows that Go drops. Restricted errors hide names and suggestions, and Rust omits the out-of-scope account row. All other rows are compared without adjustments. A hidden provider still accepts flat and dashed aliases, but its Desktop number is absent from `CatalogOf("claude-desktop")`. The `then-inert` and `shared-inert` samples keep the original predicate-free rules. Their active variants set a token threshold so the nested rules actually run.

`tests/unit-rust/tests/plan/reference_test.go.txt` is a test overlay for `internal/gateway` in an isolated 53919f2f82 checkout. Run `TestPlanReference` with a sandbox home and `PLAN_OUT`. `PLAN_SEED` defaults to 5391904. The 512 ordered groups vary provider count, member order, model, protocol, explicit exclusions and cooldowns. Supply its output as `MOEPIE_PLAN_REFERENCE` to the ignored `reference_53919` test. It compares the ordered candidates, barred and cooling exclusions, status, retry header absence and exact all-barred text. The ignored `large_generation` test measures 500 plans per case after building 200 providers with 50 models each. Run timing alone. On Windows at `0ba1a8e97`, all 512 rows from the Go `-tags nogui` run matched, with 128 requests per protocol, 426 successful plans and 86 all-barred refusals. The exclusions included 705 barred and 319 cooling rows. The sample covers ordered groups. Other strategies and the 429 retry delay have separate unit assertions.
