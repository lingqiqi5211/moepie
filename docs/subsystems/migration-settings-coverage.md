# 0.1.17 to 0.2 settings inventory (8b)

Source revision `53919f2f82`. This table assigns conversion targets. It does not imply that every consumer is connected. All file names are relative to the selected data directory.

| Legacy source and fields | Destination and interpretation |
| --- | --- |
| `providers.json` groups, groupOrder, noAutoGroups, autoGroupSkip | `v2/groups.json` version 1, `routes::groups::Config`. Keep order and exclusions. `settings.providerGroups` is UI grouping. |
| Group id, name, former, members, match, matched, placed, off, pick, classifier, fast, weights | Same fields. Members are provider/model with optional effort or group/id. Resolve by provider ID, never by display name. Missing or inactive providers stay referenced and are reported. There is no key ID slot in a member. |
| Group routing, affinity, sink, noSink, firstToken, patience, effort, context, levels, family, unlists, auto, hidden, disabled | Same fields. `Spelled` is transient. Quarantine invalid groups separately under `v2/disabled/`. |
| rules[].use, more, useEffort, tokens, images, effort, agents, intent, compact, folders, exceptFolders, pause, time.{from,to,days,zone} | `groups::Rule` and `TimeWindow`, including nested references. |
| `caller-keys.json` id, name, secret, off, lan, browser, issues, quotas, issuer, expires, models, accounts | `v2/gateway-keys.json` access records. Keep bearer bytes and caller and issuer IDs for existing ledger rows. Remap provider key fingerprints through 8a's `key-ids.json`. `masked` is display only. Unknown restrictions deny access. |
| limit, moreLimits with period, days, hours, tokens, cost, cacheReads, since | Ordered `budget::Limits` with original reset anchors. Spend comes from the imported ledger by caller and issuer ID. |
| `oidc-rules.json` id, key, issuer, audience, claims, ttl | `v2/oidc-rules.json`. Key refers to a caller ID. Keep exact claim conditions and TTL in seconds. Exchange needs a rule provider in the gateway. |
| CLI TLS flags, `MAGPIE_TLS_CERT`, `MAGPIE_TLS_KEY` | Listener input only. No TLS path in 0.1.17 settings. Never follow a certificate path during migration. |

## settings.json

Keep the public file flat and in place. Seed `v2/gateway.json` for the existing gateway reader. Preserve unrecognized values and edit only explicitly changed settings. Restore the snapshot on rollback, leaving subsequent edits in the moved tree because only newer credentials and appended usage cross that boundary.

