# Gateway-owned handlers (7-5)

Route inventory against 0.1.17 (`53919f2f82`). `guarded_routes` installs discovery and `own/wire.rs` inside the same guard. Paths without a leading slash in the table sit under `/v1/magpie/`. GET includes HEAD. All entries require the outer guard, including unknown paths. Remote means sharing enabled, peer allowed and a valid key, except for the two explicit credential exceptions. A restricted caller has an effective model, account or budget restriction, including inherited restrictions. Locality never clears one. Browser-extension credentials cannot use these endpoints.

| Request | Local access | Remote and restricted access | Gateway source |
| --- | --- | --- | --- |
| GET `/`, `/v1`, `/v1/`, `/api/hello` | Identity, catalog size and API inventory, process fields on info only | Same, omit process fields remotely | `own/info.rs` |
| GET `/models`, `/v1/models`, `/v1/models/{id...}` | JSON or text list, individual model | Filter before aliases, labels, first/last and lookup. Require model or group permission and a permitted serving account. Hidden lookup returns 404 | `own/models.rs` |
| GET `/v1beta/models` | Gemini formatter on the pinned catalog | Same visible entries as the Chat list before aliases. Hidden names cannot cause duplicate-name suppression | `own/wire/catalog.rs` |
| GET `route` | Latest route for the session | Held keys see their own calls only | `own/wire/diagnostics.rs` |
| GET `trace` | Local and unrestricted | 403 | `own/wire/diagnostics.rs` |
| GET `concurrency` | Active requests and lanes | Unrestricted keys only | `own/wire/diagnostics.rs` |
| GET `usage` | Summary with ledger path | No remote path. Restricted gets 403 | `own/usage.rs` |
| GET `usage/requests` | Filtered ledger | Restricted always queries its own key, including options, totals, groups and charts | `own/usage.rs` |
| POST `usage/requests` | Native caller or enabled key for browsers, JSON only | Unrestricted key only. 32 MiB decoded, 5,000 records, deduplicate by reported request ID | `own/usage.rs` |
| GET `quotas`, `quotas/history`, `quotas/cards` | Report or kept snapshot, history, cached cards | Restricted needs quota grant, all provider models and matching accounts. No forwarded cards or window holds/spend. Empty selection from nonempty cards gives 403 | `own/quotas.rs` |
| POST `quotas/refresh` | Local cards only, 30 s cooldown | Same scope before refresh and on return. No forwarding | `own/quotas.rs` |
| GET `limit` | Own balance or anonymous unlimited | Own windows, expiry and issuer windows only | `own/limit.rs` |
| Inference preflight | Disabled model and group checks | Apply the same settings to every caller | `own/disabled.rs` |
| POST, GET `keys`, DELETE `keys/{id}` | Local native request to loopback host without key, or eligible issuer | Only non-issued issuer, only its children. Full secret once at creation. 1 MiB body | `own/keys.rs` |
| Change or disable a key | Local native administration only | No remote or named-key administration. No HTTP edit route exists in the reference | `own/keys.rs` |
| POST `keys/oidc` | Verified bearer and configured rule, lifetime capped by rule | Same with sharing and peer checks, no gateway credential required. Throttle remote failures. 1 MiB body | `own/keys.rs`, `own/oidc.rs` |
| GET `/me` | Static page without credentials | No key required after peer checks. Never accept URL keys. Setup examples use a placeholder until the user opts in | `own/me.rs` |
| GET `me` | Enabled key required, header only | Own totals, top eight, limits and visible models only | `own/me.rs` |
| GET `/api/version`, `/api/tags`, POST `/api/show` | Ollama identity and discovery | Same filtered inventory. Hidden models return 404 | `ollama.rs` |
| POST `/api/chat`, `/api/generate` | Convert to Chat and adapt reply | Same guard, account checks and model scope, including load-only calls | `ollama.rs`, `ollama/` |

## Listener integration

`permissions_on_all_management_paths` runs each method on a real listener as local, shared with a restricted key, shared without a key, and cross-site. A page-port marker demotes a loopback connection to the shared policy. Cross-site requests get 403. An exchange with no bearer gets 401 before CORS. Shared requests without a credential get 401 except for `/me`. `storage_uses_listener_identity` checks issue, import, replay, scope and revocation. `scoped_discovery_and_immediate_revocation` covers alias and process visibility. `socket_checks_each_turn` and `disabled_before_every_protocol_and_count` change the live settings without rebuilding the listener. `management_contract` runs the same assertions against both CLI programs.

