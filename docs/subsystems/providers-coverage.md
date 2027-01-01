# Provider configuration coverage

Scope covers `internal/provider` at `53919f2f82` (0.1.17), provider records, file
updates, API keys, request settings and the built-in preset table. Names below
use `file.TestName` for `file_test.go`. A Rust test name identifies only the
assertions described in its row. The other assertions in a mixed Go test stay
with the indicated batch. This library adds no HTTP route or conformance
scenario. See [storage and field ownership](03-providers-and-accounts.md)
and the [catalog implementation and test map](catalog-coverage.md).

## Preset reference

The [reference JSON](../../tests/unit-rust/fixtures/presets-0.1.17.json) is the
output of the Go initializers, independent of the Rust parser. To reproduce it
from the pinned tree, take `internal/provider/presets.go` from `type Kind` to
`// Presets lists` and `var presetAliases` to `// Preset finds` into an isolated
Go main package. Copy `AzurePreset`, `MLXServePreset`, `LlamaCppPreset`,
`OMLXPreset`, `OpenCodeGoChat`, `OpenCodeGoAnthropic`, `RemoteMagpiePreset` and
`VertexPreset` from the same tree. Give `Hosts` and `Images` the JSON tags
`hosts,omitempty` and `images,omitempty` so the export includes both internal
fields. Encode `presets` in slice order with `encoding/json` and encode `aliases`
as ID to `[preset, region]`. Pretty-printing changes only JSON formatting.
No feed, live model list, user directory or network is involved.

The raw TOML arrays and alias map must match the JSON, including absent fields,
array order and case. The typed embedded records must also match. There are 65
entries (40 vendor, 19 relay, 5 local, 1 remote), 66 regions and four aliases.
The configuration rules alongside those arrays have their own behavior tests.

## Rust test index

All names below are in [the Rust test suite](../../tests/unit-rust/tests/).

| Reference | Test |
| --- | --- |
| Data | `provider_presets::all_go_presets_regions_and_aliases_match_field_for_field` |
| Picker | `provider_presets::picker_keeps_old_ids_regions_and_their_own_links` |
| Defaults | `provider_presets::special_defaults_only_apply_to_the_named_presets` |
| Resource | `provider_addresses::resource_addresses_use_the_v1_base_only_on_their_own_hosts` |
| Regional | `provider_addresses::regional_runtime_and_mantle_addresses_have_distinct_defaults` |
| Gateway | `provider_addresses::gateway_bases_keep_explicit_urls_and_distinguish_split_paths` |
| Edit | `provider_settings::f2_edits_keep_private_fields_and_only_explicit_keys_replace` |
| Promote | `provider_settings::promote_stop_and_remove_preserve_labels_and_last_enabled` |
| Timer | `provider_settings::timed_stops_wake_at_the_deadline_and_manual_changes_cancel_them` |
| Rotate | `provider_settings::rotated_credentials_keep_their_id_position_and_restrictions` |
| Bulk | `provider_settings::bulk_changes_are_ordered_deduplicated_and_atomic` |
| Plans | `provider_settings::plans_select_endpoints_keep_the_mirror_and_narrow_protocols` |
| Mirror root | `provider_settings::mirror_root_has_no_trailing_slash` |
| Region hosts | `provider_settings::unknown_paths_distinguish_official_regions_from_custom_mirrors` |
| Region schemes | `provider_settings::official_hosts_keep_the_selected_region_scheme` |
| Reserved | `provider_settings::provider_ids_cannot_shadow_reserved_names` |
| First key | `provider_settings::first_key_must_be_enabled_even_when_the_next_key_is_active` |
| Mixed hosts | `provider_settings::keyless_readiness_requires_every_host_to_be_local` |
| Bases | `provider_settings::bases_and_readiness_distinguish_local_drafts_and_external_hosts` |
| Body | `provider_settings::extra_fields_expand_values_only_keep_precision_and_protect_the_conversation` |
| Form | `provider_management::f2_forms_and_credential_refs_follow_the_openapi_schema` |
| Order | `provider_management::ordering_uses_a_complete_permutation_without_enabling_a_stopped_key` |
| Public | `provider_management::fallback_credentials_and_decision_urls_obey_preset_data_and_overrides` |
| Disk | `provider_store::storage_round_trip_preserves_extensions_and_private_file_modes` |
| Repair | `provider_store::bad_edits_are_set_aside_once_never_publish_and_recover_after_repair` |
| Refuse | `provider_store::invalid_or_conflicting_writes_never_change_disk_or_snapshot` |
| Revision | `provider_store::parent_revision_is_checked_under_lock_even_after_delete_and_recreate` |
| Generation | `provider_store::restoring_identical_fields_never_revives_a_stale_form` |
| Processes | `provider_store::independent_processes_keep_each_others_edits` |
| Future | `provider_errors::newer_versions_block_every_write_without_backup_or_publication` |
| Paths | `provider_errors::diagnostics_locate_structural_and_semantic_errors_without_quoting_input` |

## File, identity and editing