| 0.1.17 top-level fields | Owner and disposition |
| --- | --- |
| port, lan, allowIPs, corsOrigins, proxy | Gateway listener, guard and outbound transport |
| lanKey, lanKeyId | Access import only. Respect revocation and completed migration markers. |
| retryAfterCap, refusalRetries, classifyTimeout, groupFirstToken, groupPatience, groupSink, fallback, busyLoad, memberModel, noLoopGuard | Gateway routing and attempts |
| defaultModelLimit, visible, hiddenModels, disabledModels, pickedModels, ownModelsHidden, orderedModels, agentEfforts, fastPicks, ultraPicks | Gateway catalog preferences |
| modelNames, modelEfforts, modelReasonless, modelImages, modelPrices, modelOutputs, modelCompacts, modelWires, modelIDs, modelAPIs, modelSameAs, modelKinds | Catalog preferences. Prices retain input, output, cache_read, cache_write, cache_write_1h and tiers. |
| plainNames, plainOwnNames, idNames, providerFirst, agentSuffix, bareModelIDs, compactAt, fullContext | Catalog display and context preferences |
| usageAliases | Migrated to `v2/gateway.json` under `settings.preferences.usageAliases`. Empty and null maps become `{}`. Usage summaries follow alias chains. Alias-based clears use the same settings snapshot as the aliases, including on backup recovery. |
| usageCleared | 8a ledger clear marks (provider, model, at) |
| proxyCustom, githubToken, chinaMirror, npmRegistry | Preserve for settings and downloads (T3/T5). proxyCustom is the last custom address, not the active proxy. |
| redact, redactModelScore, redactShape, redactModel, redactModelName, redactModelOff, redactModelAuto, redactModelDevice, redactPersonal, redactKinds, redactWords, redactWordsAnyCase, redactWordsWhole, redactRules, redactActions, redactAllow | Preserve for privacy filtering (T2). No masking engine in this step. |
| redactRouteTo, noStats, noUsageStats | Retired (N2, N7). Preserve inert bytes. |
| otel, fetchPrivate, routerNote, mcpTelemetry, requestArchive, requestArchiveMaxMB, requestArchiveLocal, requestArchiveLocalMB, gatewayConversations | Preserve for telemetry, tools and archives (T2/T4) |
| codexWarmup, claudeWarmup, codexWarmAt, claudeWarmAt, codexWarmAts, claudeWarmAts, codexWarmAtOf, codexAutoReset, codexAutoResetOnly, codexResetLead, codexNoCredits, codexCreditsLast, noAccountDiscovery, signInLinkOnly | Preserve for account management (T2) |
| workbuddyCheckin, traeCheckin, minimaxCheckin, qoderCheckin, pluginCheckins, pluginOptions, checkinOff | Preserve for subscriptions and plugins (T2) |
| claudePrintMode | Project the explicit switch to `v2/gateway.json` under `settings.claudePrintMode`. A missing, null or false value selects interactive Claude subscription model requests. True selects `claude -p`. |
| claudeTUIOnly | Preserve in `settings.json`. Both the old interactive-only mode and the old auto mode use the new interactive default when `claudePrintMode` is off. |
| claudeRunsMost | Project to `v2/gateway.json`. A positive value overrides the local subscription process limit. Missing, null, zero and negative values retain the machine default. |
| conciseOutput, claudeLeanPrompt, codexTitles, codexDescriptions, codexPredictions, codexAutoReview, codexAsyncCompact, codexAsyncCompactPercent | Preserve for subscription bridges and client options (T2/T4) |
| vision, visionEffort, imageGen, imageTimeout, searcher, searcherThen, searcherEffort, searchFirst, searchAll | Preserve for media and search tools (T2) |
| theme, colorblind, reduceMotion, noSavings, noSavingsCard, noSavingsPanel, noGroupSavings, noGroupTokens, lang, currency, chineseUnits, cardHide, textSize, uiFont, codeFont, guideHidden | Preserve for appearance and localization (T3) |
| tray, panelShortcut, trayUsages, trayUsage, trayUsageEvery, trayNoLogos, trayNoBird, trayPace, trayNoCost, trayWindows, dock, dockWindow, dockNever, dockSettled, lightweight, keepAwake, keepAwakeDisplay, window, windowMaximised, windowAt | Preserve for desktop and tray (T3) |
| gatewayMode, quotaLeft, quotaReads, usageAlert, balanceAlert, resetReminder, turnDoneAlert, maskAlert, usageOrder, pluginPagesFolded, navFolded, panelUsageHidden, usageAgentsHidden, usageCardsHidden | Preserve for dashboard, quota and alerts (T2/T3) |
| providerGroups, providerUngroupedAt, providerUngroupedFolded | Preserve for provider cards (T3). Each group keeps id, name, members and folded. |
| noWSLAgents | Preserve in `settings.json`. On Windows, a true value or an invalid setting disables [Claude subscription discovery in WSL](claude-bridge-coverage.md#windows-and-wsl). |
| sessionTerminal, sessionReads, codexAgentsV1, codexSubagentModel, desktopSubagentModel, agySubagentModel, desktopSubagentEffort, desktopLongest, desktopIsolated, desktopIsolatedClaude, agentOrder, agentsHidden, agentsShown, clientAgents | Preserve for agent wiring and sessions (T4), including asked, all, agents and extraDirs in sessionReads. |
| noUpdatePill, updateSkip, noAutoUpdate, updateEvery, noAutoDownload, autoRestart, updateMirror, updateChannel | Preserve for updater (T5) |

Duplicate top-level names, including case variants, and incompatible gateway field types require a valid backup. A null allowlist behaves like an absent list. Unlike the old whole-file decoder, migration leaves unrelated values such as a numeric theme untouched, even if the old UI would reject their types. Invalid caller rows prevent importing a legacy sharing key. A null row decodes as an empty Go key and permits the same fallback as an empty store.

Migration checks group structure offline. Distinct IDs can share a display name, including case variants. An ambiguous name alone cannot select a group. Use `group/<id>` to address each one. It preserves live catalog references, inactive members and their overrides. A broken group with a readable ID keeps a disabled slot. Custom groups take precedence over hidden markers. Rules whose only problem is a disabled issuer remain dormant until that key is enabled again.

A malformed proxy string stays in the private settings with a warning that omits the address. As in 0.1.17, a request that needs the invalid proxy cannot fall back to the system proxy or direct access. Loopback and explicit provider choices take precedence. An unparseable global address fails before the LAN exemption, while a parseable proxy with an unsupported scheme can still bypass for a LAN target.

`usageCleared` rows are independent. Nonpositive timestamps have no effect in Go. A provider without a model never hides a call. Migration skips those rows and reports their positions. It also skips individual malformed rows and timestamps outside the ledger range, even where the Go decoder would reject the whole array or accept a larger timestamp. Neither a bad row nor an invalid proxy string replaces newer settings with a backup. A damaged document or a field of the wrong container type still requires a valid backup.

## Registration and recovery

Pass `migrate::standard_steps()` as `Migration::steps` for both startup and explicit imports. Preview uses the encoders in memory. Installation takes the frozen input and the staged provider IDs. After publication the step reopens every store. A missing legacy input produces an empty store with the normal version and defaults. A missing primary never resurrects a deleted key from a backup. An unreadable filesystem entry stops the operation. A damaged document must have a decodable backup.

Every receipt requires the policy hash map. Once the receipt records the import, removing a file does not trigger another import. Rollback compares file hashes and lists changes left in the retired directory. In particular, rolling back restores the old sharing state, including any old key revoked only in 0.2. Review that state before enabling sharing again.

## Test ownership

| 0.1.17 checks | `migrate_policy` coverage or boundary |
| --- | --- |
| `TestAuthenticateTellsTheDefaultKey`, `TestNamedLANKeyKeepsItsName`, `TestLegacyLANKeyMigrationPreservesNamedKeys` | `unique_sharing_marker_and_ambiguous_records`, `legacy_mirror_cannot_replace_a_named_key`, `scope_limits_usage_and_custom_refusal` |
| `TestLegacyLANKeyMigrationIsIdempotentAndRevocable`, `TestLegacyLANKeyMigrationRetryAndFailure`, `TestReadOnlyMigrationDoesNotRetryCompletedKeyWrite`, `TestRemovedDefaultKeyStaysRemovedOnReshare` | `defaults_and_deleted_keys`, `receipt_requires_policy`, `settings_only_sharing_and_revocation`. The receipt replaces the old write to `lanKeyId`. |
| `TestLegacyLANFallbackBeforeMigration`, `TestLegacyLANFallbackDoesNotBypassRevocation`, `TestLegacyLANFallbackWithReadOnlyDirectory`, `TestLegacyLANFallbackRefusesCorruptStore` | `settings_only_sharing_and_revocation`, `fallback_and_rollback_keep_original_bytes`. Preview is read-only. Startup needs a writable data directory. No request-time legacy fallback. |
| `TestLANRotationKeepsOlderMagpieWorking`, `TestDefaultKeyRevocationSurvivesDowngrade`, `TestReadOnlyDefaultKeyMutationExplainsLegacyMirror` | `fallback_and_rollback_keep_original_bytes`. Intentional change under snapshot rollback. The old mirror is never edited, and 0.2 changes remain in the retired tree. |
| `TestZeroedProvidersReadFromBackup`, `TestZeroedSettingsReadFromBackup`, `TestSaveKeepsCorruptSettings` | `fallback_and_rollback_keep_original_bytes`, `original_bytes_after_power_loss`. The original file and its backup survive. |
| `model alias` settings and usage clears | `legacy_usage_aliases_merge_imported_calls` uses settings written by 0.1.17 and checks the migrated `usage all` output. `empty_and_null_usage_aliases_keep_the_original_models` and `backup_supplies_both_usage_aliases_and_clear_marks` check empty values and recovery. |
| Group expansion, policy overrides, validation, `migrateLANKey`, model and account scope, issuer spend | `comparison::differential`, `settings_and_groups_open_in_runtime`, `hidden_auto_marker_and_offline_overrides_survive`, `bad_scopes_never_become_unrestricted`, `scope_limits_usage_and_custom_refusal`. See the group, access and routing inventories for runtime behavior. |

The optional `T18_ORACLE` executable receives an isolated `HOME`, `XDG_CONFIG_HOME` and `T18_ROOT`. Copy `tests/unit-rust/tests/migrate/policy_oracle.go` to `cmd/t18/main.go`, `policy_gateway.go` to `internal/gateway/t18_probe.go` and `policy_usage.go` to `internal/usage/t18_probe.go` in a disposable checkout of `53919f2f82`. Build with `go build -tags nogui -o compare ./cmd/t18`. Pass the absolute path of `compare` as `T18_ORACLE` when running the Rust test `comparison::differential`. It calls 0.1.17 `provider.FindGroup`, `access.Check`, `oidc.List`, `gateway.AllowedFrom`, `gateway.corsAllowed` and `settings.Load` at a fixed instant. The Go helper substitutes an empty host address list. Its HTTP transport uses `netproxy.Func` and intercepts every dial before any network I/O. The usage helper calls `clearSet.hides` for the same three models queried in the migrated ledger. Rust authorizes synthetic in-memory requests without a listener. Without the executable the test prints `未做对照` and checks the new implementation alone.

`T18_SEED` (default 20261226) generates weights, time windows, targets, port, retry and load settings, group defaults, model preferences and OIDC values. A fixed schedule covers discrete branches. Counts below describe the twelve generated inputs at the default seed. One additional input uses `{}` settings, comparing nil Go preference maps as empty maps. Four separate sharing checks use a number, a malformed LAN flag, a null row and an empty array. The first two deny fallback and the latter two permit it.

| Area | Values checked |
| --- | --- |
| Groups | Nested group first/last 6 each. Reversed sub-order 8, normal 4. `order`, `rotate`, `weight`, `usage` and patience 0, 9, -1, 240 each occur 3 times per value. First token 0, 3, -1 each occur 4 times. `noSink` true 4 times. Twelve distinct weights. Image flag true 8 times, targets `east/c` 8 and `group/sub` 4. Each time rule and pause holds 6 times. Shared auto group present 8, excluded 4. Hidden group suppressed 12. Pattern hits a/b 6 each. |
| Access | Parent, child, expired, off and unknown each 12. Compare IDs, default, browser, issue, quota, three model checks, two account checks and limit count on the 24 accepted identities. Parent sharing true 3 times and child browser true 6 times. Child model a/b 6 each. The account check uses the replacement key ID in Rust. Compare all six saved OIDC fields 12 times. Three legacy LAN fallbacks succeed. |
| Gateway | Twelve distinct ports. LAN, member model, loop guard disabled and default sink each true 6 times. Proxy direct/empty/malformed host/unsupported scheme 3 each. Compare direct access for two IPs in each of the 9 explicit cases. Leave system proxy lookup out of both probes. Classifier timeout 0, 2, 60 each 4 times. IP list empty/CIDR/single address and CORS origin A/B/none each 4. Two IP and two origin decisions per case. Retry cap, refusal retries, busy load, fallback, hidden models, model ID aliases, first-token wait and patience each 12. |
| Item recovery | Every generated input has valid, different backups. Identical names and case variants 6 each, with 2 ID lookups and 1 ambiguous name per case. Provider-only and zero-time clear marks 6 each alongside one valid mark per case. Check visibility of a, b and c each time. `items` also covers duplicate IDs, proxy repair, mismatched proxy hashes, wrong row types and out-of-range cutoffs. |

These cases do not compare dynamic discovery, real network traffic, TLS, OIDC exchange, privacy filtering or arbitrary malformed input. Separate tests exercise quarantine, revocation, account and issuer spend, OIDC validation, all 31 catalog fields, and recovery after interrupted writes.
