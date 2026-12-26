# Gateway-owned handlers (7-5a)

Offline handler inventory against 0.1.17 (`53919f2f82`). Nothing here registers a route. Paths without a leading slash in the table sit under `/v1/magpie/`. GET includes HEAD. All entries require the outer guard, including unknown paths. Remote means sharing enabled, peer allowed and a valid key, except for the two explicit credential exceptions. A restricted caller has an effective model, account or budget restriction, including inherited restrictions. Locality never clears one. Browser-extension credentials cannot use these endpoints.

| Request | Local access | Remote and restricted access | Gateway source |
| --- | --- | --- | --- |
| GET `/`, `/v1`, `/v1/`, `/api/hello` | Identity, catalog size and API inventory, process fields on info only | Same, omit process fields remotely | `own/info.rs` |
| GET `/models`, `/v1/models`, `/v1/models/{id...}` | JSON or text list, individual model | Filter before aliases, labels, first/last and lookup. Require model or group permission and a permitted serving account. Hidden lookup returns 404 | `own/models.rs` |
| GET `usage` | Summary with ledger path | No remote path. Restricted gets 403 | `own/usage.rs` |
| GET `usage/requests` | Filtered ledger | Restricted always queries its own key, including options, totals, groups and charts | `own/usage.rs` |
| POST `usage/requests` | Native caller or enabled key for browsers, JSON only | Unrestricted key only. 32 MiB decoded, 5,000 records, deduplicate by reported request ID | `own/usage.rs` |
| GET `quotas`, `quotas/history`, `quotas/cards` | Report or kept snapshot, history, cached cards | Restricted needs quota grant, all provider models and matching accounts. No forwarded cards or window holds/spend. Empty selection from nonempty cards gives 403 | `own/quotas.rs` |
| POST `quotas/refresh` | Local cards only, 30 s cooldown | Same scope before refresh and on return. No forwarding | `own/quotas.rs` |
| GET `limit` | Own balance or anonymous unlimited | Own windows, expiry and issuer windows only | `own/limit.rs` |
| Inference preflight | Disabled model and group checks, reserve using decoded bytes | Same, including issuer. Refusal before upstream, reset headers on 429, 503 when unavailable | `own/disabled.rs`, `own/limit.rs` |
| POST, GET `keys`, DELETE `keys/{id}` | Local native request to loopback host without key, or eligible issuer | Only non-issued issuer, only its children. Full secret once at creation. 1 MiB body | `own/keys.rs` |
| Change or disable a key | Local native administration only | No remote or named-key administration. No HTTP edit route exists in the reference | `own/keys.rs` |
| POST `keys/oidc` | Verified bearer and configured rule, lifetime capped by rule | Same with sharing and peer checks, no gateway credential required. Throttle remote failures. 1 MiB body | `own/keys.rs`, `own/oidc.rs` |
| GET `/me` | Static page without credentials | No key required after peer checks. Never accept URL keys or render a secret in setup examples | `own/me.rs` |
| GET `me` | Enabled key required, header only | Own totals, top eight, limits and visible models only | `own/me.rs` |
| GET `/api/version`, `/api/tags`, POST `/api/show` | Ollama identity and discovery | Same filtered inventory. Hidden models return 404 | `ollama.rs` |
| POST `/api/chat`, `/api/generate` | Convert to Chat and adapt reply | Same guard, account checks and model scope, including load-only calls | `ollama.rs`, `ollama/` |

## Wiring outside this change

7-5 registration must use one guard and its `Caller`, one pinned generation, the listener's shared body room, limiter and key store. Run blocking storage calls on the blocking pool. Use the filtered inventory for Gemini, Muse, Codex and agent-specific renderers before formatting. 5d-5 owns candidate enforcement, settlement and rejected-call recording. T2-5 supplies the actual quota readers and refresh operations. Keep reads bounded to 12 seconds and refresh to 30 seconds.