| Go test | Actual assertion and destination |
| --- | --- |
| `provider.TestPresetKeepsHeaders` | Keep the OpenRouter preset, trim header names and values, remove the empty name. Body checks header cleanup. |
| `provider.TestPresetHeaderHints` | Anthropic workspace and OpenRouter title hints exist. Data compares the complete hint lists. |
| `provider.TestAddNameWithoutLatin` | Host or local fallback slug and numbered duplicate IDs and names. Batch 7 creation policy, then 9 CLI. The store requires an explicit ID. |
| `provider.TestAddSecondOfPreset` | Separate first and second workspaces, reject a duplicate, allow an explicit ID, edit only the first. Disk rejects duplicate IDs, Processes keeps independent edits. Batch 7 owns automatic names and duplicate detection by settings. |
| `store_errors.TestProviderWritesKeepInvalidFile` | Each writer refuses broken bytes and directory targets without replacing them. Repair and Refuse exercise the provider writers. Old group, mirror, login and import operations belong to 5, sync, Phase 2 and 8. |
| `store_errors.TestFixV1KeepsInvalidFile` | A model-list repair cannot overwrite a broken file or change the base. Repair checks the store barrier. Fetch repair belongs to 4b. |
| `store_errors.TestProviderWritesKeepValidFile` | Adding, saving and restoring another provider preserve the first key and group. Processes checks independent records, group restore belongs to 5 and 8. |
| `store_unreadable.TestFileErrorSaysUnreadable` | Go distinguishes absent, valid and malformed input but its tolerant reader falls back to empty. Repair keeps the previous snapshot and reports missing input too. |
| `store_unreadable.TestWriteErrorsSayLeftUnchanged` | Refuse an edit and explain recovery. Repair checks the error and original bytes, Paths checks safe locations. Batch 7 owns client-facing guidance. |
| `store_unreadable.TestStoredRefusesUnreadable` | Provider and group readers reject unreadable data even with earlier valid state. Repair for providers, 5 for groups. First use requires explicit creation. |
| `store_unreadable.TestStoreReplacesAtomically` | A different file replaces the old one, both records survive, Unix mode 0600, no stray temporary file. Disk checks old open handle, mode and cleanup. Processes checks multiple records. |
| `stored.TestStoredParsedOnceUntilTheFileChanges` | Cheap repeated reads, visible writes and external edits, last valid picks after corruption. Disk and Repair check immutable snapshots and explicit reload. No Go allocation threshold or automatic watcher here. Batch 7 schedules reloads. |
| `save_unchanged.TestSaveUnchangedTellsNoAgent` | Equal saves keep bytes and suppress notification. A key change updates storage and notifies once. Disk checks bytes, revision and rotation. Notifications belong to service assembly. |
| `keep_secrets.TestProvidersFileWithBOM` | A BOM must allow access credentials to survive an unrelated save. Disk exercises BOM and private maps, Edit retains private access fields. Batch 8 imports the actual legacy layout. |
| `keep_secrets.TestSyncKeepsAccessKey` | Restore or mirror keeps omitted access fields for the same key, replaces supplied values, drops unrelated credentials and preserves caller-owned headers. Batch 8 and sync. |
| `keep_secrets.TestAddCopyKeepsAccessKeySecret` | A copy inherits the secret unless it has its own. Batch 7 copy action. |
| `keep_secrets.TestPlanCardWithoutAccessKey` | No outgoing usage read without an access key and no duplicate keyless card. Phase 2. |
| `zeroed_1505.TestZeroedProvidersReadFromBackup` | Go silently serves the preceding generation on zeroed input. Repair rejects unreadable input, retains the last live snapshot, copies the damage and waits for repair. Batch 8 handles old backup recovery. |
| `zeroed_1505.TestWritePrivateSyncsBeforeRename` | `failed_sync_leaves_only_the_original_file` injects a sync failure after writing the temporary file in `fs_store`. It checks the error, the original bytes and the absence of temporary files. Refuse covers other write failures. |
| `zeroed_1505.TestZeroedLoginsReadFromBackup` | Keep a recovery notice, restore prior logins and preserve the damaged copy. Phase 2. |
| `zeroed_1505.TestZeroedLoginsWithoutBackupKeptAside` | Preserve zeroed bytes separately from the good copy. Phase 2. |
| `zeroed_1505.TestZeroedMigrationsReadFromBackup` | Preserve the completed migration and recovery notice. Batch 8. |
| `symlink.TestPrivateWritesKeepSymlink` | Preserve an existing link, replace its target and tighten permissions. Existing Unix tests `fs_store::a_symlink_stays_and_its_file_is_written` and `fs_store::private_files_are_closed_to_others_and_shared_ones_keep_their_mode` exercise the primitive. |
| `clone.TestHeldAllUnshared` | Editing keys, headers, models or a nested account list must leave held records intact. Disk checks the old key snapshot. Rust shared snapshots expose immutable references. |
| `shared_all.TestFindCopiesTheOneItGives` | Isolation for returned keys, model lists and headers with a per-lookup allocation budget. Disk checks snapshot isolation. Go allocation counts do not apply. |
| `shared_all.TestFoundOnceAsksEachGroupOnce` | Resolve each group once within a held read. Batch 5. |
| `off.TestProviderOffKept` | Disabled records retain settings, can be ready, disappear from catalog, return after re-enable and retain retired subscription picks. Disk and Edit for persistence and readiness, 4b and 5 for exposure and resolution, 8 for retired accounts. |
| `stored_id.TestStoredOddIDSavedAndRenamed` | Save and rename a previously hand-written dotted ID while restricting new IDs. Version 1 accepts a single safe segment. Batch 8 handles old IDs, batch 7 controls creation and rename. |
| `import_lan.TestKeylessRelayOnOwnNetwork` | Import a LAN relay without a key, refuse an internet relay and accept private, CGNAT, local-name and IPv6 LAN addresses on save. Bases checks readiness for local and public addresses, including both sides of the CGNAT upper bound. Batch 7 controls admission and batch 8 handles old records. Import from apps is separate. |
| `importapps_reserved.TestImportNamedAsSubscription` | Mark subscription names as taken and allocate separate IDs for imported relays without changing the login. Batch 8 and import. |
| `importapps_reserved.TestImportNeverReplacesASubscription` | Refuse replacement of a subscription and do not persist the relay key. Import and Phase 2. |
| `importapps_reserved.TestImportRenamedInPicker` | Keep the chosen name for an imported provider or append as a key to the selected destination. Import. |
| `importapps_reserved.TestImportLinkNamedAsSubscription` | Imported links must avoid reserved subscription IDs. Import and Phase 2. |
| `autoref.TestProviderNamedAuto` | Reserve `auto` for new providers, renames and plugin IDs. A previously saved `auto` still resolves and takes precedence over generated group names. Batches 5, 7 and 8. The file reader can represent the old ID. |
| `copy.TestAddCopy` | Copy with inherited or explicit keys, preserve metadata, allocate a free name and reject missing source. Batch 7 management actions and 9 CLI. |
| `rename.TestRename` | Old IDs resolve until reused, references in groups, fallbacks, settings and catalog move with the provider. Batches 4b, 5, 7 and 8. Ordinary edits cannot change ID (Refuse). |
| `rename.TestRenamesByWhenTheIDWasTaken` | Reuse splits ownership at each timestamp and damaged input keeps earlier attribution. Batches 6a and 8 use `history` and deleted records. |
| `rename.TestSiteOf` | Derive a site name from a host. Batch 7 naming. |
| `provider_order.TestProviderOrder` | Explicit order influences bare resolution and automatic groups and survives append and rename. Batches 4b, 5 and 7. File order is retained in 4a. |
| `provider_order.TestMirrorOrder` | Merge remote and local order, preserve unlisted IDs and ignore empty input. Sync after batch 8. |
| `provider_order.TestOrderKeepsAPluginsPlaceByEitherID` | Plugin IDs and former IDs can name the same slot. Phase 2 plugins. |
| `provider_order.TestSyncedOrderKeepsAPluginsPlaceNamedBoth` | Keep both names across sync and distinguish unsigned accounts. Phase 2 plugins and sync. |
| `fold.TestFoldCopies` | Merge compatible copies and preserve key names, references, usage, weights and overrides exactly once. Batch 8. |
| `fold.TestFoldCopiesIntoOneOn` | Choose an enabled head and keep the stopped copy. Batch 8. |
| `fold.TestFoldCopiesUnreadable` | No fold or overwrite on broken input. Batch 8, store refusal in Repair. |
| `fold.TestImportFoldsAKeyAnEntry` | Import compatible entries as labeled keys while keeping distinct providers. Import after batch 8. |

Revision and Processes add races between two editors of one provider, delete and
recreate, and three processes making ten changes each followed by a stale writer.
Future exercises all file entry points, changed layouts, version last, BOM and
versions above 32 bits. Paths checks unknown, missing, mistyped and invalid fields,
including a typo in the third provider's first key. Form checks required and
allowed OpenAPI fields, option schema and secret exclusion. These are new
conditions of the versioned format and F2.

## API keys and per-key plans

| Go test | Actual assertion and destination |
| --- | --- |
| `keys.TestSeveralKeys` | Add, reject duplicates, label, promote, stop, promote a replacement and protect the last enabled key from removal or stop. Promote and Order. |
| `keys.TestKeyProtocol` | Reject unknown protocols, retain restrictions through promotion, narrow endpoints only for a restricted key. Plans, Order, Rotate and Paths. |
| `keys_bulk.TestSplitKeys` | Split quoted, whitespace and punctuation-separated pastes, drop repeats in first-seen order and ignore empty input. Bulk. |
| `keys_bulk.TestAddKeys` | Count added and repeated values, retain head and protocol, reject empty and all-known batches. Bulk. Per-key rest identifiers belong to 5. |
| `keys_many.TestRemoveKeys` | Remove several including the head, keep survivors ordered and stopped keys stopped, reject no matches or loss of all enabled keys. Bulk and Promote. |
| `keys_thousand.TestRestKeysIsRestKey` | Shared provider rest ID for one active key, separate suffixes for several. Batch 5 uses opaque IDs. |
| `keys_thousand.TestKeysOnDropsRepeats` | Ignore repeated keys, blanks and disabled entries. Bulk deduplicates pastes, Edit and Refuse reject duplicate records. Batch 8 must normalize old duplicates. |
| `keys_thousand.TestServingReadsListsOnce` | Read lists once for 1,001 keys and allow unknown keys while respecting explicit lists. Batch 4b. Bulk checks 1,000 distinct additions only. |
| `keys_thousand.TestKeyReadsEightAtOnce` | Bound parallel balance, model and quota reads and keep all 31 cards. Batch 4b and Phase 2. |
| `keys_thousand.TestKeySlots` | A per-provider slot releases capacity and honors cancellation. Batch 4b and Phase 2 probes. |
| `key_replace.TestReplaceKeyKeepsItsPlace` | Rotate primary and secondary, keep labels, weight, protocol, disabled state, model picks, proxy and concurrency, reject bad edits and allow no-op. Rotate and Disk. IDs stay stable across rotation. |
| `key_off_until.TestKeyTimedOffComesBack` | Promote another key during a timed stop, restore on deadline, clear durable timers once. Timer checks effective state, cleanup and idempotence. Batch 7 schedules persistence. |
| `key_off_until.TestKeyOnByHandForgetsItsTime` | Manual stop clears the timer, elapsed time wakes immediately, final enabled key protected. Timer. |
| `key_off_until.TestKeyUnreadableTimeIsOn` | Malformed stopped-key deadline counts as due. Timer. |
| `account_order.TestAccountOrderValidation` | Only a full permutation of existing IDs is accepted. Order. |
| `account_order.TestAccountOrderKeysAllRoutingModes` | Preserve display and enabled order, protocol, disabled state, selected head and routing policy. Invalid orders leave disk intact. Order tests a retained policy, batch 5 exercises all routing modes. |
| `account_order.TestAccountOrderSideLoginsAllRoutingModes` | Preserve auth, mode, disabled rows and switch order across side logins. Phase 2. |
| `account_order.TestAccountOrderCodexSurvivesRememberAndSwitch` | Remember and switch retain rank and failed auth write restores order. Phase 2. |
| `account_order.TestAccountOrderRankSurvivesDedupe` | Keep rank while deduplicating newer login data. Phase 2. |
| `key_plans.TestKeyPlanEndpoints` | Coding, API and agent keys get distinct bases. A mirror keeps its origin. Plans resolves a single key without changing its parent. |
| `key_plans.TestKeyPlanServing` | Restrict models by plan and remove that restriction for an unmixed pool. 4b and 5. |
| `key_plans.TestKeyPlanOldConfigsUnchanged` | No plan field or routing changes for a single plan. Plans checks omitted field and endpoint fallback. Catalog and serving views belong to 4b and 5. |
| `key_plans.TestSetKeyPlan` | Allow plan IDs only on supporting presets, elide the provider default, reject unknown plans. Plans. |
| `key_plans.TestKeyPlanModelList` | Ask only a listing key, combine static and fetched models and track serving keys. 4b. |
| `key_plans.TestKeyPlanViews` | Derive one listing view per plan, each with its own key and base. 4b. |
| `models_perkey.TestKeyWithNoListStillServes` | A key without its own list remains eligible, private lists constrain others and fetch preserves the saved order. 4b and 5. |
| `key_allowance_started.TestKeyAllowanceElapsedResetStartsAgain` | Restart allowance timing after reset and retain it on a failed fetch. Phase 2. |
| `key_quota_last.TestKeyQuotasKeepLast` | Failed reads retain earlier per-key quota and balance with timestamps, never share them with a new key. Phase 2. |
| `zhipu_two_keys.TestZhipuSecondKeyKeepsItsCard` | A second key keeps its own last good card across transient failures but genuine key errors remain visible. Phase 2. |
| `account_weight.TestSetAccountWeight` | Validate login weights, fold case, trim defaults and reject API-key channel for subscription edits. Phase 2. Bulk and Rotate only check API-key weights. |
| `account_weight.TestAccountWeightMovesWithRename` | Move subscription weights on account rename. Phase 2. |
| `account_settings.TestAccountSettingsKept` | Persist and clear account tools, body, quota rest and timeouts alongside a live account. Phase 2. Edit and Disk exercise private record retention. |
| `account_order_plugin.TestAccountOrderPluginAccounts` | Display and routing show the same plugin account order. Phase 2. |

