# Gateway-owned handlers (7-5)

Route inventory against 0.1.17 (`53919f2f82`). `guarded_routes` installs discovery and `own/wire.rs` inside the same guard. Paths without a leading slash in the table sit under `/v1/magpie/`. GET includes HEAD. All entries require the outer guard, including unknown paths. Remote means sharing enabled, peer allowed and a valid key, except for the two explicit credential exceptions. A restricted caller has an effective model, account or budget restriction, including inherited restrictions. Locality never clears one. Browser-extension credentials cannot use these endpoints.

| Request | Local access | Remote and restricted access | Gateway source |
| --- | --- | --- | --- |
| GET `/`, `/v1`, `/v1/`, `/api/hello` | Identity, catalog size and API inventory, process fields on info only | Omit process fields remotely. Count the entire catalog before client preferences. Unlike 0.1.17, count only entries the key can access to avoid disclosing other models | `own/info.rs` |
| GET `/models`, `/v1/models`, `/v1/models/{id...}` | JSON or text list, individual model | Check model or group permission and a permitted serving account before labels and aliases. A direct lookup ignores client visibility, picks and hiding. Unauthorized names return 404 | `own/models.rs` |
| GET `/v1beta/models` | Gemini formatter on the pinned catalog | Same visible entries as the Chat list before aliases. Hidden names cannot cause duplicate-name suppression | `own/wire/catalog.rs` |
| GET `route` | Latest route for the session | Held keys see their own calls only | `own/wire/diagnostics.rs` |
| GET `trace` | Local and unrestricted | 403 | `own/wire/diagnostics.rs` |
| GET `concurrency` | Active requests and lanes | Unrestricted keys only | `own/wire/diagnostics.rs` |
| GET `usage` | Summary with ledger path | No remote path. Restricted gets 403 | `own/usage.rs` |
| GET `usage/requests` | Filtered ledger | Restricted always queries its own key, including options, totals, groups and charts | `own/usage.rs` |
| POST `usage/requests` | Native caller or enabled key for browsers, JSON only | Unrestricted key only. 32 MiB decoded, 5,000 records, deduplicate by reported request ID | `own/usage.rs` |
| GET `accounts` | One frame supplies login rows, key fingerprints, model lists and prices | Quota access plus account and model filters, including read-only callers | `own/accounts.rs` |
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

The four shared catalog scenarios in `tests/conformance/tests/catalog/mod.rs` check group labels and collisions, omission of group `native_endpoints`, direct lookup of a hidden model, and catalog size and display names. `id` and `first` use `magpie_label` for `display_name` unless `x-magpie-drawers` is set. The `fix3_` tests in `own/listed.rs` and `assembly/own.rs` also check key scope, bare names, automatic groups and client overrides.

`permissions_on_all_management_paths` runs each method on a real listener as local, shared with a restricted key, shared without a key, and cross-site. A page-port marker demotes a loopback connection to the shared policy. Cross-site requests get 403. An exchange with no bearer gets 401 before CORS. Shared requests without a credential get 401 except for `/me`. `storage_uses_listener_identity` checks issue, import, replay, scope and revocation. `usage_alias_in_summary_only` checks that a saved usage alias joins models in the summary after a reload and leaves request rows unchanged. `scoped_discovery_and_immediate_revocation` covers alias and process visibility. `socket_checks_each_turn` and `disabled_before_every_protocol_and_count` change the live settings without rebuilding the listener. `management_contract` runs the same assertions against both CLI programs.

## Account discovery in upstream `bd86391015fb`

