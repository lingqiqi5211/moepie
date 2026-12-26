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
| usageCleared | 8a ledger clear marks (provider, model, at) |
| proxyCustom, githubToken, chinaMirror, npmRegistry | Preserve for settings and downloads (T3/T5). proxyCustom is the last custom address, not the active proxy. |
| redact, redactModelScore, redactShape, redactModel, redactModelName, redactModelOff, redactModelAuto, redactModelDevice, redactPersonal, redactKinds, redactWords, redactWordsAnyCase, redactWordsWhole, redactRules, redactActions, redactAllow | Preserve for privacy filtering (T2). No masking engine in this step. |
| redactRouteTo, noStats, noUsageStats | Retired (N2, N7). Preserve inert bytes. |
| otel, fetchPrivate, routerNote, mcpTelemetry, requestArchive, requestArchiveMaxMB, requestArchiveLocal, requestArchiveLocalMB, gatewayConversations | Preserve for telemetry, tools and archives (T2/T4) |
| codexWarmup, claudeWarmup, codexWarmAt, claudeWarmAt, codexWarmAts, claudeWarmAts, codexWarmAtOf, codexAutoReset, codexAutoResetOnly, codexResetLead, codexNoCredits, codexCreditsLast, noAccountDiscovery, signInLinkOnly | Preserve for account management (T2) |
| workbuddyCheckin, traeCheckin, minimaxCheckin, qoderCheckin, pluginCheckins, pluginOptions, checkinOff | Preserve for subscriptions and plugins (T2) |
| conciseOutput, claudeLeanPrompt, claudePrintMode, claudeTUIOnly, claudeRunsMost, codexTitles, codexDescriptions, codexPredictions, codexAutoReview, codexAsyncCompact, codexAsyncCompactPercent | Preserve for subscription bridges and client options (T2/T4) |
| vision, visionEffort, imageGen, imageTimeout, searcher, searcherThen, searcherEffort, searchFirst, searchAll | Preserve for media and search tools (T2) |
| theme, colorblind, reduceMotion, noSavings, noSavingsCard, noSavingsPanel, noGroupSavings, noGroupTokens, lang, currency, chineseUnits, cardHide, textSize, uiFont, codeFont, guideHidden | Preserve for appearance and localization (T3) |
| tray, panelShortcut, trayUsages, trayUsage, trayUsageEvery, trayNoLogos, trayNoBird, trayPace, trayNoCost, trayWindows, dock, dockWindow, dockNever, dockSettled, lightweight, keepAwake, keepAwakeDisplay, window, windowMaximised, windowAt | Preserve for desktop and tray (T3) |
| gatewayMode, quotaLeft, quotaReads, usageAlert, balanceAlert, resetReminder, turnDoneAlert, maskAlert, usageOrder, pluginPagesFolded, navFolded, panelUsageHidden, usageAgentsHidden, usageCardsHidden, usageAliases | Preserve for dashboard, quota and alerts (T2/T3) |
| providerGroups, providerUngroupedAt, providerUngroupedFolded | Preserve for provider cards (T3). Each group keeps id, name, members and folded. |
| sessionTerminal, sessionReads, noWSLAgents, codexAgentsV1, codexSubagentModel, desktopSubagentModel, agySubagentModel, desktopSubagentEffort, desktopLongest, desktopIsolated, desktopIsolatedClaude, agentOrder, agentsHidden, agentsShown, clientAgents | Preserve for agent wiring and sessions (T4), including asked, all, agents and extraDirs in sessionReads. |
| noUpdatePill, updateSkip, noAutoUpdate, updateEvery, noAutoDownload, autoRestart, updateMirror, updateChannel | Preserve for updater (T5) |