## Request settings

The configuration library stops before the network. Protocol signing, header
merging and probe traffic remain with the protocol and service callers. Proxy
inheritance and `direct` are exercised by Rotate and Edit, invalid proxy schemes
by Refuse and Paths. The form bounds are checked by Form and Paths. There is no
`proxy_test.go` in the pinned package.

| Go test | Actual assertion and destination |
| --- | --- |
| `extrabody.TestExtraBodyTested` | Three probes receive different test sessions in their extra fields. Batch 4b supplies probe IDs, batch 7 wires the request. |
| `extrabody.TestExtraBodyOK` | Reject empty, reserved and repeated names after trimming and removing `!`. Body. The JSON parser rejects invalid raw JSON before an overlay is built. |
| `extrabody.TestExtraBodyReadByHand` | Go silently drops malformed overlays and reserved names and trims others. Version 1 rejects bad edits and retains the last snapshot (Body, Repair, Paths). Batch 8 handles untyped legacy input. |
| `extrabody.TestWithExtraBody` | Fill missing fields, force overrides, keep client values, expand nested session and worker IDs, preserve large integers and angle brackets, pass through nonobjects, account requests and empty settings. Body. The Codex exception belongs to Phase 2. |
| `conversation.TestHeadersTakeTheConversation` | Probes share a fresh session between headers and body, lists get independent IDs. Batch 4b and 7. |
| `conversation.TestSentHeaders` | Expand IDs without mutating stored templates, filter line breaks and use a thread fallback. Body for expansion and filtering. Batch 7 generates missing sessions and checks the actual signed request. |
| `conversation.TestExtraBodyThread` | Root and worker IDs can differ. A missing thread falls back to session. Detect when a thread is needed. Body. |
| `authheader.TestAuthHeaderChoice` | Relay selection between combined, API key and bearer auth depends on protocol, official host and override. Paths rejects unknown overrides. Batches 3b and 7 build headers. |
| `authheader.TestBothAuthRefused` | Only matching responses indicate a dual-auth refusal. Batch 3b. |
| `authheader.TestRetryOneAuthLearns` | One successful single-header retry is remembered by the next list request. Batches 4b and 7. |
| `authheader.TestRetryOneAuthBearer` | Learn bearer after the other attempts fail and let an explicit edit replace that choice. Batches 4b and 7. |
| `authheader.TestListLearnsOneAuth` | Model list retrieval learns and stores a working API-key header. Batch 4b. |
| `authheader.TestRetryOneAuthOnlyOnThatRefusal` | Do not retry an ordinary invalid credential or an explicit choice. Batches 4b and 7. |
| `userheader_case.TestUserHeadersInLowerCaseAreSentOnce` | Lowercase user-agent and auth replace defaults exactly once during listing and detection. Batches 4b and 7. |
| `listheader.TestSignMergesListHeaders` | Merge beta tokens into one list and replace ordinary headers. Batch 3b and 7. |
| `test_protocol_headers.TestProviderProbesUseProtocolHeaders` | Messages probes include the API version and each successful result reports HTTP 200. Batch 4b. |
| `user_agent.TestPassesUserAgent` | Effective forwarding depends on account and provider flags. Batch 7 and Phase 2. Form stores the switch. |
| `user_agent.TestAddCopyPassUserAgent` | Copying a provider retains the forwarding preference. Batch 7 copy action. |
| `native_compaction.TestCarriesCompaction` | Transport capability and an explicit opt-in both matter for each model. Batches 3b and 4b. |
| `native_compaction.TestSetNativeCompaction` | Toggle on a compatible provider, reject chat-only activation and copy the cleared setting. Batch 7 capability checks, Form for persistence schema. |
| `insecure_tls.TestInsecureTLSOwnProviderOnly` | A certificate bypass is confined to the selected provider's hosts and can be revoked. Batch 7 transport policy. |
| `insecure_tls.TestInsecureTLSNotForPresetsOrSubscriptions` | Reject insecure requests for built-ins and signed-in accounts even after a manual edit. Batch 7 and Phase 2. No bypass exists here. |
| `unredacted.TestSkipsRedaction` | The effective masking exemption depends on provider type. Batch 7 privacy policy. |
| `sentbody.TestSetBodyLetsItsBytesGo` | Preserve length and replay a large body, release it after use and fail a late replay. Gateway transport, batch 7. |
| `sentbody.TestSetBodyEmpty` | Empty body has no reader or positive length. Gateway transport, batch 7. |
| `backup.TestBackupBalanceToken` | Merge backup tokens and access keys according to whether credentials were included, keep local credentials on a keyless restore. Batch 8 import and later backup support. Edit checks omitted keys only. |
| `backup.TestPluginsCarried` | Include plugin settings, remove secrets recursively from keyless backups and restore enabled and disabled plugins. Phase 2 plugins and backup. |
| `backup.TestNotSignedIn` | Identify subscriptions needing a sign-in after restore. Phase 2. |

## Addresses and native APIs

| Go test | Actual assertion and destination |
| --- | --- |
| `normalize.TestNormalizeAnthropicBase` | Strip a Messages endpoint or version suffix without modifying Chat. Bases. |
| `gemini_api.TestGeminiBase` | Turn generation URLs into bases and supply a default version at the root. Bases. Batch 2b constructs the two generation paths. |
| `gemini_api.TestCustomGeminiProvider` | Save a custom Gemini base, page through a filtered model list with a Google key and keep limits and display names. Bases for URL and Form for the endpoint. Listing in 4b, signing in 2b and 7. |
| `gemini_api.TestFactoryGeminiUnchanged` | Factory keeps a special Gemini base and bearer header. Phase 2. |
| `azure.TestAzureBase` | Expand resource names and recognized host suffixes, discard deployment paths and reject lookalike hosts. Resource. |
| `azure.TestAzurePresetSaved` | Azure needs a resource and uses a common versioned endpoint. Picker, Resource and validation. Native API selection, probes and available models in 4b. |
| `azure.TestAzureModels` | Prefer deployment names, fall back to v1 listing and report missing permissions. Batch 4b. |
| `azure.TestImportAzure` | Import resources by host or name, require an endpoint. Import after batch 8. Resource checks the resulting bases. |
| `bedrock.TestBedrockPreset` | Region order, default endpoints and fallback for old runtime providers. Data, Picker and Regional. Model protocol, inference profiles, listing and imports in 4b and 8. |
| `bedrock.TestBedrockAuth` | Sign Messages differently from Chat and Responses. Batches 3b and 7. |
| `bedrock.TestBedrockTestAsksCompletionTokens` | Protocol-specific token fields in probe requests. Batch 4b. |
| `bedrock_mantle.TestBedrockMantlePreset` | Different regional availability and list policy from runtime. Data, Picker and Regional. Model APIs, headers and native selection in 3 and 4b. |
| `bedrock_mantle.TestBedrockMantleByAddress` | Fill missing bases only for genuine Mantle hosts. Regional checks host boundaries and conversion. Other-preset policy also belongs to provider normalization. |
| `bedrock_mantle.TestMantleBase` | Choose a model-specific address for a Mantle request. Batch 3b. Regional covers only the saved bases. |
| `opencode_endpoints.TestOpenCodeEndpointsFilledIn` | Infer missing bases for both generations of Zen and Go and preserve custom addresses. Gateway checks address completion. Batch 8 migrates previously saved Go preset URLs, 4b selects per-model APIs and the effective catalog. |
| `local_address.TestAtAddress` | Rebase local presets at a new authority, reject bad addresses and retain the original preset. `local_origins`, `refused_moves`. |
| `local_address.TestProviderAtAddress` | Update all local protocol and decision URLs together or leave them untouched on error. `local_origins`, `refused_moves`. |
| `local_address.TestAddressOf` | Read a host and port from the available endpoints. `local_origins`. |
| `host_speaking.TestHostBuildsNoList` | Select the first usable base or decision host without a list allocation. Batch 4b. No Go allocation target. |
| `fixv1.TestFetchAddsMissingV1` | Change only Chat and Responses when listing works exclusively at the versioned path. Batch 4b. |
| `fixv1.TestArkBaseKeepsItsPath` | Preserve the Ark plan path on 404 and use preset models. Batch 4b. |
| `this_device.TestOnThisDevice` | Infer device scope from loopback bases and flags for at least five local presets. Data verifies five entries, Bases checks private host readiness. Sync owns device scope. |
| `this_device.TestMirrorKeepsLoopbackProviders` | Preserve local-only providers on inbound and outbound sync and accept shared accounts. Sync after 8. |
| `this_device.TestSetThisDeviceOnLoopback` | Explicit opt-out from device scope toggles `syncLocal`. Sync after 8. |
| `this_device.TestMirrorOrderKeepsKeptPlace` | Local slots survive a remote reorder. Sync after 8. |

