# Routing group coverage at 53919f2f82

The table tracks the core library in `routes/groups`. Gateway model list scenarios remain baseline-only until the gateway consumes this snapshot in batches 5d and 7. Strategy ordering and affinity state belong to 5b and 5d. The group stores the affinity mode and supplies pure predicates.

| Provider source | Destination and scope |
| --- | --- |
| group.go | snapshot, refs, expand, entries, edit, validate, store. Configuration migration belongs to 8b. |
| group_copy.go | edit, unique names and adjacent copies |
| group_order.go | edit, ordered prefix and mirror |
| group_serve.go | host plugin gate and refresh in T2. The core exposes a count of named groups and immutable generations. |
| group_share.go | share, version 1 text and local substitutions |
| groupdraft.go | draft, parse and validate only. Model calls and prompt building are outside 5a. |
| groupeffort.go | member and entries, literal vs fixed and selectable suffixes |
| groupfast.go | member, per-model opt-in and supported providers |
| groupmatch.go | pattern, expansion and persistent placement |
| grouprule.go | rule, window and ruled, including nested pauses and intent candidates |
| grouptemplate.go | template, ranking and suggestions |
| groupweight.go | member, normalization and remapping |
| autoref.go, native_endpoints.go, decide_group.go, rulefolder.go | refs, entries, validate, folder |

## Test destinations

`ultra_requires_max_and_is_never_duplicated` checks the published effort list and agent support after group caps. `incomplete_prices_use_model_size` checks both template orders with one unknown price. `draft_validation` preserves a qualified routing name. `auto_ref_prefers_catalog_spelling` checks that a matching catalog spelling wins over the first member's spelling.

Each row gives the Rust test names under `tests/unit-rust/tests` for that file. The five `TestParse*` cases cover CLI syntax in `ruleparse.go` and belong to batch 9. Batch 9 also owns `RuleInZoneHere`, which fills in the local zone for a CLI rule with no explicit zone. `BenchmarkGroupEntries` and `BenchmarkGroupLooksHeld` measure Go hold caches. Rust builds entries and indexes once per snapshot. `snapshot_reuse` checks their lifetime. Timing the integrated request path belongs to 5d.

