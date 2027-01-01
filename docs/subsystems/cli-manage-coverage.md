# Management commands, 0.1.17 to 0.2.0

This is the implementation and test map for T12b, based on `internal/cli` at
`53919f2f82`. Destinations are relative to `crates/moepie-cli/src/management/`.
It records scope, including pending work. A destination alone does not imply
that the command has shipped. `main.go` returns 0 on success and 1 on command
errors (including failed probes). `help_cli.go` intercepts `-h`, `--help`
anywhere and `help` immediately after a command before IO. T12a owns that
interception, direct link dispatch and redaction of parser errors.

| Old command and aliases | Arguments | Exit | Destination |
| --- | --- | --- | --- |
| `providers`, `presets` | none | 0/1 | providers.rs |
| `provider` | id | 0/1 | providers.rs |
| `provider add`, `set` | preset [key] [k=v …] or name k=v …, set takes id k=v … | 0/1 | providers.rs, fields.rs |
| `provider key`, `icon` | id key, id picture-or-name | 0/1 | providers.rs |
| `provider fallback` | id [provider/model … or group/id … or none] | 0/1 | providers.rs |
| `provider rm`, `remove`, `delete`, `off`, `on`, `listed` | id, listed requires yes/no | 0/1 | providers.rs |
| `provider models`, `refresh`, `fetch` | id, models also takes ids, +id -id changes, all, none or best | 0/1 | providers.rs, network.rs |
| `provider test` | id [--as codex or claude-code] [model …] | 0/1 | network.rs |
| `provider refresh-every`, `auto-include` | id [duration or off], id [rules … or none] | 0/1 | controls.rs |
| `provider budget`, `budgets`, `queue` | id [day/week/month amount or off], id [length [seconds]] | 0/1 | controls.rs |
| `provider rpm`, `first-token`, `at-once`, `accounts-at-once` | id [n or off], at-once also takes default | 0/1 | controls.rs |
| `provider quota-rest`, `rest-cap` | id [duration, default, off], quota-rest also takes until HH:MM[+hh:mm] | 0/1 | controls.rs |
| `import` | [-y or --yes] magpie://import?…, magpie:import?…, their moepie equivalents or https://usemagpie.ai/import#… | 0/1 | import.rs, core providers |
| `gateway-key`, `gateway-key list` | none | 0/1 | keys.rs |
| `gateway-key add`, `rotate`, `remove` | name [--key value or --key -], rotate/remove take id | 0/1 | keys.rs |
| `gateway-key move`, `models`, `accounts` | id place (from 1), id [all or scoped identifiers …] | 0/1 | keys.rs |
| `gateway-key quotas`, `issuer` | id [on/off] | 0/1 | keys.rs |
| `gateway-key limit` | id [list, off, reset [n], remove n, [add] day/week/month/Nd/Nh [--tokens N] [--cost USD] [--cache-reads]] | 0/1 | limits.rs |
| `gateway-key issue` | --ttl duration [--name name] [--models csv] [--accounts csv] [--tokens n] [--cost usd] [--from id] [--json] | 0/1 | keys.rs |
| `gateway-key oidc` | [list], remove id, add --key id [--repo owner/name] [--owner o] [--ref r] [--environment e] [--claim k=v]… [--issuer url] [--audience aud] [--ttl duration] | 0/1 | oidc.rs (batch 2), shared core access::oidc owned by the management API |
| `models`, `sync` | [agent], sync takes no arguments | 0/1 | models.rs, network.rs (batch 2) |
| `model name/rename`, `efforts/effort/levels`, `context/ctx`, `output/max-output`, `wire/upstream`, `id`, `alias` | model [value or --reset], efforts also accepts off | 0/1 | models.rs (batch 2) |
| `model spec/specs-of` | model [--reset or --context/--ctx/--window n, --output/--max-output n, --vision/--images/--multimodal on/off, --reasoning/--efforts/--effort/--levels csv] | 0/1 | models.rs (batch 2) |
| `model price/cost`, `names/ls/list`, `prices`, `wires`, `ids`, `aliases`, `specs` | price takes model [rates [--tier threshold rates] or --reset], others list | 0/1 | models.rs (batch 2) |
| `model enable/disable`, `disabled/list-disabled`, `suffix/suffixes`, `compact/full-context` | model …, list, [agent] [mode], [on/off/size] respectively | 0/1 | models.rs (batch 2) |
| `visible` | [agent [csv, all, --only-picked or --show-new]] | 0/1 | models.rs (batch 2) |
| `groups`, `group [show]`, `group add/new`, `set/edit`, `rm/remove/delete` | list, id, name k=v …, id k=v …, id … | 0/1 | groups.rs (batch 2) |
| `group pick/use`, `copy/duplicate/dup/clone`, `template/templates/tpl`, `auto/found`, `restore/unhide` | id model, id [name], [kind [name]], [on/off/skip providers… or none], id | 0/1 | groups.rs (batch 2) |
| `group rule/rules` | group, add/new group words…, rm/remove/delete group n, mv/move group n to, classifier/classify group model | 0/1 | group_rules.rs (batch 2) |
| `provider pool` | id [--accounts csv [--for duration]] [--cap percent/off] [--stop on/off] [--careful on/off] | 0/1 | `pool.rs` covers API keys. F2 still needs subscription selection, timers and limits. |
| `provider account-models/account-model`, `account-cap/account-caps`, `account-concurrency/account-limit`, `account-weight/account-weights` | id [account or key [ids/all, percent/off [--window name], n/off/default, weight/default]] | 0/1 | `pool.rs` covers API keys. F2 still needs model, weight and concurrency edits for subscription accounts. |
| `usage` | [--csv [--account name]] [today/day, 7d/week, 30d/month, all, --days n or --last duration] | 0/1 | usage.rs (batch 2) |
| `accounts import` | codex or claude, selected files, optional `-y` or `--yes`. Codex also accepts `--access-only`. | 0/1 | [Offline account export coverage](account-import-coverage.md) |
| `sessions`, `quota/quotas` | all forms | 1 pending support | T4-6 covers sessions. F2 must test the quota command, including waiting for an available account. |