## Presets, plans and import links

There is no `presets_test.go` at this revision. The checks are scattered across
vendor tests, imports and probes. Data verifies every built-in field, even when
its first consumer ships later. Picker checks the resolved region and links.
No import parser, price lookup, icon asset, account or model probe is exercised
by either test.

| Go test | Actual assertion and destination |
| --- | --- |
| `aiand.TestAiandPreset` | Both bases, absent Responses URL, kind and icon. Data. Signing in 3, asset rendering and import after 8. |
| `aiand.TestAiandLiveList` | Listing returns 12 models with output limits. Batch 4b. |
| `meta.TestMetaModelAPIPreset` | Name, icon, key link, kind, catalog, short name and two matching bases. Data. Import after 8. |
| `nous.TestNousPortalPreset` | Host matching, keys, kind, names and endpoint defaults. Data. Import after 8. |
| `nvidia_modelscope.TestNvidiaModelScopePresets` | Names, links and APIs with the original Qwen location retained. Data. Import after 8. |
| `nvidia_modelscope.TestNvidiaModelScopeLiveList` | Parse the live model list. Batch 4b. |
| `pipellm.TestPipeLLMRoutesByTypeTarget` | Different bases by API. Data. Determine offering and native protocol by target in 4b. |
| `teleai.TestTeleAIPreset` | Endpoints, links and static models. Data. Exposure in 4b and import after 8. |
| `huaweicloud.TestHuaweiCloudTokenPlan` | Endpoints, plans and case-sensitive model IDs. Data, Picker. Active list in 4b and import after 8. |
| `qianfan.TestQianfanTokenPlan` | API versus prepaid regions, model casing, old ID and differing key links. Data, Picker. List selection in 4b and legacy normalization in 8. |
| `qianfan.TestQianfanPlansListNothing` | Skip network calls for static plans, ask the metered API. Batch 4b. |
| `qwenplan.TestQwenTokenPlan` | Plan bases and exact model IDs. Data. Import after 8. |
| `qwenplan.TestBailianTokenPlan` | Plan endpoints and decision service. Data and Picker. Test, list, errors and classifier routing in 4b and 5. Import after 8. |
| `qwenplan.TestQwenDecisionPreset` | Decision URL and icon. Data. Probe and asset checks in 4b and UI. |
| `qwenplan.TestQwenCloud` | Prepaid and metered URLs, regions, order and default. Data and Picker. Import after 8. |
| `tencent.TestTencentCloud` | Region order, API bases, lower-case model IDs and TokenHub catalog icon. Data and Picker. Active lists in 4b and import after 8. |
| `tencent.TestTencentCloudEnterprisePlan` | Enterprise region defaults and model spelling. Data and Picker. Switching catalogs in 4b and imports after 8. |
| `tencent.TestTencentCloudOldPresetsKeepWorking` | Former IDs select the original regions. Picker. Preserve group references, picks and custom catalogs in 4b, 5 and 8. |
| `tencent.TestTencentTokenHubList` | Parse TokenHub's metered list. Batch 4b. |
| `volcengine.TestVolcengineArkPlans` | Distinct plan bases, listing policy, chat, embedding and media tables. Data, Picker and Plans. Exposure and model classes in 4b, import after 8. |
| `volcengine.TestVolcengineModelLists` | Fetch only listable plans, keep unsupported lists from changing protocols or rejecting keys. Batch 4b. |
| `volcengine.TestVolcenginePlanModelsAsDocumented` | Case, retired entries and image models in the static lists. Data. Honor user picks in 4b. |
| `volcengine.TestArkPlanImagesAreThePlans` | Preserve each plan's image capability map. Data. Check the resulting model flags in 4b. |
| `volcengine.TestArkPlanModelsSeeAsTheDocsSay` | Image-input metadata on each exposed Ark model. Batch 4b. |
| `xiaomi_price.TestXiaomiRegionCatalogs` | Region-specific catalog names and fallbacks. Data and Picker. Resolution in 4b, pricing in 6b, import after 8. |
| `xiaomi_price.TestXiaomiListPrice` | Resolve manufacturer rates while respecting free listings and plan context. Batch 6b. |
| `kimi_code_price.TestKimiCodeListPrice` | List prices distinguish supported Kimi Code presets from Moonshot and unrelated models. Batch 6b. |
| `zhipu_coding.TestZhipuCodingBase` | Recognize plan-specific addresses. Batch 4b probe selection. |
| `zhipu_coding.TestZhipuCodingPlanKeyTested` | Learn a valid plan address without moving unrelated, broken or multi-key providers. Batch 4b. |
| `clinepass.TestPlanModels` | Retain plan and free lists with different prices. Batches 4b and 6b. |
| `clinepass.TestClineFeed` | Fetch the feed with expected headers and distinguish free models from plan entries. Batch 4b. |
| `cline_asked.TestClinePassAsked` | Map the provider model ID to the requested name. Batch 4b. |
| `kilo.TestKiloModels` | Use the gateway model feed and filter to free entries. Batch 4b. |
| `kilo.TestKiloModelsRefuseAPageOfTheList` | Reject partial pagination without losing picks. Batch 4b. |
| `kilo.TestKiloModelsFollowThePagesOfTheList` | Follow the list across pages without forwarding credentials. Batch 4b. |
| `kilo.TestKiloClient` | Session identifiers, affinity, client identity and auth headers. Batch 3b. |
| `model_api_preset.TestOpenCodeZenJevDecides` | Resolve the saved decision base and public key. Defaults and Public. Jev classification, tests and offering in 4b and 5. |
| `model_api_preset.TestPresetAndSubscriptionModelAPI` | Per-model overrides remain distinct from native APIs and single-API subscriptions. Batch 4b and Phase 2. |
| `opencode_zen.TestOpenCodeZenNeedsNoKey` | Fall back to the public key, respect a supplied key and reject saving an unrelated relay without one. Defaults and Public check fallback. F2 can clear a relay's keys. Bases checks the resulting unready state, batch 7 handles creation policy. |
| `opencode_zen.TestZenAddKeyEmptyIsPublic` | Only the supported preset accepts an empty addition as public. Prevent duplicates and keep the private key. Public. F2 credential requests always require a secret. |
| `opencode_zen.TestOpenCodeZenListsFreeModels` | Determine free listings only for the matching gateway. Batch 4b. |
| `opencode_zen.TestZenFreeProbe` | Free probe request and tool shapes. Batch 4b. |
| `opencode_zen.TestOpenCodeFreeURL` | Select the probe URL by model, tier and protocol. Batch 4b. |
| `opencode_zen.TestZenPublicListsNewFreeModels` | Update the anonymous catalog from live results. Batch 4b. |
| `opencode_zen.TestZenPublicTestAsksFreeModels` | Probe only supported free entries for the public key and restore paid choices for a private key. Batch 4b. |
| `opencode_go_zen.TestOpenCodeGoListsZenFreeModels` | Merge eligible free entries once and retain Go's own models and APIs. Batch 4b. |
| `opencode_go_zen.TestOpenCodeGoModelTestAsksZenFreeAtZen` | Select the right origin on refresh and stale lists and surface authentication failures. Batch 4b. |
| `importurl.TestParseImportPreset` | Combine preset defaults, supplied key and model picks. Data for defaults, import after 8. |
| `importurl.TestParseImportRegionKeys` | Qianfan metered region selects its API key page. Picker. Import after 8. |
| `importurl.TestSiliconFlowInternational` | Different international and China bases, links and defaults. Data and Picker. Balance in Phase 2 and import after 8. |
| `importurl.TestParseImportCustom` | Derive custom ID, bases and website without a preset. Import after 8. |
| `importurl.TestParseImportRegion` | Choose exactly the specified region or reject it. Picker. Link parser after 8. |
| `importurl.TestParseImportBailianDecisionRegion` | Regional workspace placeholders, plan URL and key page. Data and Picker. Link parser after 8. |
| `importurl.TestParseImportGemini` | Accept Gemini-only or mixed links and reject malformed URLs. Import after 8. |
| `importurl.TestParseImportRejects` | Reject malformed or contradictory link parameters. Import after 8. |
| `importurl.TestParseImportVertex` | Direct project setup to the dedicated command. Batch 9 and import. |
| `importurl.TestParseImportIcon` | Accept an optional safe import icon and reject unsafe locations. Import after 8. |
| `importurl.TestParseImportLocalHTTP` | Distinguish local HTTP links. Import after 8. |
| `importurl.TestParseImportForms` | Recognize supported link forms. Import after 8. |
| `importurl.TestParseImportNameCutKeepsCharactersWhole` | Truncate names only at character boundaries. Import after 8. |
| `import_opencode.TestImportOpenCodeAuth` | Match Go and Zen records to the correct presets and source. Import after 8. |
| `import_opencode.TestImportOpenCodeAuthWithoutXDG` | Locate the default source and read the key. Import after 8. |
| `import_opencode.TestImportOpenCodeAuthUnknown` | Ignore unknown sources without producing records. Import after 8. |
| `import_opencode.TestImportOpenCodeVendorPresets` | Map vendor aliases to preset names and bases without losing keys. Import after 8. |
| `importapps.TestImportPresetOtherHeaders` | Distinguish two workspaces with the same key by headers and skip an exact match. Import after 8. |
| `importapps.TestImportHeadersDistinguishExistingProvider` | Different headers allow another provider and matching headers allow a new key. Import after 8. |
| `importapps.TestImportCodexConfig` | Read quoted tables and keep preset headers while excluding gateway and environment credentials. Import after 8. |
| `importapps.TestImportCCSwitch` | Preserve relay paths and merge halves while filtering official sign-ins and self references. Import after 8. |
| `importapps.TestImportAlma` | Recognize supported proxy and Gemini records and filter junk. Import after 8. |
| `importapps.TestCodexImportModelsSameBasename` | Only exclude the program's own catalog path. Import after 8. |
| `importapps.TestClaudeConfigDirImport` | Respect a custom config root and BOM. Import after 8. |
| `importapps.TestImportAppsByName` | Sort import sources by name. Import after 8. |
| `importapps.TestImportSourcesNeverNull` | Empty item lists remain arrays. Import after 8. |
| `importapps.TestSqlitePath` | Encode file paths for SQLite. Import after 8. |
| `importapps.TestImportSameAccountFromTwoAppsOnce` | Deduplicate one relay from two sources across removal. Import after 8. |
| `importapps.TestImportCCSwitchConfigWithBOM` | Accept a BOM in the source settings. Import after 8. |
| `importapps.TestGeminiURLIsItsHost` | Recognize a previously imported Gemini relay after normalizing its address. Import after 8. |
| `importapps.TestClaudeImportWhileRoutedTakesTheStashedEnv` | Read original relay and model settings while routing is active. Import after 8. |