| Go file and tests (without Test) | Rust tests or owner | Assertions and limits |
| --- | --- | --- |
| `group_api_test.go` GroupAPI | `entry_protocols`, `codex_protocol`, `azure_protocol`, `bedrock_protocol` | Common native endpoints, Responses preference and unrelated hosts |
| `group_defaults_test.go` GroupDefaultsUnlessItsOwn | `routing_defaults` | Patience, sink precedence, first token and clamps |
| `group_finder_test.go` GroupFinderIndexesTheListOnce | `snapshot_reuse` | One directory index per generation |
| `group_held_test.go` ServedSharedWhileHeld, GroupEntriesBuiltOnceWhileHeld, GroupLooksParseNoSettingsPerGroupWhileHeld, GroupsBuiltOnceWhileHeld, CloneGroupsSharesNothing | `snapshot_reuse` | Shared entries, isolated edits, disabled models and generation lifetime. Go hold counters are replaced by borrowed slices |
| `group_order_test.go` GroupOrder | `order_and_copy` | Order, append, mirror, validation and rename |
| `group_reasoning_test.go` GroupReasoningFromAMemberThatThinks, GroupReasoningFromNoMember, GroupReasoningLevels, GroupReasoningNamedLevels, GroupReasoningQuietMemberKeepsTheRest, GroupReasoningOfAPluginModelThatDoesNotThink, GroupQuietMemberKeepsCodexEffortControl | `entry_reasoning` | Quiet and unknown members, intersection, explicit levels and shared flags. Plugin model feeds belong to T2 and Codex list serialization to 7 |
| `group_serve_test.go` OwnGroupsWaitOnThePlugin, NamedGroupsUnreadable, OwnGroupRefreshesTheGate | `group_store` | Unreadable configuration. Plugin activation and refresh callbacks belong to the plugin host in T2 |
| `group_share_test.go` SharedGroupRoundTrip, SharedGroupMissingMembers, SharedGroupBadText | `share_roundtrip`, `share_missing`, `share_errors` | Private fields, substitutions, omitted rules and format errors |
| `group_test.go` AutoGroupsSameModel, GroupImages, GroupImagesFromAMemberThatSees, CodexListedKeepsGroups, GroupSharesKimiFacts | `auto_identity`, `auto_names`, `entry_capabilities` | Equivalent IDs, provider labels, images and common Kimi facts. Codex list serialization belongs to 7 |
| `group_unlists_test.go` GroupUnlistsItsModels | `unlisted_members` | Hide direct members, skip nested or disabled owners, keep group-only providers routable and include their capabilities. Filtering each agent's list belongs to 7. |
| `groupdraft_test.go` DraftGroupIsCheckedNotSaved, DraftGroupChangesADraft, DraftGroupChangesASavedGroup | `draft_validation` | Decode one answer, filter roles, preserve IDs and validate without saving |
| `groupdraft_test.go` DraftGroupAsksAgainWithWhy, DraftGroupNeedsWordsAndModels, DraftModelsCutARouter | `draft_validation`, `draft_errors` for invalid answers | T3-3 owns the editor and its drafting service. It selects offers, builds prompts and reports progress for up to three model calls in total. Each retry includes the previous rejection reason. |
| `groupeffort_test.go` MemberEffortParsing, SaveGroupMemberEfforts, GroupMemberWithEffort, GroupLevelsWithFixedMembers, MemberEffortLooksOncePerHold, MemberSeveralLevels | `effort_suffix`, `entry_reasoning` | Fixed and multiple levels, literal suffixes and snapshot reuse. CLI shorthand belongs to 9 |
| `groupfast_test.go` CanFast, OwnFast, SaveGroupFast | `fast_members` | Service tiers, address vs official hosts, suffix, rename and refusal. Subscription and plugin discovery belong to T2 |
| `groupfound_off_test.go` FoundGroupStaysWithAProviderOff, FoundGroupRemovedWithAProviderOff | `auto_availability` | Disabled, removed, returned and hidden providers |
| `groupfound_test.go` AutoGroupsOff, AutoStandIn, AutoGroupsOffHeld | `auto_switch` | Enable, stand-in, saved override, dependencies and held snapshot |
| `groupid_test.go` GroupIDKeepsDots | `identity_and_rename` | Dots and stable automatic IDs |
| `grouplevels_test.go` GroupLevelsOverride | `entry_reasoning` | Group override, shared levels and nested inheritance |
| `grouplevels_unknown_test.go` GroupLevelsWithUnknownMember | `entry_reasoning` | Unknown and quiet members keep known levels |
| `groupmatch_test.go` GroupPatterns, GroupPatternMembersKeepTheirPlace, GroupPatternMembersOffAndRules, GroupPatternMatchingNothing, PatternSyntax, RegexpPatternIgnoresCase | `pattern_members`, `pattern_placement` | Syntax, whole-ID case folding, empty results, named exclusions, counts, placement, off and rules |
| `groupnest_test.go` GroupsInGroups | `nested_paths`, `parent_edits`, `classifier_validation`, `bulk_delete` | Cycle and depth checks, duplicate paths, removal and first leaf |
| `groupoff_test.go` GroupMemberOff | `manual_and_off` | Off list, renaming, all off and manual override |
| `grouppick_test.go` PickGroup | `manual_and_off` | Validate and change a pick without changing other fields |
| `groupremoved_test.go` FoundGroupFollowsItsProviders | `auto_availability` | Saved automatic groups prune only missing unreferenced providers |
| `grouprename_picks_test.go` RenameGroupKeepsPicks | `rename_preferences` | Move selections, ordering and fallback. Persisting host settings belongs to 7 |
| `grouprename_test.go` RenameGroup, RenamedGroupKeepsItsOldID | `identity_and_rename` | References, collisions, aliases and reclaiming IDs |
| `grouprule_more_test.go` CleanRulesSeveralModels, RuleWithout, ParseRuleSeveralModels, ThenUsesLeavesOutTheRulesOwn | `rule_targets`, `classifier_validation`, batch 9 | Normalize multiple targets, remove targets and exclude prior ones |
| `grouprule_more_test.go` RuleMoreOnDisk, RuledEntrySeveralModels, SharedGroupRuleSeveralModels, RuleMoreRenamedAndKept | `group_store`, `ruled_capabilities`, `share_missing`, `identity_and_rename` | Persistence, shared capabilities, import and rename |
| `grouprule_pause_test.go` PauseRuleCleanAndMatch, ParsePauseRule, PausedOut | `classifier_validation`, `pause_paths`, batch 9 | Pause validation, nested sources and filters |
| `grouprule_test.go` CleanRules, RuleMatches, MatchRuleFirstWins, RuleIntent, RuleConditions, RuledEntry, SaveGroupRules, SaveGroupClassifier, ThenUses | `rule_predicates`, `rule_targets`, `ruled_capabilities`, `classifier_validation` | Conditions, first match, subsequent uses, intent candidates, advertised capabilities and classifier dependencies |
| `grouprule_time_test.go` RuleTimeWindow, RuleTimeCleanAndConditions, RuleTimeMatches, RuleTimeJSON, ParseRuleTime | `rule_windows` | Boundary minutes, weekdays, overnight, validation and JSON |
| `grouprule_useeffort_test.go` CleanRulesUseEffort, ParseRuleUseEffort | `rule_targets` | Requested effort validation |
| `grouprule_zone_test.go` RuleTimeWindowInItsZone, RuleTimeWindowWithoutZoneIsLocal, RuleTimeWindowUnknownZone, ParseRuleTimeZone, RuleInZoneHere | `rule_windows` | Named, unknown and local zones. CLI timezone selection belongs to 9 |
| `groups_delete_test.go` DeleteGroups | `bulk_delete` | Dependency checks before deletion and hidden markers |
| `groupskip_test.go` AutoGroupSkip | `auto_switch` | Normalized skip list, provider rename and replacement priority |
| `groupswitch_test.go` SwitchGroup | `group_switch` | Disabled lookup, nested suppression and classifier protection |
| `grouptemplate_test.go` SizeOfReadsWords, TemplatesPickStrongAndCheap, TemplatesSayWhatIsMissing, TemplateNameNeverReplacesAGroup | `template_choices` | Size heuristics, strong and cheap picks, failure reasons and unique names |
| `groupweight_test.go` SaveGroupWeights | `member_weights`, `share_missing`, `rename_model_refs` | Limits, defaults, remapping and import |