`providers_cli.go` accepts `id name url/chat/openai responses address anthropic
gemini decide workspace project location credentials impersonate region/plan key
catalog models website keys balance balance.path balance.method balance.token
access.key access.secret models.url codex prompt additional-tools patience
user-agent/ua search compaction unmasked free context context.MODEL family/tag
routing/strategy icon header.NAME`. `gateway_keys_cli.go` accepts `accounts`
and custom `--key` values. Its parser rejects `--read-only` on both add and
issue despite the main help text. Never interpret an unknown switch as data.

## First batch boundaries

The CLI uses the selected v2 directory. T12a owns initialization and recovery.
Provider writes compare the previewed revision under `ProviderFile`'s lock.
Key edits use `KeyStore` revisions. Import classification and local parsing
share `providers::import`. The CLI only fetches through `Fetcher` after saving.
`provider test` uses `providers::probe::Probe` with the gateway's clients.
`--as claude-code` first checks that the provider has a Messages relay with an
active key. It then reads `client-shapes.json`, including 0.1 entries, and
filters the saved Claude Code headers. Without a usable sample it exits with
status 1 before contacting the relay. `provider set ID id=...` returns 1 before any
edit until T4-1 can coordinate the agent, group and key references. Reseating
agents after removal or disablement also belongs to T4-1. T3 owns live currency
rates. Without a learned rate, CNY budgets fail and usage estimates use 7.2.
OIDC commands use the shared `access::oidc` store. The CLI lists an unusable
entry with its problem and a removal handle tied to that exact file revision.
A new listing is required after another writer edits the file. The Codex probe
uses default headers until client capture is available. Concurrent adds with
different IDs can still name the same endpoint, as in 0.1.17.

## Second batch boundaries