## Local, decision and remote presets

Data covers literal endpoints, optional flags, display names, model lists and
icons. Defaults checks which older records inherit a decision URL. The 4c test names below are unique prefixes in `tests/unit-rust/tests/`
(`provider_local`, `catalog_local`, `catalog_remote`, `catalog_peer_recovery`
and `catalog_probes`). Local probes use one listing. LM Studio has no
classifier feed. `peer_and_local` covers recovery on all six services.

| Go test | Actual assertion and destination |
| --- | --- |
| `llamacpp.TestLlamaCppPreset` | Local, key optional, no key link, Chat and decision at port 9931, Messages at the root and no Responses. Data. `local_origins`. |
| `llamacpp.TestLlamaCppModels` | Read the GGUF ID from a combined listing without authorization. `mlx_capabilities`. |
| `llamacpp_decide.TestLlamaCppSavedProviderGetsDecisionAPI` | A missing decision URL follows Chat, an explicit one stays. Defaults and Public. |
| `llamacpp_decide.TestLlamaCppDecisionModels` | Separate classifiers from ordinary models in listings, exposure and probes. `mlx_capabilities`, `only_peer`. |
| `llamacpp_decide.TestListedLlamaCppDecideBoundaries` | Match classifier IDs at supported boundaries and reject malformed lists. `mlx_capabilities`, `empty_capabilities`. |
| `llamacpp_decide.TestLlamaCppAddressMovesDecisionURL` | Both preset and saved address changes rebase the decision URL. `local_origins`. |
| `mlxserve.TestMlxServePreset` | Local, key optional, four bases at port 11234 and the same preset identity. Data. |
| `mlxserve.TestMlxServeModels` | Read loaded and unloaded IDs. `mlx_capabilities`. |
| `mlxserve_decide.TestMlxServeDecisionModels` | Classifier capability and conversation visibility follow the server list. `mlx_capabilities`, `only_peer`. |
| `mlxserve_decide.TestListedMLXServeDecideTable` | Parse decision entries and image flags in order. `mlx_capabilities`, `peer_and_local`. |
| `mlxserve_decide.TestMLXServeWithoutDecisionModels` | Ignore 404 bodies and invent no classifier. `empty_capabilities`. |
| `omlx.TestOmlxPreset` | Local, key optional, three conversation bases at port 8000 and the oMLX icon. Data. |
| `omlx_decide.TestOMLXDecisionModels` | Keep the classifier list separate from agent models. `omlx_status`. |
| `omlx_decide.TestOMLXWithoutDecisionModels` | Do not derive a decision model from missing capabilities or 404 content. `empty_capabilities`. |
| `ollama_decide.TestOllamaDecisionModels` | Resolve local classifiers by capability. `ollama_uses`. |
| `ollama_decide.TestListedOllamaDecide` | Local and cloud presets share their chat and decision bases. Data and Defaults. `ollama_uses`, `empty_capabilities`. |
| `decide_ark.TestArkDecisionPreset` | Ark decision base. Data. Request path, beta header, small probe and classifier routing in 3, 4b and 5. |
| `decide_ark.TestArkHeaderScopedToArk` | Keep beta headers on Ark only, separate chat and classifier models. Batches 3b and 4b. |
| `decide_bailian.TestBailianDecisionPreset` | Beijing, Singapore and token-plan bases, workspace requirement, restricted exposure and routing. Data and Picker for bases. Validation refuses unresolved templates. Batches 4b and 5 for exposure and routing. |
| `decide_bailian.TestCustomSystemOne` | Custom model and workspace probe success, bad credentials and missing workspace. Batch 4b. |
| `decide_cloudflare.TestCloudflareDecideModelsTested` | Probe Jev and Clef, reject wrong credentials. Batch 4b. |
| `decide_facts.TestDecideModelsKnowWindowAndImages` | Preserve window and image facts and avoid modifying chat metadata. Batch 4b. |
| `decide.TestMixedDecisionProvider` | Separate classifier and chat results from one provider and build the right groups. Batches 4b and 5. |
| `decide.TestDecider` | Persist decision-only bases, keep them out of chat and resolve by qualified name. Bases covers `baseAPI`. Listing and resolution in 4b and 5. |
| `decide.TestAPIErrorDetail` | Preserve useful API error details. Batch 4b probes. |
| `decide.TestDecideGateways` | Select the right decision path, authentication and model per gateway. Batch 4b. |
| `decide.TestCloudflareNoAccount` | Surface missing account and refused credentials. Batch 4b. |
| `decide.TestFetchDecideOpenAIJevIDs` | Map Jev IDs, request authorization and reject invalid lists. Batch 4b. |
| `decide.TestRouteDecider` | Reject blank and unresolved references, resolve valid IDs. Batch 5. |
| `decide.TestRouteDeciderVercelAlias` | Distinguish aliases and unavailable preview IDs on Vercel. Batch 5. |
| `decide.TestRouteDeciderCloudflareAlias` | Resolve Cloudflare aliases and reject unknown variants. Batch 5. |
| `decide.TestRouteDeciderUnfetchedAmbiguous` | Return a bad request for ambiguous bare names. Batch 5. |
| `decide.TestAPIErrorShapes` | Extract errors across vendor payload shapes. Batch 4b. |
| `decide.TestAPIErrorUnsaid` | Distinguish block pages, upstream HTML and missing details. Batch 4b. |
| `decide.TestTinyStreamsStreamOnly` | Recognize stream-only models for small probes. Batch 4b. |
| `decide.TestCloudflareClef` | Restrict Clef to Workers AI, separate classifier support and defaults. Batches 4b and 5. |
| `remote_magpie.TestRemoteMagpie` | Derive remote bases from host or endpoint, keep custom providers distinct and expose the remote's whole list. `remote_rebases`, `peer_keeps`. |
| `remote_magpie_decide.TestRemoteMagpieUnlistedDecisions` | Resolve listed decisions only. `peer_keeps`, `only_peer`. Group resolution belongs to batch 5. |
| `remote_magpie_decide.TestRemoteMagpieDecidersKeepOtherEntries` | Preserve unrelated entries without conversation overrides. `only_peer`, `peer_keeps`. |
| `remote_magpie_decide.TestRemoteMagpieDecisionRefresh` | Require explicit kinds and preserve decision facts separately from conversation picks. `peer_keeps`, `remote_schedule`. |
| `remote_magpie_decide.TestRemoteMagpieEndpointTests` | Probe listed models only and bound list fetches. `only_peer`. |
| `remote_headers.TestRemoteMagpieRequestsCarryHeaders` | Lists, chat and quota calls carry proxy and session headers while the gateway key remains authoritative. Partial. `peer_headers_pin_the_key_preserve_proxy_auth_and_use_a_list_session` and `peer_rejects_foreign_lists_and_does_not_follow_redirects` cover list and Chat boundaries. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` checks quota key pinning. Verify proxy and session headers on quota requests. Caller identity stays in 5 and 7. |
| `remote_key_limits.TestKeyLimitCardOneLimit` | Present a single key limit accurately. Partial. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` checks a reply with both limit shapes. Verify a legacy reply containing only `limit` renders daily token and spend windows with the correct remaining values. |
| `remote_quotas.TestRemoteMagpieCards` | Namespace remote subscription, plan and balance cards, omit local actions and third-party cards. Partial. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` checks namespaced subscription cards and rejects inherited cards. Verify remote plan and balance namespacing and omission of local actions. The management UI belongs to T3. |
| `remote_quotas.TestRemoteMagpieCardRefresh` | Refresh one remote card or the whole provider and read the result. Partial. `f1b_peer_refresh_and_history_are_available_only_to_trusted_local_control` checks selected-card refresh and updated data. Verify whole-provider refresh and its readback. The management UI belongs to T3. |
| `remote_quotas.TestRemoteMagpieUnreachable` | Keep old cards during outages and distinguish unsupported versions. Pending. At the peer quota reader, verify a transient failure retains the last good cards and cold 404, 403 and 401 replies distinguish unsupported, unshared and rejected access. The management UI belongs to T3. |
| `remote_quotas.TestCachedCardsAskNobody` | Serving cached cards triggers no read and no forwarding. `f1a_legacy_kept_cards_match_account_pin_without_private_fields` checks local cached subscription cards. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` checks zero peer calls from cache-only paths and exclusion of inherited cards. Verify stale local cards do not trigger a subscription read. |
| `remote_quotas.TestKeptQuotaReportAsksNobody` | A cached report never polls. `f1a_google_refresh_and_kept_use_the_existing_google_reader` checks kept reports before and after a refresh with no extra quota poll. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` checks zero peer calls on the kept path. Verify the no-poll behavior with a stale cached report. |
| `remote_quotas.TestRemoteQuotaHistories` | Associate remote history with the right card IDs. `f1b_peer_refresh_and_history_are_available_only_to_trusted_local_control` checks namespaced history, key ownership and redaction. Verify association with the matching card when one peer has several account histories. |
| `remote_quotas.TestRemoteMagpieKeyLimits` | Read each key separately, show limits, windows, unlimited and failed states. Partial. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` checks keyed numeric windows, and `f1b_peer_key_replacement_blocks_late_cards_and_a_held_peer_shows_only_limits` checks an unlimited response. Verify two keys are read independently and targeted refresh, failed reads and unsupported peers preserve the proper per-key state. |
| `remote_quotas.TestRemoteKeyNames` | Separate two keys sharing one label. Pending. Verify two peer keys with the same label use separate limit requests and stable card identities through refresh. The management UI belongs to T3. |
| `remote_quotas.TestRemoteMagpieHeldKeyShowsOnlyItsOwnCard` | A restricted key removes cached account cards and keeps its own. `f1b_peer_key_replacement_blocks_late_cards_and_a_held_peer_shows_only_limits` checks the held replacement shows only its limit card and rejects late old cards. Verify a key becoming held in place also evicts its already cached account cards. |
| `remote_quotas.TestRemoteMagpieCardsKeptByKey` | Changing keys cannot reveal the previous key's cards. `f1b_peer_key_replacement_blocks_late_cards_and_a_held_peer_shows_only_limits` checks in-flight isolation after replacement. Verify an already populated cache cannot return the previous key's cards after replacement. |