One guard supplies `Caller`. One pinned frame supplies settings, models, groups and prices. The listener shares the body room, key store, throttle, replay cache and refresh cooldown across reloads. Blocking workers read files and SQLite. Explicit config has no ledger or key store. The server schedules pruning every ten minutes with the other workers. Only the main loop reserves and settles caller and issuer budgets. Queries, management, counts and load-only requests make no reservation. Generated WebSocket turns enter the loop once. T2-5 supplies quota data. Until then the source returns empty cards, with 12-second read and 30-second refresh deadlines.

Unregistered paths and unsupported methods return the legacy Chat 404 after authentication. T4-4 owns MCP routing, T4-7 browser endpoints, T4-5 media and retrieval, T2-4 Claude runs, T2-2 the Codex subscription catalog and the agent integration batch the Muse catalog. None of those routes is installed by management. Restart belongs to 7-4 and the updater. `omarchy`, `heap`, `cpu` and `goroutines` are retired (N3 and N6).

## OIDC rule storage

Pass the data root to `moepie_core::access::oidc`. `path(root)` resolves to `v2/oidc-rules.json`. Nothing reads or replaces the legacy file at the root. `read_raw(root)` keeps each original JSON element in `entries[i].raw`, plus its parsed `rule` when possible and an optional `problem`. `rules(root)` returns only eligible policies in order. A missing rule file is empty. A malformed document fails closed. The key file is read again at issuance.

For migration, `validate_and_encode(bytes, &[Key])` takes the proposed v2 key metadata. It performs no I/O. Save `Migration.bytes` and surface diagnostics from `Migration.entries`. Invalid entries survive for repair without being granted access. For administration, `add(root, Rule)` supplies the legacy defaults for blank id, issuer, audience and zero ttl. `update(root, revision, index, Rule)` and `remove(root, revision, index)` require the zero-based slot and revision from `read_raw`. Refresh after conflicts. Every edit locks, reads again, backs up previous bytes and atomically replaces the array. A backup cannot authorize a caller.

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
| KeyLimitRefusesBeforeUpstream, KeyLimitHoldsParallelRequests, KeyLimitSeveralLimits, KeyLimitReservesDecodedBody, KeyModelLimitHoldsGeminiCallsAtOnce, GeminiPathModel | `limit_envelopes_and_issuer` checks read-only balances. 5d-5 owns reservation, rejection and pricing. Guard and routing own decoded size and Gemini model extraction. |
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
| ProvidersNotSetUpAreNamed, DeletedProviderListedApartAndMarked, DeletedProviderNamedAndMerged, ModelsNameTheRouterAndTheModelItPicked | `summary_uses_current_destinations_and_billing` checks router identity, destinations, key groups and billing. Configured icons, display names and deleted provider merging require the live directory at binding. |
| PageSummaryCacheCoalescesAndExpires, PageInReadsTheKeptSummary, PageSummaryCacheSeparatesKeys, PageSummaryCacheKeysOnState, SummaryStateKeyMovesWithSettings | No process-global page cache in this adapter. Each read uses one SQLite statement and one pricing view. Any reuse across calls must be scoped to the live generation and caller at binding. |
| QuotasHistory, HeldKeyToldItsOwnQuotas, HeldKeyToldNoAccounts, HeldKeyToldNoWindowHolds, RemoteMagpieShowsHeldKeyItsQuotas | `scoped_cards_and_cooldown` covers history parameters, grant, provider, user, ambiguous accounts, forwarded cards and window fields. |
| RemoteMagpieQuotas, RemoteMagpieShowsBackgroundReadings, QuotasOverLAN, LANRefusalSaysWhichKey | `scoped_cards_and_cooldown` separates live, kept and cached sources. T2-5 owns remote transport, 7-2 owns LAN authentication. |
| LANGuard, LANModelsWithKeyBesideAnotherToken, NetworkGatewayGuardsEveryRoute, ClientPathCoversHandler, ClientPathOnlyClean | Guard coverage and `permissions_on_all_management_paths`, including path and method fallbacks. |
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

Pass `ollama::prepare` the decoded request before dispatch. Forward only `Forward.body` to the existing Chat handler with the same authenticated caller and generation. Apply ordinary disabled checks, admission and settlement once. Use `Writer::whole` for one completion or `push` followed by `finish` at clean EOF. Use `Writer::failure` with the sanitized Chat message and retry headers. For restricted callers collapse missing and unauthorized models to the same 404. Forward nonempty requests even when discovery has no match. Discard a writer on transport interruption. No request or reply state survives the call. Individual SSE records and buffered replies are bounded by the protocol limit, with at most 4,096 tool entries. Only validated retry and reset headers pass through. Restricted callers receive `chat request failed` for in-band Chat errors, both streamed and whole. Unrestricted callers receive the Chat message.