- `visible` lists existing restrictions. Agent-specific lookups and edits
  (`visible`, `models`, `model suffix`) return 1 pending the T4 registry.
  Global suffix changes are available. Subscription pool, weight and cap
  changes await the F2 command tests. API key model and concurrency edits use the provider store.
- `model id` queries and `model ids` work. Editing or resetting an ID, including
  `group set ID id=...`, returns 1 pending coordinated renames across provider
  selections, key scopes, groups and settings. A display name is independent.
- `model spec` checks all options on detached snapshots and saves gateway
  settings before provider context. A second-write failure lists the saved
  fields. `model_prices.rs` parses rates and tiers. Usage aliases are resolved
  for summaries and their clear marks. CSV exports and billing use the recorded identity.
- `provider budget` and `gateway-key limit` use prices alone in `UsageView`.
  In 0.1.17 both `usage/provider_spend.go` and `budget/budget.go` use `Visit`,
  which counts calls hidden by `usage/cleared.go`. The same holds for
  `budget_status` in `controls.rs` and `limits.rs`. See
  `alias_clear_hides_the_summary_but_keeps_provider_and_key_spend`.
- `usage` reads the retained currency setting for display only. Unknown or
  unreadable settings default to USD. CNY displays warn on stderr. CSV is USD.
  The two key tables prefer current labels, then the latest nonempty names
  within the selected period, then the recorded IDs. Provider matching accepts
  both v2 IDs and 0.1.x fingerprints within the same provider. See
  `usage_names_follow_renames_for_both_provider_ids_and_old_fingerprints`.
  The usage API retains the original record fields. CSV applies
  [spreadsheet quoting](05-usage-and-ledger.md#reported-calls-csv-and-clearing) on export.

## Test map

Names on the right are in `tests/unit-rust/tests/cli_manage.rs` or its
`cli_manage/` modules unless a file
or follow-up task is named. A mapping identifies the scenario, including
partial coverage where a real service would be required.

| 0.1.17 tests | 0.2 scenario or owner |
| --- | --- |
| `TestGatewayKeyCLI`, `TestGatewayKeyCLIOwnValue`, `TestGatewayKeyCLIMove` | `list_move_rotate_remove_and_stale_writes` |
| `TestGatewayKeyModelsCLI`, `TestGatewayKeyAccountsCLI`, `TestGatewayKeyQuotasCLI`, `TestGatewayKeyIssueCLI` | `issue_requires_a_live_issuer_and_cannot_expand_its_scope` |
| `TestGatewayKeyLimitCLI`, `TestGatewayKeySeveralLimitsCLI` | `limits_replace_by_window_and_reset_only_the_requested_slot` |
| `TestGatewayKeyListWithReadOnlyMigration` | T1-8 owns legacy data migration |
| `TestGatewayKeyOIDCCLI` | `oidc_commands::github_issuance_defaults_and_ordered_claims`, `oidc_commands::bad_flags_and_scopes_leave_no_rule_file`, `oidc_commands::removal_handles_cannot_delete_a_different_broken_entry` |
| `TestProviderSetFree`, `TestProviderRoutingPair`, `TestRPMCmd`, `TestAtOnceCmd`, `TestFirstTokenCmd`, `TestQuotaRestUntil`, `TestRestCapCmd`, `TestRestMinutes` | `provider_fields_and_controls_keep_stable_ids_and_reject_partial_edits`, `provider_timing_and_decision_fields` |
| `TestProviderSetBalanceMethod`, `TestProviderUserAgentPair`, `TestProviderCompactionPair`, `TestBudgetCmd` | `provider_options_survive_one_edit_and_reset_without_wiping_other_fields` |
| `TestProvidersCmdSaysUnreadable` | `icons_wait_for_validation_and_unreadable_files_stay_intact` |
| `TestProviderAddressMovesALocalServer`, `TestProviderAddressPairs`, `TestProviderAddVertexPairs`, `TestProvidersShowVertexCredentials` | `vertex_and_local_addresses_do_not_expose_credential_files` |
| `TestProvidersShowVertexWithoutProject`, `TestProviderTestVertex` | Vertex validation and request construction in the core provider tests. No live credentials or Google requests in CLI tests. |
| `TestProviderDecidePairs`, `TestRemoteMagpieAddReportsModels` | `provider_timing_and_decision_fields`, `remote_add_keeps_the_provider_on_fetch_failure` |
| `TestProviderRefreshCmd` | `add_fetch_import_and_probe_use_only_the_selected_upstream` |
| `TestRefreshEveryAndAutoIncludeCmds`, `TestProviderModelsAddsRemovesAndSaysWhatItReplaced`, `TestProviderModelsBest` | `auto_include_uses_cached_rows_and_does_not_undo_them_on_clear`, `provider_fields_and_controls_keep_stable_ids_and_reject_partial_edits` |
| `TestModelsSayWhatIsNotExposed`, `TestGroupMemberNotExposedSaysHow` | `list_names_wires_disabled_and_saved_agent_restrictions`, `group_edits_keep_references_and_reject_invalid_changes` (shorter diagnostics) |
| `TestProvidersSaySignedOut`, `TestShowMovedProvider` | F2 must check the signed-out label and the replacement plugin name in the provider listing. |

Additional tests cover import origin and size limits in `cli_import.rs`, direct
link diagnostics in `cli_args.rs`, and the no-confirmation boundary in
`importing_requires_confirmation_before_network_or_files`.

The second batch uses the same test directory. Old test names omit `Test`.
Each row groups related cases by their nearest behavioral check or owner.

| 0.1.17 cases | 0.2 scenario or owner |
| --- | --- |
| `ModelNameCmd`, `ModelWireCmd`, `ModelCompactCmd`, `ModelIDsKeepTheirSpace`, `ModelSuffixCmd`, `ModelSuffixIDCmd`, `ModelSuffixFirstCmd`, `ModelDisableCmd`, `ModelWireResetWildcardNamesTheModelsThatKeepAName`, `ModelWireResetWildcardRefusalNamesTheModelsThatKeepAName`, `ModelWireNamesTheModelsWithAStarInTheirOwnName`, `ModelWireWildcardSaysTheModelsItDoesNotReach`, `ModelWiresCmd`, `ModelWiresCmdSkipsANameOfOnlyWhitespace`, `ModelWireResetRefusesANameThereIsNot`, `ModelWireResetAfterTheProviderIsGone`, `ModelWireResetUnderAProviderShownAsTheGoneId` | `list_names_wires_disabled_and_saved_agent_restrictions`, `reset_requires_an_override_and_handles_a_removed_provider` cover the stored settings and effective wire names. Example prose and layout changed. |
| `ModelPriceCmd`, `ModelPricesCmd`, `ModelPriceResetAfterTheProviderIsGone`, `ModelPriceResetTakesTheKeyThePriceIsStoredAt`, `ModelPriceResetByTheNameTheUserAsksFor`, `ModelPriceResetSaysWhenThereIsNoPriceToTakeAway`, `PriceFrom`, `ModelPriceCmdSaysWhereThePriceCameFrom`, `ModelAliasCmd`, `ModelPriceTierCmd` | `prices_sort_tiers_and_usage_aliases_do_not_change_wire_names`, `reset_requires_an_override_and_handles_a_removed_provider`, `usage_aliases_leave_routes_prices_exports_and_persisted_ids_intact`. Price source explanations are shorter. |
| `ModelHelpNamesThePricesListing`, `ModelUsageAlignsEveryDescription`, `ModelUsageSaysPerProviderOnce`, `ModelUsageGivesEveryCommandADescription`, `ModelCmdQuotesAWildcardInEveryCommandItShows`, `CloseMatches`, `ModelWireExampleIsAModelTheUserIsShown`, `ModelWireExampleStandsOnAModelWithNoNameOfItsOwn`, `ModelUsageLinesUpItsDescriptions`, `ModelUsageGivesEveryCommandItsOwnDescription` | Clap help and terse diagnostics replace styled alignment, spelling suggestions and command examples. `cli_args.rs` covers early help and redaction. |
| `ModelLimitCmd`, `ModelOutputCmdWithinTheWindow`, `ModelLimitCmdOnAProviderTheCatalogHasNot`, `ModelLimitCmdResetsAModelTheProviderHasNot`, `ModelLimitCmdResetsALimitOfAProviderThatIsGone`, `ModelLimitCmdResetsTheKeyTheEntryIsStoredUnder`, `ModelLimitCmdSaysWhereResetGoes`, `ModelLimitCmdSaysWhenThereIsNoLimitToTakeAway`, `ModelLimitCmdZeroNamesEveryModelOfTheProvider`, `ModelLimitCmdResetDoesNotPointAtAnotherProvidersModel`, `ModelLimitCmdSaysWhatALimitIsInTheVerbOfItsOwnCommand`, `ModelSpecCmd` | `spec_stages_every_field_before_either_store_is_opened_for_writing`, `spec_reports_the_committed_fields_if_provider_backup_fails`, `reset_requires_an_override_and_handles_a_removed_provider`. Checks focus on saved fields and reset errors. |
| `ModelIDCmd`, `GroupSetID` | Read-only until coordinated ID changes can update all references together. See `list_names_wires_disabled_and_saved_agent_restrictions` and `group_edits_keep_references_and_reject_invalid_changes`. |
| `ModelSuffixAgentCmd`, `VisibleKeyLowered`, `WSLAgentByIDInModelsAndVisible` | T4 must resolve Agent aliases and WSL instances. `list_names_wires_disabled_and_saved_agent_restrictions` checks the interim behavior. |
| `GroupUsesTakesTheOneMMarkOff`, `ParseRoutingStays`, `ApplyGroupPairs`, `GroupAddSetRemove`, `GroupRenameSaysTheIDStays`, `GroupAddDecisionModels`, `GroupMembersFast`, `GroupSetLevels`, `GroupPick`, `GroupCopyCLI`, `GroupWeightCLI`, `FallbackCmdTakesGroup` | `group_edits_keep_references_and_reject_invalid_changes` and `group_edit.rs` cover group edits. Selection of decision models and fallback targets also depends on the configured catalog. |
| `GroupAutoSkip`, `GroupPatternsCLI`, `GroupTemplateCLI` | `patterns_and_automatic_groups` and `group_author.rs` |
| `GroupMembersWithEfforts`, `ParseTokens`, `GroupRuleCmd`, `GroupRuleIntentCmd`, `GroupMemberNames`, `GroupRuleSeveralModelsCmd`, `GroupRuleTimeZoneCmd` | `rules_resolve_members_validate_time_and_prune_removed_targets` and `group_rules.rs` |
| `UsageCSV`, `UsageProviderKeys`, `UsageShowsCallsNotThroughMagpie`, `UsageAskedAtMidnight`, `UsageSaysCallsUnpriced`, `UsageSaysCredits`, `UsageRollingWindow`, `UsageRollingWindowRejectsJunk`, `UsageRollingWindowWithAccount` | `usage_period_aliases_rolling_windows_and_account_export`, `usage_ranks_sessions_and_excludes_rejected_calls`, `invalid_usage_does_not_open_a_store`, `usage_aliases_leave_routes_prices_exports_and_persisted_ids_intact` |
| `AccountCapCmd`, `AccountWeightCmd`, `PoolCmd`, `PoolCmdOffFor`, `ParseOffFor` | `key_specific_model_lists_and_limits_accept_labels_and_stable_ids` checks refusal without writing. F2 must exercise subscription caps, weights, temporary exclusions and duration parsing. |
| `AccountModelsCmd`, `AccountConcurrencyCmd` | `key_specific_model_lists_and_limits_accept_labels_and_stable_ids` covers API keys. F2 must check those selectors on subscription accounts. |