## Vertex and retired discovery

The Vertex preset is present (Data). Defaults and Bases check the project
credential marker, an unready draft and refusal of an API key. Test prefixes below refer
to `tests/unit-rust/tests/provider_vertex.rs` and `tests/unit-rust/src/vertex_auth.rs`.
The grant tests use a loopback server and a test-only RSA key. Gateway thinking
parameters and signature removal belong to 3c. The CLI belongs to 9 and import
links to 8. No test contacts Google.

| Go test | Actual assertion |
| --- | --- |
| `vertex.TestVertexAddress` | Derive project and location bases, including domain-scoped projects, and reject incomplete settings. `project_save`, `project_locations`, `invalid_projects`. |
| `vertex.TestVertexSaveRefuses` | Refuse unsignable or unaddressable configurations and API keys before persistence. `invalid_projects`. |
| `vertex.TestVertexKeyKeptDropped` | A hand-edited key cannot supply readiness or authentication. Go discards it, version 1 rejects that edit. `invalid_projects`. |
| `vertex.TestVertexSaveNormalizes` | Trim fields, default the location, remove foreign bases and clear Vertex fields for unrelated providers. `project_save`. |
| `vertex.TestVertexProviderListed` | Count a project as user-owned, resolve ID conflicts, use the location's list without network discovery. `project_locations`, `project_save`. |
| `vertex.TestVertexCopies` | Isolate held project settings and retain project and location on copy and rename. `project_save`. Rename uses the shared store tests. |
| `vertex.TestVertexUserCredentials` | Use the refresh form once and reuse the resulting access token. `user_grant`. |
| `vertex.TestVertexTokenMintedOnce` | Share one token request among simultaneous callers. `concurrent_requests`. |
| `vertex.TestVertexTokenRenewed` | Read the current file on renewal and handle changes and failures. `user_grant`, `refusals_are`. |
| `vertex.TestVertexMintBounded` | Bound token acquisition and allow later success. `hung_grants`. |
| `vertex.TestVertexAnswersLacking` | Refuse incomplete credentials and token responses. `rejected_files`, `refusals_are`. |
| `vertex.TestVertexRefusedSignIn` | Distinguish authentication refusal from transient service errors and recover. `refusals_are`. |
| `vertex.TestVertexSignInAgainSays` | Select credential-specific instructions for signing in again. `paths_never`, `refusals_are`. |
| `vertex.TestVertexFailedMintShared` | Waiters receive the same failed token request. `concurrent_requests`. |
| `vertex.TestVertexServiceAccountKey` | Validate assertion form, header, claims, lifetime and supported private key encodings. `rsa_assertions`. |
| `vertex.TestVertexImpersonate` | Use the expected IAM account, source token and request body. `iam_uses`. |
| `vertex.TestVertexGcloudImpersonation` | Respect the impersonated credentials and source identity from the CLI file. `iam_uses`. |
| `vertex.TestVertexUndatedTokenKept` | Reuse undated tokens for direct and impersonated access. `user_grant`, `iam_uses`. |
| `vertex.TestVertexCredentialsRefused` | Explain unsupported, broken or missing credentials before contacting a service. `rejected_files`. |
| `vertex.TestVertexEnvCredentialsMissing` | Fail on an explicitly selected missing file without trying another identity. `rejected_files`. |
| `vertex.TestVertexEnvCredentialsNotFull` | Refuse relative paths and expand the home prefix. `paths_never`. |
| `vertex.TestVertexCredentialsFile` | Resolve explicit, environment and CLI locations in order. `paths_never`. |
| `vertex.TestVertexSignOnlyAtItsAddress` | Protect the token across host, path, project and location boundaries and keep user headers. `wrong_destinations`. |
| `vertex.TestVertexTestRequest` | Probe Gemini at the project path with a small token limit and model-specific thinking settings. `gemini_and_partner`. |
| `vertex.TestVertexMintCancelled` | Stop token acquisition promptly and allow a fresh request. `cancelled_leader`. |
| `vertex.TestVertexMintWaitCancelled` | A cancelled waiter returns without waiting for the active refresh. `cancelled_leader`. |
| `vertex.TestVertexPartnerModels` | Use Chat with full publisher IDs for supported partners while probing Gemini separately. `gemini_and_partner`, `project_locations`. |
| `vertex.TestVertexClaudeModels` | Select Messages for Claude IDs and send the Vertex request shape at the project. `project_locations`, `claude_count`. |
| `vertex.TestVertexClaudeRequest` | Choose count, whole and streaming paths and transform model, beta and version fields. `claude_count`. |

Sponsored discovery and anonymous reporting were removed. None of the following
feed, cache or reporting tests run in 4a. A saved custom provider may still
carry its former preset ID and explicit URLs. Batch 8 must materialize any
needed endpoints or links from existing local records during import.

