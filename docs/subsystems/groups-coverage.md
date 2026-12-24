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
| grouprule.go | rule, window and entries, including nested pauses and intent candidates |
| grouptemplate.go | template, ranking and suggestions |
| groupweight.go | member, normalization and remapping |
| autoref.go, native_endpoints.go, decide_group.go, rulefolder.go | refs, entries, validate, folder |

## Test destinations

Each row gives the Rust test names under `tests/unit-rust/tests` for that file. CLI word parsing and pretty-print round trips from `ruleparse.go` (all `TestParse*` below) belong to batch 9. Tests using model calls cover only the pure decoding and validation path here.

| Go file and tests (without Test) | Rust tests or owner | Assertions and limits |
| --- | --- | --- |
| `group_api_test.go` GroupAPI | `entry_protocols` | Common native endpoints and Responses preference |
| `group_defaults_test.go` GroupDefaultsUnlessItsOwn | `routing_defaults` | Patience, sink precedence, first token and clamps |
| `group_finder_test.go` GroupFinderIndexesTheListOnce | `snapshot_reuse` | One directory index per generation |
| `group_held_test.go` ServedSharedWhileHeld, GroupEntriesBuiltOnceWhileHeld, GroupLooksParseNoSettingsPerGroupWhileHeld, GroupsBuiltOnceWhileHeld, CloneGroupsSharesNothing | `snapshot_reuse` | Shared entries, isolated edits, disabled models and generation lifetime. Go hold counters are replaced by borrowed slices |
| `group_order_test.go` GroupOrder | `order_and_copy` | Order, append, mirror, validation and rename |
| `group_reasoning_test.go` GroupReasoningFromAMemberThatThinks, GroupReasoningFromNoMember, GroupReasoningLevels, GroupReasoningNamedLevels, GroupReasoningQuietMemberKeepsTheRest, GroupReasoningOfAPluginModelThatDoesNotThink, GroupQuietMemberKeepsCodexEffortControl | `entry_reasoning` | Quiet and unknown members, intersection, explicit levels and shared flags. Plugin model feeds belong to T2 and Codex list serialization to 7 |
| `group_serve_test.go` OwnGroupsWaitOnThePlugin, NamedGroupsUnreadable, OwnGroupRefreshesTheGate | `group_store` | Unreadable configuration. Plugin activation and refresh callbacks belong to the plugin host in T2 |
| `group_share_test.go` SharedGroupRoundTrip, SharedGroupMissingMembers, SharedGroupBadText | `share_roundtrip`, `share_missing`, `share_errors` | Private fields, substitutions, omitted rules and format errors |
| `group_test.go` AutoGroupsSameModel, GroupImages, GroupImagesFromAMemberThatSees, CodexListedKeepsGroups, GroupSharesKimiFacts | `auto_identity`, `entry_capabilities` | Equivalent IDs, images and common Kimi facts. Codex list serialization belongs to 7 |
| `group_unlists_test.go` GroupUnlistsItsModels | `unlisted_members` | Hide leaves from listing while keeping them routable |
| `groupdraft_test.go` DraftGroupIsCheckedNotSaved, DraftGroupAsksAgainWithWhy, DraftGroupChangesADraft, DraftGroupChangesASavedGroup, DraftGroupNeedsWordsAndModels, DraftModelsCutARouter | `draft_validation` | Parse, filter roles, edit saved or new drafts, validate without saving. Model prompts, retries, prompt truncation and invocation belong to the drafting caller outside 5a |
| `groupeffort_test.go` MemberEffortParsing, SaveGroupMemberEfforts, GroupMemberWithEffort, GroupLevelsWithFixedMembers, MemberEffortLooksOncePerHold, MemberSeveralLevels | `effort_suffix`, `entry_reasoning` | Fixed and multiple levels, literal suffixes and snapshot reuse. CLI shorthand belongs to 9 |
| `groupfast_test.go` CanFast, OwnFast, SaveGroupFast | `fast_members` | Service tiers, address vs official hosts, suffix, rename and refusal. Subscription and plugin discovery belong to T2 |
| `groupfound_off_test.go` FoundGroupStaysWithAProviderOff, FoundGroupRemovedWithAProviderOff | `auto_availability` | Disabled, removed, returned and hidden providers |
| `groupfound_test.go` AutoGroupsOff, AutoStandIn, AutoGroupsOffHeld | `auto_switch` | Enable, stand-in, saved override, dependencies and held snapshot |
| `groupid_test.go` GroupIDKeepsDots | `identity_and_rename` | Dots and stable automatic IDs |
| `grouplevels_test.go` GroupLevelsOverride | `entry_reasoning` | Group override, shared levels and nested inheritance |
| `grouplevels_unknown_test.go` GroupLevelsWithUnknownMember | `entry_reasoning` | Unknown and quiet members keep known levels |
| `groupmatch_test.go` GroupPatterns, GroupPatternMembersKeepTheirPlace, GroupPatternMembersOffAndRules, GroupPatternMatchingNothing, PatternSyntax, RegexpPatternIgnoresCase | `pattern_members`, `pattern_placement` | Syntax, whole-ID case folding, empty results, named exclusions, counts, placement, off and rules |
| `groupnest_test.go` GroupsInGroups | `nested_paths` | Cycle and depth checks, duplicate paths, removal and first leaf |
| `groupoff_test.go` GroupMemberOff | `manual_and_off` | Off list, renaming, all off and manual override |
| `grouppick_test.go` PickGroup | `manual_and_off` | Validate and change a pick without changing other fields |
| `groupremoved_test.go` FoundGroupFollowsItsProviders | `auto_availability` | Saved automatic groups prune only missing unreferenced providers |
| `grouprename_picks_test.go` RenameGroupKeepsPicks | `rename_preferences` | Move selections, ordering and fallback. Persisting host settings belongs to 7 |
| `grouprename_test.go` RenameGroup, RenamedGroupKeepsItsOldID | `identity_and_rename` | References, collisions, aliases and reclaiming IDs |
| `grouprule_more_test.go` CleanRulesSeveralModels, RuleMoreOnDisk, RuleWithout, ParseRuleSeveralModels, ThenUsesLeavesOutTheRulesOwn, RuledEntrySeveralModels, SharedGroupRuleSeveralModels, RuleMoreRenamedAndKept | `rule_targets`, `ruled_capabilities`, `share_missing` | Multiple targets, removal, serialization, later matches, rename and import |
| `grouprule_pause_test.go` PauseRuleCleanAndMatch, ParsePauseRule, PausedOut | `pause_paths` | Pause validation, nested sources and filters |
| `grouprule_test.go` CleanRules, RuleMatches, MatchRuleFirstWins, RuleIntent, RuleConditions, RuledEntry, SaveGroupRules, SaveGroupClassifier, ThenUses | `rule_predicates`, `rule_targets`, `ruled_capabilities`, `classifier_validation` | Conditions, first match, subsequent uses, intent candidates, advertised capabilities and classifier dependencies |
| `grouprule_time_test.go` RuleTimeWindow, RuleTimeCleanAndConditions, RuleTimeMatches, RuleTimeJSON, ParseRuleTime | `rule_windows` | Boundary minutes, weekdays, overnight, validation and JSON |
| `grouprule_useeffort_test.go` CleanRulesUseEffort, ParseRuleUseEffort | `rule_targets` | Requested effort validation |
| `grouprule_zone_test.go` RuleTimeWindowInItsZone, RuleTimeWindowWithoutZoneIsLocal, RuleTimeWindowUnknownZone, ParseRuleTimeZone, RuleInZoneHere | `rule_windows` | Named, unknown and local zones. CLI timezone selection belongs to 9 |
| `groups_delete_test.go` DeleteGroups | `bulk_delete` | Dependency checks before deletion and hidden markers |
| `groupskip_test.go` AutoGroupSkip | `auto_switch` | Normalized skip list, provider rename and replacement priority |
| `groupswitch_test.go` SwitchGroup | `group_switch` | Disabled lookup, nested suppression and classifier protection |
| `grouptemplate_test.go` SizeOfReadsWords, TemplatesPickStrongAndCheap, TemplatesSayWhatIsMissing, TemplateNameNeverReplacesAGroup | `template_choices` | Size heuristics, strong and cheap picks, failure reasons and unique names |
| `groupweight_test.go` SaveGroupWeights | `member_weights` | Limits, defaults, remapping and import |