Return the old Chat 404 for unmounted paths and methods. Registration and client-path enumeration belong to the wiring pass. `route`, `trace`, `concurrency` belong to the session and diagnostics work (5d-3 and registration), `restart` to 7-4 and the updater, `claude-runs` to T2-4, `mcp`, `browser`, `browser/extension` to their MCP and browser batches. `omarchy`, `heap`, `cpu` and `goroutines` are retired (N3 and N6).

## Reference test ledger

Names in the left column are Go test functions without `Test`. Rust names without a suite are in `tests/unit-rust/tests/own`. A handler assertion does not cover registration, real peers or outbound transport.

| 0.1.17 case | Rust evidence or remaining owner |
| --- | --- |
| InfoCountsModelsOnceAChange | `local_and_shared_info` consumes a count. Live generation invalidation stays with 7-3 and binding. |
| LANModelsAsText, GatewayKeyAccountsListModels, GatewayKeyAccountsOnlyHoldTheModels | `serving_accounts_and_groups`, `replay_visibility`, `access::accounts_imply_provider_models` |
| GatewayKeyModelsHoldAKey, GatewayKeyModelsMatchTheServingProvider, GatewayKeyModelsNameAGroup, GatewayKeyAccountsHoldAKey | `serving_accounts_and_groups`, `replay_visibility`, `access::named_and_nested_groups`. Actual candidate refusal belongs to 5d-5. |
| GatewayKeyModelsHoldTheImageAndVideoLists, GatewayKeyAccountsHoldTheImageAndVideoLists | `serving_accounts_and_groups` checks both lists. |
| GatewayKeyAccountsDrawOnAllowedAccounts, GatewayKeyAccountsVideoOnAnAllowedKey, GatewayKeyAccountsDrawOnAnAllowedKey | Media execution waits for T4-5. Inventory checks precede formatting here. |
| GatewayKeyAccountsCountTokens, GatewayKeyModelsHoldCountTokensAndSystemOne, GatewayKeyAccountsSystemOne, GatewayKeyAccountsSystemOneOnAKey, GatewayKeyAccountsHoldASideCall, GatewayKeyAccountsOfANamedProvider | 5d-5 selects accounts for side calls and the count and decision routes. The inventory cannot settle a call. |
| KeyListShowsWhatItDid, KeyListSeesChangesNextRequest | `access::issuer_changes_immediately`. CLI key listing and reload use the key store outside this adapter. |
| ModelsList, ModelsListContext, ModelsListReasoning, ModelsListUsersNameAndLevels, ModelsListTiersForEveryClient, ModelsListSuffixModes, ModelsListPricing, OnlyPickedModelsList | Inventory and basic Chat format in `serving_accounts_and_groups`. Client-specific suffix, price, alias and tier presentation belongs with discovery binding. |
| DisabledModelRefusedOnEveryRoute, DisabledEmbeddingsModelRefused, DisabledCodexModels, DisabledCodexModelsListed | `disabled_preflight` handles requested, resolved, count and Codex checks. Wire before inference and while formatting Codex lists in 3c and 7-5. |
| KeyLimitRefusesBeforeUpstream, KeyLimitHoldsParallelRequests, KeyLimitSeveralLimits, KeyLimitReservesDecodedBody, KeyModelLimitHoldsGeminiCallsAtOnce, GeminiPathModel | `limit_envelopes_and_issuer`, `budget::coincident_windows_share_holds_and_report_the_last_exhausted_reset`. Upstream counters and decompression require 5d-5 and guard binding. |
| KeyLimitWindowResets, KeyLimitReservationsStayInTheirWindow | `budget::late_settlement_and_release_leave_the_next_windows_hold_intact` |
| KeyLimitDaysCycleAndReset, KeyLimitCalendarReset, KeyLimitHoursCycle | `budget_limits::edits_preserve_cycles_reject_duplicate_windows_and_reset_one_or_all`, `calendar_reset_ignores_anchors_outside_the_current_window`, `ten_days_and_five_hours_keep_the_same_instants_across_three_zones_and_dst` |
| KeyLimitWindowsThatStartTogetherCountACallOnce | `budget::coincident_windows_share_holds_and_report_the_last_exhausted_reset` |
| CostLimitCountsTheRateWindow, BareModelHoldSettlesAtTheCallsCost | `budget::spend_uses_uncleared_raw_calls_original_prices_and_only_new_ids`, `issuer_rejection_rolls_back_child_and_cost_holds_settle_atomically` |
| ReserveHoldsCostOfBareModel, ReserveBareModelBurstStopsAtTheCap | `budget::key_bursts_stop_at_the_held_amount_for_bare_and_qualified_names` |
| HoldPriceOfEveryName, HoldPriceWithNothingPriced, HoldPriceAtTheTier | `budget_limits::one_target_reserves_the_higher_price_of_its_two_names_in_either_order`, `reservation_prices_use_reachable_ids_then_highest_served_then_thirty`. Tier prices come from core. |
| UsageOverGateway, LedgerKeyFilterInKeyOrder | `summary_and_scoped_rows`, `replay_ledger`. Key order comes from the supplied listing. |
| UsageIngest, UsageIngestAccess, UsageIngestTellsSpeed, UsageIngestValidation, UsageIngestTimesChecked | `imports_validate_then_commit_once`, `usage_ingest::report_validates_in_field_order_before_any_write`, `report_keeps_speed_cost_unicode_and_accepted_positions_after_replay` |
| UsageIngestBackfill, UsageIngestConcurrent | `usage_ingest::report_backfills_five_thousand_on_their_original_days_and_rolls_back_on_error`, `simultaneous_posts_and_gateway_calls_keep_only_one_of_each_reported_id` |
| UsageIngestTouchesNoLimit | `imports_validate_then_commit_once` uses the reported transaction alone. Settlement exclusion is part of 5d-5. |
| ProvidersNotSetUpAreNamed, DeletedProviderListedApartAndMarked, DeletedProviderNamedAndMerged, ModelsNameTheRouterAndTheModelItPicked | The ledger retains raw identities. Configured labels, deleted provider merging and router display names need the live usage directory at binding. |
| PageSummaryCacheCoalescesAndExpires, PageInReadsTheKeptSummary, PageSummaryCacheSeparatesKeys, PageSummaryCacheKeysOnState, SummaryStateKeyMovesWithSettings | No process-global page cache in this adapter. Each cursor walk uses the injected view. Any reuse across calls must be scoped to the live generation and caller at binding. |
| QuotasHistory, HeldKeyToldItsOwnQuotas, HeldKeyToldNoAccounts, HeldKeyToldNoWindowHolds, RemoteMagpieShowsHeldKeyItsQuotas | `scoped_cards_and_cooldown` covers history parameters, grant, provider, user, ambiguous accounts, forwarded cards and window fields. |
| RemoteMagpieQuotas, RemoteMagpieShowsBackgroundReadings, QuotasOverLAN, LANRefusalSaysWhichKey | `scoped_cards_and_cooldown` separates live, kept and cached sources. T2-5 owns remote transport, 7-2 owns LAN authentication. |
| LANGuard, LANModelsWithKeyBesideAnotherToken, NetworkGatewayGuardsEveryRoute, ClientPathCoversHandler, ClientPathOnlyClean | Guard coverage and 7-5 registration. This module receives the authenticated caller and installs no paths. |
| AdditionalBodyReadersHaveDeadlines, MCPBodyTooLarge, MediaJSONPastOldBodyLimit, BodyRejectionErrorShapes, CodexBodyReadsPastOldLimit, LargeRequestEndpoints, RequestTailAfterOldLimit | Guard body reader and the corresponding protocol batches. The functions here consume already decoded slices. |
| KeysEndpointWhoMayIssue | `native_administration`, `children_and_delegation` check host, browser marks, delegated scope, administration, masked listing, stale revisions and revocation. |
| IssuedKeyExpiresOnEveryRoute, IssuedKeysSpendTheirIssuersLimit | `children_and_delegation`, `limit_envelopes_and_issuer` and `budget::issuer_rejection_rolls_back_child_and_cost_holds_settle_atomically`. Guard binding enforces expiry on every route. |
| OIDCTokenTradedForKey, MatchEachCheck | `exchange_scopes_and_expiry` uses an injected, offline verifier. Checks issuer, audience, time, required claims, token reuse, issuer bounds, generic refusals and throttling. |
| KeysCachedAndKept, UnreadKeysLetNothingIn | `exchange_scopes_and_expiry` refuses an unverified token. Discovery, key rotation, caching and signature verification belong to the trusted provider adapter at binding. |
| AddRefuses | `missing_policy_and_unverified_claims` rejects missing policy fields. Rule persistence and GitHub scope validation belong to rule configuration. |
| KeyPageTellsAKeyItsOwn, KeyPageRefusesWithoutItsKey, KeyPageOpensWithoutAKey | `private_totals_and_static_shell` checks independent periods, top eight, filtering, URL-key refusal and the public shell. Only exact GET or HEAD `/me` bypasses key validation in the guard. |
| OllamaModelRoutes, OllamaRoutesHoldAKey, OllamaRoutesGuarded | `discovery_and_load`, `bare_names_are_scoped` exercise version, tags, show, load and denial before forwarding. Registration and the LAN guard still own peer checks. |
| OllamaChatStreams | `request_mapping`, `explicit_call_ids_win_over_names`, `fragmented_stream`, `contiguous_data_and_tool_cap` check image parts, tool history, fragmented UTF-8, deltas, accumulated calls, timing and the final usage row. |
| OllamaChatWhole, OllamaGenerate | `generated_text_and_whole`, `replay_conversion`, `replay_replies` compare request JSON and response records, including suppressed thinking and structured arguments. |
| OllamaChatErrors | `request_mapping`, `errors_are_terminal`, `unfinished_tools_have_a_shared_byte_limit` check rejection, status, retry metadata, a single redacted error and cumulative limits on tool fragments. |
| OllamaClientChats | `replay_conversion` covers the Chat boundary. A real client's transport and upstream behavior need the 7-5 route binding. |
| GatewayKeyAccountsHoldCodexOwnModel, GatewayKeyAccountsHoldCodexCompact, GatewayKeyCompactOnCodexAPIKey, GatewayKeyModelsHoldCodexOwnModel | 3c and 5d-5 own Codex account selection and compaction. No transport selection runs here. |
| QuotasLastServedAt, KeyLimitsOnAndOff | T2-5 owns service timestamps. Plugin lifecycle belongs to the budget plugin. This adapter reads their public values. |
| HubMCPHeldToKeyLimit, ImageMCPHeldToKeyLimit, MCPCallCountsInNoKeyLimit | The MCP batch must run its own admission and settlement. |

Pass `ollama::prepare` the decoded request before dispatch. Forward only `Forward.body` to the existing Chat handler with the same authenticated caller and generation. Apply ordinary disabled checks, admission and settlement once. Use `Writer::whole` for one completion or `push` followed by `finish` at clean EOF. Use `failure` for HTTP errors. Discard a writer on transport interruption. No request or reply state survives the call. Individual SSE records and buffered replies are bounded by the protocol limit, with at most 4,096 tool entries. Only validated retry and reset headers pass through. Errors never reflect raw upstream messages.

Use a single listener-scoped OIDC replay cache across generations. Key entries by the digest of issuer and token ID. Remove expired entries on each claim after 60 seconds of clock skew and fail closed at 16,384 entries. The guard owns the shared failure throttle. Schedule `KeyStore::prune` every ten minutes in 7-4. The page keeps a credential in tab memory only and never inserts it in example text, storage or clipboard content.

The cooldown stores at most 4,096 provider and folded user pairs per listener, evicting after 30 seconds on the next refresh. Never send request headers, raw errors or untrusted source data to a log. Keep the returned reservation alive until settlement or release.