| Go test | Actual assertion and disposition |
| --- | --- |
| `partners_fork.TestForkDisablesPartnerDiscoveryKeepsSavedPreset` | No default discovery or advertising of cached entries. Retain previously saved settings. Data checks only the built-in list. Batch 8 handles legacy records. |
| `partners.TestPartnersFromTheFeed` | Filter and order entries, choose links and icons, reuse the last lookup after removal or fetch failure. Retired. |
| `partners.TestPartnersFetchedLastIsHeld` | Retain the latest fetched list between calls. Retired. |
| `partners.TestPartnersFetchedOnStart` | Refresh even a fresh empty list on startup. Retired. |
| `partners.TestPartnersOff` | An off source returns no promotions and issues no requests. The source no longer exists. |
| `partners.TestPartnersDoesNotWait` | Return without blocking on a hung source and coalesce requests. Retired. |
| `partners.TestPartnersNow` | Bound a synchronous fetch and retain available entries. Retired. |
| `partners.TestNoticePartners` | Persist which entries were seen across restarts. Retired. |
| `partners.TestPartnersKeptFreshUnasked` | Refresh in the background. Retired. |
| `partners.TestPartnerLogoOutlivesAProvidersSave` | Preserve referenced icons while pruning unused ones. Retired partner cache. |
| `partners.TestPartnersKeepTheirLastTry` | Record attempts, failures and recovery and suppress repeated log messages. Retired. |
| `partners.TestPartnersUnparsedFileKeptAside` | Save unreadable partner bytes before recording another attempt. Retired. Repair concerns the provider file only. |
| `partners_region.TestPartnerStartsAtTheUsersRegion` | Choose geographic defaults for new entries only and distinguish regional accounts. Retired. |
| `partners_region.TestHomeRegion` | Match geographical pairs and time zones without moving unrelated plans. Retired. |
| `partner_events.TestCountPartner` | Report completed days only and skip disabled or unlisted entries. Retired. |

## Related callers outside configuration

These tests exercise a consumer of a stored field. The rows identify the
assertion that depends on that field. They do not claim coverage of unrelated
operations in the same test file.

### Snapshots and derived state

Go's `Hold` caches builders across requests. The Rust file store publishes
immutable snapshots after successful writes or reloads. Disk, Revision and
Repair check the visible generations. They do not measure Go cache hits or
exercise the service caches below.

| Go test | Actual assertion and destination |
| --- | --- |
| `hold.TestHoldBuildsOnce` | Reuse during a hold, invalidate on write and stop reuse on release. Batch 7. |
| `hold.TestHoldKeptForTheNextRequest` | Reuse across five requests and invalidate on a write or environment change. Batch 7. |
| `hold.TestHoldKeptUntilAWrite` | Each relevant write forces one rebuild that the next request reuses. Batch 7. |
| `hold.TestHeldGoesWithAPluginChange` | Drop derived data on plugin changes. Phase 2. |
| `hold.TestHoldReadsSettingsOnce` | Keep a single settings view until an explicit save, then see the new visibility. Batch 7. |
| `hold.TestHoldSeesWrites` | After an edit the new model must be listed and resolve immediately. Batches 4b and 5. |
| `hold.TestHoldBuildsProvidersOnce` | One provider build, isolated return values, invalidate on provider and login writes. Batch 7 and Phase 2. |
| `hold.TestCursorKeychainReadOnce` | Reuse the system credential until a login or explicit refresh. Retired built-in, plugin responsibility. |
| `hold.TestHoldReadsMigrationsOnce` | Reuse migration state until written. Runtime migration retired, one-time conversion in 8. |
| `hold.TestHeldGroupsAreTheCallers` | Isolate nested group fields and do not change the caller's input on rejected edits. Batch 5. |
| `hold.TestAllReadsNoSettingsPerLookWhileHeld` | Avoid parsing settings on each account lookup and honor disabled discovery. Batch 7 and Phase 2. |
| `hold.TestHeldWaiterBuildsAgainAfterAWrite` | A waiter rebuilds after an intervening write and retains the fresh result. Batch 7. |
| `hold.TestHeldWaiterTakesTheBuild` | Two concurrent readers share a single build when nothing changes. Batch 7. |
| `hold.TestHeldWaiterNeverStuck` | A waiter recovers from a hung or panicking builder. Batch 7. |

### Discovery and probes

The [4b test map](catalog-coverage.md) identifies the assertions exercised by
catalog tests and the offline comparison. Throughout this document, 4b refers
to model listing, eligibility facts and pricing inputs. An assignment is not
a passing test result. Active generation probes, probe logging and request
selection still require the corresponding protocol and gateway owners.
Batch 4c handles Vertex, Remote magpie and local discovery. Batch 5 consumes
eligibility and handles routing.

| Go test | Actual assertion |
| --- | --- |
| `no_models.TestSelectNoneServesNone` | Explicit selection of no models hides everything from listing, groups and resolution until a new pick, even for an unlisted provider. |
| `no_models.TestNoPicksStillServesTheVendorList` | An old provider with no picks still serves the bounded vendor list. |
| `autolist.TestAutoIncludeTakesNewlyListedMatches` | Keep glob and expression rules, apply them initially and add new matches on refresh. |
| `autolist.TestAutoIncludeKeepsWhatIsServedWithNothingPicked` | Preserve the prior implicit selection when adding a match beyond the initial list. |
| `autolist.TestAutoIncludeRefusesWhatIsNoRule` | Reject invalid patterns, drop empty ones and exclude account lists. |
| `autolist.TestParseRefreshEvery` | Parse minutes, hours, fractional days and off, reject invalid schedules. |
| `autolist.TestKeepListsFreshFetchesWhatIsDue` | Reject an overly short interval and fetch scheduled lists only when due. |
| `autolist.TestSaveKeepsTheListsScheduleAndRules` | Preserve a daily schedule and rules on save and clear the schedule on explicit off. |
| `autolist.TestRemoteMagpieListFollowsTheOtherMagpie` | Automatically refresh remote lists after the default interval without polling ordinary providers. `remote_schedule`. |
| `refetch_picks.TestRefreshDropsPicksTheListNoLongerHas` | Drop missing remote entries but keep typed picks and leave the selection intact after failure. `remote_schedule`, `repaired_bases`. |
| `decide_copy.TestDecidesModelCopiesNoList` | Choose decision models from the fetched list or fallback without copying an entire large list per lookup. |
| `decide_openrouter.TestOpenRouterListsDecisionModels` | Use the separate decision list and keep ordinary models available for conversation. |
| `decide_openrouter.TestOpenRouterDecisionListRefreshed` | Refetch lists missing model facts, keep complete limits and image information. |
| `decide_openrouter.TestOpenRouterDecidersOfferedAsPicked` | Filter offered decision models by picks and named groups without limiting direct resolution. |
| `decide_openrouter_variant.TestOpenRouterDecisionModelVariant` | Recognize variants of listed decision models while leaving unrelated free chat models alone. |
| `opencode_listed.TestOpenCodeDeprecatedLeavesTheList` | Remove retired models from vendor and fetched lists and retain eligible free models. |
| `opencode_listed.TestOpenCodeListFetchedOnSchedule` | Apply the six-hour schedule to Go but leave an unrelated provider unscheduled. |
| `models.TestOffKeyIsNotFetched` | Never ask a disabled key, hide its exclusive models, retain capabilities and fetch it again after enabling. |
| `models.TestFetchedKeysShareImageCapability` | If one of two keys reports text only, the shared model is text only. |
| `models.TestFetchedKeysKeepUnknownImageCapability` | A key with unknown image support prevents a positive claim for the shared model. |
| `models.TestFetchedKeysKeepUnknownImageCapabilityFromOldCache` | The same rule applies to an old cache with no capability field after a key fails. |
| `multiproto_models.TestFetchKeepsTheModelsAFailedProtocolListedPerKey` | Preserve picks, live lists and both keys' associations during a protocol failure and reconcile on recovery. |
| `multiproto_models.TestFetchKeepsAModelsBaseAfterItsKeyFailedWhole` | Preserve model origin through a full key failure followed by a partial recovery. |
| `multiproto_models.TestFetchDropsAModelABaseStoppedServingWhileAKeyIsDown` | Retain a failed key's list separately, drop the obsolete base association and eventually remove the model and pick. |
| `paged_single_base.TestFetchFollowsThePagesOfASingleAnthropicBase` | Follow the pagination cursor for a single Messages base and return the full list. |
| `native.TestNative` | Respect explicit base choice, availability, official and custom hosts, account kind and the model's listed APIs. |
| `messages_first.TestNativeClaudeIsMessagesWhereServed` | Prefer Messages for Claude models where available. |
| `localid.TestModelIDAtAnAccount` | Keep provider-local names separate from the upstream ID and apply the account's picks under the local name. |
| `family_efforts.TestNewModelTakesItsFamilysLevels` | Use family effort levels for new names and keep models without levels distinct. |
| `maker_efforts.TestMakerLevelsBeforeResellers` | Prefer vendor levels over reseller guesses in listing and lookup. |
| `test.TestTestUsesEachEndpointsKey` | Probe each API with its own key, merge lists and allow unlisted models on either key. |
| `test.TestTestModels` | Keep result order, per-protocol credentials, 404 status and the upstream message. |
| `test.TestTestModelsMovesToTheAPIServingIt` | Use the other protocol's key only on an actionable API redirect with a matching endpoint. |
| `test_unreached.TestTestModelsUnreachedHostFailsOnce` | Reuse the first connection failure across models with at most four attempts. |
| `openai_probe.TestOpenAIProbeProtocol` | Choose the expected probe path from endpoint selection, model and listed APIs. |
| `cline_probe.TestClineModelTestStreams` | Send streaming probes with the expected token room, client and credential headers. |
| `probelog.TestTestWritesItsRequestsDown` | Record one row per list or probe request with host, model, protocol and refusal. |
| `probelog.TestFailedModelTestIsWrittenWithItsError` | Record each model once and retain the same failure as the probe result. |