`Config::rename_model` updates exact model references in all stored groups. The management caller updates provider fallbacks in the provider file separately. `draft_errors` covers the bounded list of unoffered identifiers and routing diagnostics. `share_errors` checks the version in a newer envelope and the missing member list before classifier resolution.

## Decision members and drafts in 0.1.20

T2-22 follows `b50fe316f4`. A provider with only a decision endpoint accepts any nonblank qualified model name. Other providers use the decision entries in the catalog. The CLI can add a decision member only while the provider is routable. This also closes a gap that allowed adding a listed decision from a disabled provider. A loopback endpoint can be ready without a key. Saved members retain their decision identity even if the provider is disabled or no longer ready.

| Tests under `tests/unit-rust/tests` | What they check |
| --- | --- |
| `group_snapshot.rs` — `unlisted_decision_members_cannot_mix_with_chat_even_when_off_or_idle`, `decision_group_accepts_qualified_names_outside_the_picks_but_is_not_chat` | Reject mixed groups, retain saved decisions, accept a pure decision group and omit it from conversation entries. |
| `cli_manage/groups.rs` — `unlisted_decision_members_follow_provider_enablement_and_survive_edits` | Add and edit a group through the CLI. Rejected changes leave its file intact. |
| `run/decision.rs` — `qualified_decisions_and_their_group_reject_chat_before_count_estimation`, `restricted_key_cannot_learn_an_unlisted_decision_name` | Chat and token counting both return 400 for qualified decisions and pure decision groups. A restricted key gets a redacted 403. |
| `run/decision.rs` — `bare_decision_pick_is_unknown_and_counted_locally`, `chat_namesakes_exclude_the_decision_pick_from_auto_groups` | An unknown bare name yields 404 for chat and a local estimate for token counting. A conversation model sharing the name remains usable directly and in an automatic group. |
| `run/decision.rs` — `saved_mixed_group_skips_decision_before_usage_and_admission`, `missing_decision_classifier_keeps_the_main_chat_available` | The conversation succeeds without trying a decision endpoint, reading its balance, consuming its limits or setting a cooldown. T4-5 owns classifier requests to the decision service and the `/v1/systemone` route. |
| `plugin_gateway.rs` — `listed_seats_show_only_their_models_and_obey_restricted_grants` | Plugin conversation models remain valid conversation members. |
| `group_author.rs` — `draft_distinguishes_empty_answers_from_invalid_json` | Empty, whitespace-only and thinking-only answers get a separate diagnostic. Malformed nonempty answers keep the JSON error. Neither diagnostic echoes the answer. T3-3 owns generation and retries. |

## Integration contract

Build a new `routes::groups::Snapshot` whenever the catalog, provider set, preferences, defaults, or group file changes. Keep those inputs together for the lifetime of a request. `find` accepts a qualified group reference. `group_for` resolves a bare name. `entries` returns the conversation groups in display order. `member_groups` reports direct references in that order, including disabled groups. `groups_after` filters these for fallback. Group-only providers participate in the routing index without being added to the public provider catalog. The default context is the largest known member window, `-1` selects the smallest positive window, and a positive override wins. `apply_rules` also supports checking a narrower initial estimate against all earlier targets.

For imported files, call `Snapshot::pattern_report` on every group. It returns each original expression and either the number of matches or a compile error. A valid expression with no matches returns `Ok(0)`. Rust's `regex-lite` does not support every Go expression, including `\p{Han}` and `\Q...\E`. The snapshot preserves these expressions and expands valid siblings. Saving a group with an unsupported pattern fails validation. Batch 8b must report these before migration. See `unsupported_patterns`.

`groups.json` version 1 contains `generation`, `groups`, `groupOrder`, `noAutoGroups` and `autoGroupSkip`. Use `GroupFile::create` only for initial creation. Apply edits to the original configuration, then pass its original revision and the edited configuration to `replace`. Reload and reconcile conflicts before retrying. `group_store` covers backups, immutable generations and invalid files. `group_store_race` exercises independent writers. Host settings such as fallback lists move separately through `rename_preferences`.