| Go test (without `Test`) | Rust regression |
| --- | --- |
| AccountsListsEveryAccountAndKey | `accounts_list_ids_full_and_login_state` checks same-label logins with distinct IDs, a stopped key and a login without a quota card. `accounts_held_reader_and_hidden_prices` covers LAN authentication and visibility. |
| AccountPinnedByListedID, AccountPinnedOffKey | `accounts_remote_pin_round_trip` passes the gateway's `pin` back on a shared connection, checks the next ordinary request and verifies upstream call counts after caller restrictions change. |
| AccountsListTellsEveryModel, AccountsListTellsEveryModelInFull | `accounts_list_ids_full_and_login_state` checks all 30 IDs, an unsupported API, model 29's price and equality of common fields with the ordinary 24-row inventory. |
| AccountsListModelsOfAHeldKey | `accounts_held_reader_and_hidden_prices` combines a spending limit, quota permission, model and account filters and browser restrictions. |
| ReadOnlyKeyEveryRoute | `read_only_before_intake_and_each_socket_turn` checks matched methods, aliases, a registered agent prefix, missing routes, child keys, an upgrade and a live socket turn. `read_only_survives_import_rotation_and_inheritance` covers migration. `read_only_parent_disables_an_existing_oidc_rule` checks saved rules and stale issuer identities. |

`pin_review_discovery_advertises_accounts_once` checks both `/v1` spellings.
`accounts_review_empty_disabled_unicode_and_head` covers empty logins, a disabled
provider, a masked non-ASCII key and the empty HEAD body. The two
`read_only_review_*` listener tests check that `/v1/magpie/me` returns
`readOnly`, an empty model list and empty tiers for a reader, and that a browser
key can use only an exact GET match for the extension in a test router. A
parameterized route or an unmounted path stays forbidden. The migration test
`read_only_review_lan_marker_cannot_displace_a_real_sharing_key` checks the
legacy LAN flag, key ID and settings mirror.

After quota authorization, discovery and planning use `Frame::account_readings`.
A custom source has a five-second deadline. Discovery reads no billing ledger.
`accounts_review_group_only_grant_reads_the_custom_source_once_after_auth`
checks that a group grant allows the account but omits its direct models.
`accounts_review_unavailable_is_scoped_and_last_good_survives` and
`accounts_review_custom_failure_only_affects_an_authorized_query` cover a
sanitized 503 for a failed source within the caller's query and permissions.
Unrelated or hidden providers do not cause this error. A valid empty store
returns an empty list. A stale store retains its last successful snapshot.

`accounts_subscription_*` covers a provider with only subscription logins
and no group. Direct grants use the published routing catalog. An authorized
group can expose a login without exposing its direct model. If a failed
source prevented publication at startup, only an otherwise visible and
permitted model can trigger a 503. That check grants no rows or pin hints.
The tests cover recovery, budget and account restrictions, hidden providers,
and the names shown on 404 and 429.