### Groups, routing, pricing and migration

| Go test | Actual assertion and destination |
| --- | --- |
| `autoref.TestFoundGroupListedByItsModelsID` | Use a vendor model ID and limits, accept the old and new references, store canonical members. Batches 4b and 5. |
| `autoref.TestFoundGroupPicksSavedByTheOldID` | Carry visibility, picks and order across the group reference change. Batches 5 and 8. |
| `groupfound_off.TestFoundGroupStaysWithAProviderOff` | Retain group membership and route only to enabled members. Batch 5. |
| `groupfound_off.TestFoundGroupRemovedWithAProviderOff` | Re-enabling a member must not restore a deleted group. Batch 5. |
| `groupremoved.TestFoundGroupFollowsItsProviders` | Distinguish saved and discovered groups when providers change and preserve disabled members without routing to them. Batch 5. |
| `endpoint_price.TestEndpointCatalogPrices` | Use vendor prices, including a real zero price, for matching Chat and Messages bases. Batches 4b and 6b. |
| `endpoint_price.TestEndpointCatalogOnlyItsOwn` | Do not infer a catalog from an unrelated host or override an explicit catalog. Batches 4b and 6b. |
| `opencode_at.TestOpenCodeAtReadsTheHostAsAURLWould` | Host matching must agree with URL parsing without allocating per call. Batch 3b request matching. |
| `opencode_go_free.TestOpenCodeGoToZenFree` | Rewrite supported Go endpoints for free models by protocol without changing unrelated paths. Batches 3b and 5. |
| `opencode_listed.TestOpenCodeReplacementNamed` | Name an available replacement in a 410 reply only for a matching provider and model. Batches 3b and 4b. |
| `group_defaults.TestGroupDefaultsUnlessItsOwn` | Apply inherited timeouts and sink policy until explicitly overridden, including off and invalid bounds. Batch 5. |
| `group_share.TestSharedGroupRoundTrip` | Omit credentials, URLs and the user's folder from a share while retaining portable group settings. Batch 5. |
| `grouppick.TestPickGroup` | Change only the requested pick, reject invalid members and route accordingly. Batch 5. |
| `accounts_at_once.TestAtOnce` | Distinguish the plugin limit, an explicit limit, no limit and inheritance. Normalize negative input. Batch 5 and Phase 2. |
| `rpm.TestSetRPM` | Preserve valid limits and the previous setting on refusal, support off and individual accounts. Batch 5. |
| `served.TestQuotasLastServed` | `subscription_uses_the_normalized_account_not_a_cached_timestamp` and `identical_key_labels_keep_distinct_times_and_require_both_grants` check identity. `held_reports_mark_both_visible_ties_without_borrowing_a_hidden_key_time` checks the latest visible cards. The separate CLI readback belongs to account command acceptance. |
| `served.TestCardsLastServed` | `only_successful_answers_stamp_live_kept_refresh_and_raw_cards` checks the response and the untouched cache. See the [outage coverage](outage-coverage.md) for plan owners and persistence. |
| `served.TestNoteServedInATestWritesAtOnce` | `served_history` explicitly flushes and reloads the timestamps. Rust tests use the same timer as production. The Go test-only synchronous write has no direct counterpart. |
| `served.TestNoteServedWritesBehind` | `served_has_its_own_timer` checks the two-second write delay. `served_batches` checks that a flush keeps another gateway's keys. Measuring a single durable write for 200 answers remains a storage acceptance check. |
| `peak.TestPeakOf` | Select the pricing window by model and source. Batch 6b. |
| `peak.TestPriceOfPeak` | Apply peak and off-peak rates only on eligible providers and include the configured multiplier. Batch 6b. |
| `migrate_side.TestMoveCommandCode` | Preserve account identity, plan, key and label across plugin conversion and return. Batch 8 and Phase 2. |

### Login, proxy and usage consumers

Phase 2 owns the checks below. Provider credentials are independent of login
state. The 4a configuration tests use private files and synthetic keys only.

| Go test | Actual assertion |
| --- | --- |
| `plugin_left.TestRemovePluginSetsItsPicksAside` | Set aside plugin-only picks and preserve shared and user-owned providers. |
| `plugin_left.TestRemovePluginUnknownListingKeepsRecords` | Keep records when the removed plugin's list is unknown. |
| `plugin_left.TestAddPluginLeavesTheUsersRecord` | Reinstalling a plugin leaves a user-created provider with the same ID intact. |
| `plugin_left.TestRemovePluginKeepsTheUsersEndpoints` | Removal keeps the user's endpoints despite plugin name collisions. |
| `opencode_account.TestOpenCodeAccountSignsZenFreeOnly` | Use the signed-in token and organization on free requests, keep paid keys and fall back to public access after sign-out. |
| `opencode_account.TestOpenCodeAccountRefusedByZen` | Refresh a refused token once and use the replacement on the next request. |
| `opencode_console.TestOpenCodeConsoleOnlyForTheKeyOnZenFree` | Attach an organization only for the matching free request and query the console once per key. |
| `account_names.TestAccountNameOfAPluginAccount` | Sanitize aliases, match names without case and keep sign-in files unchanged. |
| `account_modes.TestAntigravityAccountModesAndSwitchOnly` | Account overrides can split direct and proxied use under a shared mode. |
| `account_modes.TestAntigravityACPModeRequiresPluginAndResolvesThreeWay` | Refuse an unavailable mode and resolve the three configured choices. |
| `switch_only.TestClaudeSwitchOnlyServesNothingAndStillSwitches` | Hide the channel from serving while keeping account switching. |
| `copilot_hosts.TestCopilotRenameKeepsSettings` | Move a host-qualified login's proxy, cap, picks and concurrency without reassigning its ID. |
| `copilot_hosts.TestCopilotOwnGHERenameKeepsSettings` | Carry direct mode and cap to the qualified enterprise name. |
| `signin_proxy.TestSignInGoesThroughItsProxy` | Persist the chosen proxy and distinguish inherited, direct and per-login routes during sign-in. |
| `plugin_parity.TestMovedLoginProxy` | Migrated logins respect direct mode and the provider's default proxy. |
| `plugin_checkin_proxy.TestPluginCheckinGoesThroughItsProxy` | Account and direct overrides govern plugin check-ins. |
| `pluginsignin_paste.TestPluginSignInTakesAPastedKey` | Refuse a callback URL as a key, remain pending and accept a trimmed key. |
| `claude_proxy_env.TestClaudeSwitchTakesTheAccountsProxy` | Update managed proxy variables on save and switch. |
| `claude_proxy_env.TestClaudeAccountProxyKeepsTheUsersOwn` | Leave user-defined proxy and exclusion variables intact. |
| `claude_proxy_env.TestClaudeAccountProxyEditedByTheUserStays` | Preserve a manual edit while removing obsolete managed variables. |
| `claude_proxy_env.TestClaudeAccountProxyChoice` | Resolve the proxy for the selected login. |
| `claude_proxy_env.TestClaudeAccountProxyLeavesABrokenSettings` | Report broken settings and preserve the original bytes. |
| `claude_proxy_env.TestClaudeAccountProxyLogsNoCredentials` | Refer to the host in diagnostics without exposing proxy credentials. |
| `claude_usage_proxy.TestClaudeUsageGoesThroughTheSignedInAccountsProxy` | Ask for usage in the signed-in account's environment. |
| `balance.TestKeyBalances` | Send custom headers and keep balances, history and authentication errors separate by key. |
| `balance.TestBalanceURLNamesTheKey` | Give the selected key to the configured query and header without including it in errors. |
| `balance.TestDeepSeekBalanceSplit` | Keep per-key gifts, top-ups and currency breakdowns distinct. |
| `balance_shared.TestKeysOfOneAccountShareItsBalance` | Group balances only after matching movement and refresh the shared members. |
| `cards_kept.TestCachedCardsKeepBothKeysOfOneName` | Preserve different cached balances for two identically labeled keys. |
| `cards_kept.TestKeyReadingsReachBothCardsOfOneName` | Preserve each key's own allowance windows despite identical labels. |
| `quota_refresh.TestRefreshOneCard` | Refresh just one selected key and publish its new balance. |
| `quota_refresh_order.TestRefreshUsageKeepsNewerKeyReading` | A late response cannot supersede a newer balance or plan reading. |
| `cline_usage.TestClineKeyUsage` | Distinguish plan windows, absent plans, refusal and unavailable limits. |
| `ollama_usage.TestOllamaCloudCards` | Request balance once per key type and distinguish monthly and legacy usage windows. Partial. `f1b_vendor_wallets_use_legacy_endpoints_and_reply_shapes` checks purchased balance and `f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset` checks a legacy session window. Verify one balance read per key and card aggregation for monthly, session and weekly windows, zero purchased balance and failed access. |
| `opencode_balance.TestOpenCodeZenSaysItTellsNoBalance` | Show console guidance without a request unless a custom balance URL is provided. |
| `planquota.TestPlanQuotas` | Request the correct personal or team windows and display separate per-key results. |
| `zhipu_team_key.TestZhipuKeyTeamFields` | Preserve nonempty team fields, restrict their applicability and send both organization and project headers. |