Use a single listener-scoped OIDC replay cache across generations. Key entries by the digest of issuer and token ID. Remove expired entries after 60 seconds of clock skew. A full table (16,384 entries) or unreadable key store returns 503 without debiting the shared login throttle. Missing and empty `jti` bypass replay checks as in 0.1.17. `Workers::prune` calls `KeyStore::prune` every ten minutes and joins the last write at shutdown. The static page contains no credentials. It restores the tab's `sessionStorage` entry and requires an unchecked-by-default switch to include the key in setup examples. Forget clears both.

The cooldown stores up to 4,096 actual card identities or configured local provider IDs per listener. An unrestricted caller may refresh an uncached local provider once per cooldown. Forwarded-only cards do not qualify. Users are case-folded. Blank users are absent. Cooldowns expire after 30 seconds on a monotonic clock. Evict only the oldest on overflow. A restricted bulk refresh claims each visible local card separately. Only unrestricted bulk refreshes share the global slot. Ignore `user` without `provider`. Never send request headers, raw errors or untrusted source data to a log.

`bare_matches_routing`, `agent_and_key_before_aliases` and `bare_names_are_scoped` apply `provider/bare.go`: candidate names come from shown provider entries, never groups alone. Use the real group first, then provider resolution. Omit hidden targets without retargeting. A lookup returns the bare ID. `disabled_preflight` uses the same settings for the catalog and route snapshots. Go `IDDisabled`, `resolveIn` and `ModelDisabled` compare listed names and patterns without reversing model ID overrides. As before, disabling the real model does not disable a differently spelled alias, and disabling an alias does not disable its target. A missing directory entry cannot itself establish that a group was disabled.

Unrestricted detail rows preserve the stored error, issuer, archive and attempts. Restricted rows redact those fields. `access::issuer_changes_immediately` already tests disabling the issuer and narrowing its grants.

## Review follow-up

`nullable_history_and_wrapped_images`, `wrapped_image_type`, `explicit_nulls_in_chat_reply` and `named_error_is_terminal` cover Go zero values for explicit nulls, folded base64, successful null errors and terminal SSE errors. `serving_accounts_and_groups` now checks distinct first and last IDs. Together with `model_metadata_and_untrusted_calls` it checks special model labels and omitted tool fields. A model-restricted caller still needs an account serving the model even with no account filter. Unrestricted inventory is unchanged. `native_administration` includes IPv4-mapped loopback. `scoped_cards_and_cooldown` checks trailing slashes on quota routes.

`missing_policy_and_unverified_claims` checks rule order, repeated missing IDs and unavailable storage. `full_replay_cache_is_not_a_failed_login` fills all 16,384 slots. `children_and_delegation` checks revocation through the issuer, complementing the existing access test. `private_totals_and_static_shell` checks an issuer-only limit. No second reservation entry point remains to test against the main loop. Count, refresh and show are outside that loop by design. Registration must verify this boundary.

The four Go fixture tests require `OWN_REFERENCE` and its sibling `response.jsonl`. The calendar replay uses `OWN_CALENDAR`. Run these explicitly with `--include-ignored --skip ledger::replay::bench`. Missing fixtures fail an explicit run. The separate benchmark needs an isolated 200,000-row database.

## Usage query review

Pass a `SqliteLedger` and a pinned viewer clock to `usage::Data`. `summary_with_providers` also accepts the non-secret destination and billing flags from that same generation. `summary` uses just the recorded identities. Apply key scope in SQL before visiting rows. The visitor holds one statement until the last match, including rows outside the requested detail page. `backdated_write_waits_for_next_read` commits another record during the scan at row 500. It appears only in the next read.

`calendar_and_facets`, `group_order_and_row_paging` and `summary_preserves_dimensions` cover civil days, both DST changes, rolling hours, Monday weeks, facet exclusions, groups and independent row pagination. `future_preset` keeps the exclusive next local midnight for today, seven days and thirty days, matching `/me` and excluding accepted future reports that fall on the next day. `replay_calendar` reads the offline Go outputs with `OWN_CALENDAR`. It covers 13 request pages and one summary. In the synthetic gateway fixture Go preserved seven explicit costs on the page but dropped them in the indexed summary. Both Rust views retain the supplied total of USD 1.75. Icons and configured display names remain with registration.