`own::accounts::pin` formats the ASCII selector for rows and unnamed key
hints. Pass the original provider and public ID to this function. The `id`
field retains the original login ID or the legacy key fingerprint. See the
[pin cases](plan-coverage.md#pin) for percent escapes and request handling.

`internal/provider/provider.go` uses `Mask` for an unnamed key. An ASCII key
of eight bytes or fewer becomes one bullet per byte. Longer ASCII keys show
four bytes at either end with an ellipsis between them. For non-ASCII values
the gateway hides every character and emits at most eight bullets to avoid
slicing a UTF-8 character or showing any secret bytes. The public ID uses the
legacy fingerprint. Routing keeps its own internal ID.

`Guard::follow` checks the matched route after agent prefix removal. Missing
patterns and new methods default to denial for read-only keys. A browser
restriction still applies. The key file omits false `readOnly` flags. Imported
readers lose sharing and issuing privileges. An existing child also inherits a
parent's read-only restriction. CLI issuance remains unchanged.

## Request handling

One guard supplies `Caller`. One pinned frame supplies settings, models, groups and prices. The listener shares the body room, key store, throttle, replay cache and refresh cooldown across reloads. Key issuance and usage import check authorization before reading a payload. Import also checks the media type. Refresh ignores the body. Blocking workers handle discovery, bulk conversion, files and SQLite. `/api/version` needs no directory. Explicit config has no ledger or key store. A first local issue or CLI insertion may create a missing key file under lock. A damaged file is never replaced. Only the main loop reserves and settles caller and issuer budgets. Queries, management, counts and load-only requests make no reservation. Generated WebSocket turns enter the loop once. The [quota tests](quotas-coverage.md) distinguish live, kept and refreshed cards. `quota_wait_deadlines` checks the caller’s wait.

`assembly/own/review.rs` checks the visible Gemini IDs (including real automatic groups), unlisted group members, first issuance, delegation, header precedence, JSON body errors, startup pruning and trace lift times. `lifted` is null without entries and a map otherwise. `assembly/own/workers.rs` checks thread isolation, quota deadlines and a failing frame source. Disabling a model also removes its aliases from the planner's served set, as in `provider.Unflat` and `ClaudeUndashed`. Recognition of flat, dashed and desktop names follows that set. The gateway does not invent a replacement for a missing alias.

Unregistered paths and unsupported methods return the legacy Chat 404 after authentication. T4-4 owns MCP routing, T4-7 browser endpoints, T4-5 media and retrieval, and the agent integration work covers the Muse catalog. The gateway handles [Claude turns](claude-bridge-coverage.md) and the [Codex subscription catalog](codex-backend-coverage.md) outside management. Restart belongs to 7-4 and the updater. `omarchy`, `heap`, `cpu` and `goroutines` are retired (N3 and N6).

## OIDC rule storage

Pass the data root to `moepie_core::access::oidc`. `path(root)` resolves to `v2/oidc-rules.json`. Nothing reads or replaces the legacy file at the root. `read_raw(root)` keeps each original JSON element in `entries[i].raw`, plus its parsed `rule` when possible and an optional `problem`. `rules(root)` returns only eligible policies in order. A missing rule file is empty. A malformed document fails closed. The key file is read again at issuance.

For migration, `validate_and_encode(bytes, &[Key])` takes the proposed v2 key metadata. It performs no I/O. Save `Migration.bytes` and surface diagnostics from `Migration.entries`. Invalid entries survive for repair without being granted access. For administration, `add(root, Rule)` supplies the legacy defaults for blank id, issuer, audience and zero ttl. `update(root, revision, index, Rule)` and `remove(root, revision, index)` require the zero-based slot and revision from `read_raw`. Refresh after conflicts. Every edit locks, reads again, backs up previous bytes and atomically replaces the array. A backup cannot authorize a caller.

## OIDC exchange

`own/wire/exchange.rs` reads the rules off the I/O thread. It uses the issuer in the signed payload only to select a configured issuer, then checks RS256, expiry, optional start and issue times, audience and all required claim globs. Clock tolerance is 60 seconds. The first matching policy wins. Replay protection runs before the optional 1 MiB body is read. The body may shorten the lifetime or narrow model access. A change to the parent key still applies at issuance.

Each listener keeps up to 256 issuer key sets across reloads. Concurrent misses share one refresh per issuer. If a caller disconnects during discovery or key retrieval, other callers can still use that refresh. A fresh cached key remains available while a different key loads. Dropping the listener cancels outstanding reads. The normal lifetime is one hour. Unknown key IDs trigger another attempt after at least ten seconds. Failed refreshes keep the last valid set. At capacity, discard idle sets outside that retry interval.

Each document has a ten-second deadline and a 1 MiB limit. Follow at most ten requests including the initial GET. Require HTTPS throughout and reject credentials in URLs. Never forward caller headers. Pin direct DNS answers and retain the TLS hostname. The configured issuer and any redirect or key URL on its exact host and effective port may use internal addresses even before interface enumeration. A different origin requires a populated interface list and exclusively public answers for direct connections. The fake-IP range `198.18.0.0/15` is allowed unless an address belongs to this machine.

The guard and OIDC verifier share a one-second interface cache. A failed or timed-out read clears the observation. A truncated observation (more than 256 addresses) cannot establish that an outbound address is remote. `small5_exchange_uses_the_listener_address_cache` exercises the mounted exchange through a loopback proxy. `address_exception_is_lazy_shared_and_cleared_on_failure` checks that both consumers see the same observation and expiry.

Proxy selection uses the listener's pinned outbound settings on each hop. Before consulting a proxy, reject cross-origin single-label names, `localhost`, `.localhost`, `.local` (including trailing dots) and non-public or local IP literals. The configured proxy or `direct` takes precedence over environment settings, as in 0.1.17 `netproxy.Install`. Loopback, literal LAN addresses and `.local` bypass the proxy. For proxied domain names, DNS and checks on the resolved addresses remain the proxy's responsibility. This omits the old speculative LAN DNS lookup. `oidc_policy_75_*` covers an internal TLS connection, origin and port changes, fake IPs, proxy selection and an actual CONNECT request without a bearer token.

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
| ModelsList, ModelsListContext, ModelsListReasoning, ModelsListUsersNameAndLevels, ModelsListTiersForEveryClient, ModelsListSuffixModes, ModelsListPricing, OnlyPickedModelsList | `serving_accounts_and_groups` and `own/listed.rs` cover inventory, suffix modes, aliases and client filtering. Price and tier presentation belong with discovery binding. |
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
| RemoteMagpieQuotas, RemoteMagpieShowsBackgroundReadings, QuotasOverLAN, LANRefusalSaysWhichKey | `scoped_cards_and_cooldown` separates local sources. `f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key` and `f1c_asked_peer_get_only_reads_cards_and_limits_already_held_by_the_peer` check peer reads. `managed_credentials` covers the guard. Confirm the LAN refusal text in the network acceptance test. |
| LANGuard, LANModelsWithKeyBesideAnotherToken, NetworkGatewayGuardsEveryRoute, ClientPathCoversHandler, ClientPathOnlyClean | Guard coverage and `permissions_on_all_management_paths`, including path and method fallbacks. |
| AdditionalBodyReadersHaveDeadlines, MCPBodyTooLarge, MediaJSONPastOldBodyLimit, BodyRejectionErrorShapes, CodexBodyReadsPastOldLimit, LargeRequestEndpoints, RequestTailAfterOldLimit | Guard body reader and the corresponding protocol batches. The functions here consume already decoded slices. |
| KeysEndpointWhoMayIssue | `native_administration`, `children_and_delegation` check host, browser marks, delegated scope, administration, masked listing, stale revisions and revocation. |
| IssuedKeyExpiresOnEveryRoute, IssuedKeysSpendTheirIssuersLimit | `children_and_delegation`, `limit_envelopes_and_issuer` and `budget::issuer_rejection_rolls_back_child_and_cost_holds_settle_atomically`. Guard binding enforces expiry on every route. |
| OIDCTokenTradedForKey, MatchEachCheck | `signature_and_key_contract`, `verified_exchange_uses_current_rule_and_parent`, `exchange_scopes_and_expiry` and `exchange_fails_closed_before_upload` cover the signature, grant, parent, replay, throttling and listener rejection order. |
| KeysCachedAndKept, UnreadKeysLetNothingIn | `refresh_and_rotation`, `cancelled_fetch_and_capacity`, `documents_are_bounded_and_bound_to_issuer`, `deadline_and_redirect_scheme` and `address_policy` use a loopback issuer or synthetic responses. |
| Shared refresh lifetime (`oidc/verify.go`) | `cancelled_key_read_serves_a_later_request` and `fresh_key_is_available_while_another_key_loads` use a loopback issuer. `last_waiter_leaving_preserves_the_document_deadline` and `dropping_the_listener_stops_its_unattended_fetch` use a paused clock and observe when the pending read ends. |
| AddRefuses | `storage_and_parent_changes`, `validate_and_repair_without_losing_other_entries`, `concurrent_edits_and_failed_backup` and `missing_policy_and_unverified_claims` check persistence, eligibility, GitHub scope, missing claims and unusable rules. |
| KeyPageTellsAKeyItsOwn, KeyPageRefusesWithoutItsKey, KeyPageOpensWithoutAKey | `private_totals_and_static_shell` checks independent periods, top eight, filtering, URL-key refusal and the public shell. Only exact GET or HEAD `/me` bypasses key validation in the guard. `tests/guards/keypage.test.ts` checks the curl formatter against 0.1.20 for empty text, Unicode, apostrophes and backslashes. A backslash before an apostrophe, another backslash or the closing quote goes outside single quotes for fish compatibility. The shell round trip was verified in sh. Fish was unavailable. |
| OllamaModelRoutes, OllamaRoutesHoldAKey, OllamaRoutesGuarded | `discovery_and_load`, `bare_names_are_scoped` exercise version, tags, show, load and denial before forwarding. Registration and the LAN guard still own peer checks. |
| OllamaChatStreams | `request_mapping`, `explicit_call_ids_win_over_names`, `fragmented_stream`, `contiguous_data_and_tool_cap` check image parts, tool history, fragmented UTF-8, deltas, accumulated calls, timing and the final usage row. |
| OllamaChatWhole, OllamaGenerate | `generated_text_and_whole`, `replay_conversion`, `replay_replies` compare request JSON and response records, including suppressed thinking and structured arguments. |
| OllamaChatErrors | `request_mapping`, `errors_are_terminal`, `unfinished_tools_have_a_shared_byte_limit` check rejection, status, retry metadata, a single redacted error and cumulative limits on tool fragments. |
| OllamaClientChats | `replay_conversion` covers the Chat boundary. `ollama_live` exercises both endpoints through a listener, reads the first NDJSON line before the end, then checks normal completion and cancellation at the upstream. `ollama_shares_one_chat_reservation_and_guard` verifies zero calls on load, one upstream request, one settlement, one ledger row, caller identity and identical 404s. |
| GatewayKeyAccountsHoldCodexOwnModel, GatewayKeyAccountsHoldCodexCompact, GatewayKeyCompactOnCodexAPIKey, GatewayKeyModelsHoldCodexOwnModel | 3c and 5d-5 own Codex account selection and compaction. No transport selection runs here. |
| QuotasLastServedAt, KeyLimitsOnAndOff | `only_successful_answers_stamp_live_kept_refresh_and_raw_cards` checks service times. `held_reports_mark_both_visible_ties_without_borrowing_a_hidden_key_time` checks visibility and ties. The budget plugin still needs its own enable and disable test. |
| HubMCPHeldToKeyLimit, ImageMCPHeldToKeyLimit, MCPCallCountsInNoKeyLimit | The MCP batch must run its own admission and settlement. |

`own/wire/conversation.rs` passes the decoded body to `ollama::prepare`. The adapter delegates to `chat::forward` and polls the Chat body directly. `Gateway.endpoint` carries the original constant path for the main loop. The current `run/record.rs` still needs to copy that path into `Record.endpoint` (`ep`) and append the upstream path on a protocol switch. The agent and caller key are already recorded. Forward only `Forward.body` to the existing Chat handler with the same authenticated caller and generation. Apply ordinary disabled checks, admission and settlement once. Use `Writer::whole` for one completion or `push` followed by `finish` at clean EOF. Use `Writer::failure` with the sanitized Chat message and retry headers. For restricted callers collapse missing and unauthorized models to the same 404. Forward nonempty requests even when discovery has no match. Discard a writer on transport interruption. No request or reply state survives the call. Individual SSE records and buffered replies are bounded by the protocol limit, with at most 4,096 tool entries. Only validated retry and reset headers pass through. Restricted callers receive `chat request failed` for in-band Chat errors, both streamed and whole. Unrestricted callers receive the Chat message.

Use a single listener-scoped OIDC replay cache across generations. Key entries by the digest of issuer and token ID. Remove expired entries after 60 seconds of clock skew. A full table (16,384 entries) or unreadable key store returns 503 without debiting the shared login throttle. Missing and empty `jti` bypass replay checks as in 0.1.17. `Workers::prune` calls `KeyStore::prune` at startup and every ten minutes and joins the last write at shutdown. The static page contains no credentials. It restores the tab's `sessionStorage` entry and requires an unchecked-by-default switch to include the key in setup examples. Forget clears both.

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
