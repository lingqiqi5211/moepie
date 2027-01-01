# Usage test crosswalk

The reference is `53919f2f82` (0.1.17). The first table of Go tests includes every `Test…` function under `internal/usage`, including `TestMain`. `pair_bench_test.go` contains benchmarks only. The other tables track the adjacent API, CLI, and gateway assertions relevant to the ledger. They do not inventory unrelated protocol or routing tests.

Each Rust test name below identifies the part of a Go assertion exercised at the storage boundary. A later owner in the same row means that part is still pending. In particular, a test that supplies a record to the ledger cannot establish which fields a gateway will extract, or who can read them. See [Usage and ledger](05-usage-and-ledger.md) for the commit boundary, export recovery and query rules.

## Rust tests

The files are under `tests/unit-rust/tests/` unless the table gives another path. Each short name below refers to a specific test, including the SQLite cases that have no Go equivalent.

| Name | File | Test |
| --- | --- | --- |
| Cached prompts | `run/counts.rs` | `cached_chat_handoff_charges_two_calls_and_preserves_the_prompt` and `native_cache_counts_keep_hourly_writes_and_reasoning_inside_their_totals` reopen SQLite after streamed and buffered replies. They check uncached input, reads, all writes, the hourly subset and the price of each call, including a paid rejection. |
| Gateway tariff | `tests/conformance/tests/baseline/ledger.rs` | `cached_prompt_charges_match_the_reference` queries both CLIs with the same four upstream replies and price tiers. The 185,670-token Chat prompt stays below the 200,000-token tier. |
| Defaults | `usage_record.rs` | `legacy_required_fields_and_distinct_zero_values` |
| Fields | `usage_record.rs` | `record_keeps_every_legacy_field_without_body_or_management_ids` |
| Wide | `usage_record.rs` | `wide_legacy_counts_and_original_zone_survive_reopening` |
| End | `usage_record.rs` | `finish_freezes_elapsed_and_excludes_bursts` |
| Reason | `usage_record.rs` | `reasoning_speed_requires_a_visible_answer_or_paced_reasoning` |
| Cursor | `usage_query.rs` | `cursor_is_stable_across_ties_and_backdated_inserts` |
| Filter | `usage_query.rs` | `all_exact_filters_intersect_and_detail_alone_loads_attempts` |
| Totals | `usage_query.rs` | `totals_keep_attempt_traffic_credits_and_priced_zero_separate` |
| Exclusions | `usage_query.rs` | `rejected_calls_and_auxiliary_rows_are_listed_but_never_counted` |
| Scope | `usage_query.rs` | `provider_scopes_do_not_merge_accounts_models_or_upstream_keys` |
| Cache | `usage_query.rs` | `unknown_cache_excludes_only_uncounted_prompts` |
| Speed | `usage_query.rs` | `successful_streams_sum_windows_instead_of_averaging_rates` |
| Groups | `usage_query.rs` | `group_pages_preserve_nulls_all_dimensions_and_session_owners` |
| Days | `usage_query.rs` | `viewer_days_include_both_dates_and_clip_the_first_and_last_buckets` |
| DST | `usage_query.rs` | `daylight_saving_days_have_23_or_25_distinct_hours` |
| Models | `usage_models.rs` | `model_summary_splits_router_picks_and_historical_places_only` |
| Upgrade | `usage_storage.rs` | `wal_migrates_v1_without_renumbering_or_reexporting` |
| Corrupt | `usage_storage.rs` | `refuses_damaged_foreign_empty_and_newer_databases` |
| Tail | `usage_storage.rs` | `resumes_exact_bytes_after_a_torn_line_or_deleted_export` |
| Prefix | `usage_storage.rs` | `a_legacy_prefix_is_never_imported_or_overwritten` |
| Export | `usage_storage.rs` | `export_io_failure_is_visible_and_retry_does_not_duplicate_the_call` |
| Rollback | `usage_storage.rs` | `failed_transaction_stops_the_writer_and_rolls_back_both_tables` |
| Queue | `usage_storage.rs` | `a_locked_database_never_blocks_enqueue_or_changes_timing` |
| Handles | `usage_storage.rs` | `helper_program` |
| Parallel | `usage_storage.rs` | `two_processes_and_local_threads_share_a_consistent_wal` |
| Committed | `usage_storage.rs` | `killing_after_commit_before_export_resumes_once` |
| Interrupted | `usage_storage.rs` | `killing_a_process_mid_transaction_preserves_only_committed_calls` |
| Full | `tests/unit-rust/src/private/usage.rs` | `sqlite_full_rolls_back_the_whole_batch_on_disk` |
| Clean close | `usage_edges.rs` | `clean_close_hint_is_consumed_and_crash_fallback_rechecks_pairs` |
| Refresh | `usage_cache.rs` | `repeated_summary_only_visits_new_ids_even_for_backdated_peer_writes` |
| Contention | `usage_storage.rs` | `busy_retries_the_pending_batch_and_recovers_without_reopening` |
| Short | `usage_edges.rs` | `short_decode_needs_at_least_one_hundred_ms_even_at_low_speed` |
| Burst | `usage_edges.rs` | `answer_burst_excludes_only_more_than_twenty_times_the_reasoning_rate` |
| Midnight | `usage_edges.rs` | `day_points_cross_spring_and_autumn_at_local_midnight` |
| Page damage | `usage_edges.rs` | `quick_check_rejects_a_damaged_index_page_with_an_intact_schema` |
| Loop | `usage_edges.rs` | `reply_loop_label_requires_failure` |
| Legacy tail | `usage_recovery.rs` | `unfinished_legacy_line_is_preserved_before_the_first_append` |
| Missing | `usage_recovery.rs` | `deleted_prefixed_export_rebuilds_only_the_sqlite_rows` |
| Longer | `usage_recovery.rs` | `external_append_preserves_extra_bytes_and_still_exports_pending_rows_once` |
| Unavailable | `usage_recovery.rs` | `unavailable_export_at_creation_recovers_even_while_idle` |
| Sharing violation | `usage_recovery.rs` | `exclusively_open_export_does_not_block_the_ledger` (Windows) |
| Restore | `usage_recovery.rs` | `restoring_an_older_database_keeps_the_newer_export_in_place` |
| Holiday calendar | `tests/unit-rust/src/private/pricing.rs` | `china_holidays_cover_this_year_and_use_valid_dates` |
| Merge | `usage_billing.rs` | `merged_providers_share_display_filters_and_groups_but_keep_their_own_rates` |
| Invalid prices | `usage_billing.rs` | `nonfinite_quotes_are_unknown_in_detail_totals_csv_and_reservation_fallbacks` |
| Rounding | `budget_limits.rs` | `rounded_limits_agree_on_read_and_edit_and_tiny_edits_cannot_remove_a_cap` |
| Fixed cycles | `budget_limits.rs` | `ten_days_and_five_hours_keep_the_same_instants_across_three_zones_and_dst` |
| Cancellation | `budget.rs` | `abandoned_holds_retry_on_status_and_reserve_even_if_admission_rolls_back` |
| Late completion | `budget.rs` | `late_settlement_and_release_leave_the_next_windows_hold_intact` |
| Credits | `budget.rs` | `negative_amounts_remain_in_history_without_refunding_or_blocking_a_budget` |
| Provider policy | `budget.rs` | `providers_reject_token_caps_and_manual_anchors_before_admission` |
| Peak | `pricing.rs` | `weekday_peaks_observe_split_hours_weekends_and_chinese_holidays` |
| Tier | `pricing.rs` | `whole_prompt_tier_and_hourly_write_split_apply_after_scaling` |
| Fallback | `pricing.rs` | `own_then_recorded_then_served_then_effort_family` |
| Billing | `usage_billing.rs` | `every_read_prices_history_at_the_calls_hour_without_rewriting_records` |
| Clear | `usage_billing.rs` | `clears_are_inclusive_durable_and_only_change_the_view` |
| Validation | `usage_ingest.rs` | `report_validates_in_field_order_before_any_write` |
| Replay | `usage_ingest.rs` | `report_keeps_speed_cost_unicode_and_accepted_positions_after_replay` |
| Backfill | `usage_ingest.rs` | `report_backfills_five_thousand_on_their_original_days_and_rolls_back_on_error` |
| Concurrent reports | `usage_ingest.rs` | `simultaneous_posts_and_gateway_calls_keep_only_one_of_each_reported_id` |
| CSV | `usage_csv.rs` | `csv_matches_the_header_offsets_empty_cells_and_go_quoting` |
| Streaming | `usage_csv.rs` | `csv_stops_at_the_first_write_failure_before_visiting_bad_rows` |
| Swap | `usage_csv.rs` | `swap_compares_wire_names_listed_ids_versions_and_deployments` |
| Boundary | `budget_limits.rs` | `local_midnight_monday_month_end_and_fixed_cycles_have_distinct_boundaries` |
| Policy | `budget_limits.rs` | `edits_preserve_cycles_reject_duplicate_windows_and_reset_one_or_all` |
| Estimate | `budget_limits.rs` | `reservation_prices_use_reachable_ids_then_highest_served_then_thirty` |
| Windows | `budget.rs` | `coincident_windows_share_holds_and_report_the_last_exhausted_reset` |
| Spend | `budget.rs` | `spend_uses_uncleared_raw_calls_original_prices_and_only_new_ids` |
| Settlement | `budget.rs` | `issuer_rejection_rolls_back_child_and_cost_holds_settle_atomically` |
| Key burst | `budget.rs` | `key_bursts_stop_at_the_held_amount_for_bare_and_qualified_names` |
| Provider burst | `budget.rs` | `parallel_provider_attempts_use_mean_cost_and_never_leak_reservations` |
| Refusal | `budget.rs` | `unreadable_policy_or_database_never_falls_back_to_unlimited` |
| Owner | `budget.rs` | `helper_program` |
| Processes | `budget.rs` | `two_processes_reserve_then_settle_once_and_recover_after_restart` |
| Drain | `usage_shutdown.rs` | `drop_retries_all_batches_when_another_connection_releases_after_two_seconds` |
| Deadline | `usage_shutdown.rs` | `close_limits_retries_and_counts_the_pending_batch_and_queue_only` |
| Reprice | `usage_cache.rs` | `price_snapshot_alone_invalidates_cached_totals` |
| Partial | `usage_cache.rs` | `partial_first_page_never_satisfies_a_larger_group_query` |
| Zone | `usage_cache.rs` | `identical_range_and_unit_use_each_viewers_midnight` |
| Anchor | `usage_recovery.rs` | `idle_export_reanchors_extra_bytes_before_any_new_call` |
| Edited line | `usage_recovery.rs` | `equal_length_last_line_edit_becomes_part_of_the_opaque_prefix` |
| Checkpoint | `usage_recovery.rs` | `complete_line_before_a_stale_checkpoint_and_user_append_is_not_replayed` |

`usage.Append` in 0.1.17 ignored log write errors and tried again on subsequent calls. SQLite retains the pending batch across temporary write errors. Export failure is visible independently and a repaired destination catches up from committed rows. An incomplete legacy line gets a newline so the next record remains readable. Neither the old log prefix nor user additions are imported by this recovery step. A deleted file can be rebuilt only from records already in SQLite. Opening a database with damaged pages still returns an error.

## Other owners and retired mechanisms

| Name | Work beyond the T1-5 ledger |
| --- | --- |
| Protocol | T1-1 and T1-2 (batches 1–3) extract stream events, vendor counters and protocol-specific evidence. Batch 7 passes the results to core. |
| Catalog | T1-3 (4a/4b, F7) supplies identity, current names, aliases, endpoint mappings and vendor equivalence. Batch 7 applies them to the legacy read model. |
| Routing | T1-4 (5) owns live speed selection, purpose, fallback, attempts, affinity and route history. |
| Service | T1-6 (7) integrates event collection, authorization, observer lifecycle and legacy HTTP handlers. D6 covers usage GET and POST. D7 covers keys and self-service. D10 covers the guards. |
| 8 | T1-7 (L3) imports prior history from the snapshot. 6a preserves a pre-existing file prefix and never counts it by itself. |
| CLI | T1-8 (9, C12) parses command arguments and prints the reports. |
| Allowances | [Quota tests](quotas-coverage.md) cover account windows, estimates and resets. T3-3 owns their display. |
| View | G3 uses the T1-6 legacy read model, the management endpoints and T3-3 usage view for display, search, choices, rankings, weekly grouping and heatmaps. The library provides exact filters and daily and hourly points. |
| Sessions | J15 and C12 put permission-gated local history in T4-6. This includes Claude and Codex files, multiple homes, Agy, native identities, gateway pairing, direct calls and history-derived effort. Display uses G3. No local client logs are scanned here. |
| Client mapping | `client_agents` applies a setting to historical identities. Its test uses gateway calls and native-session precedence. I1 (T4-1 and T4-2) covers agent configuration, J15 (T4-6) covers the history and G3 covers the display. The checklist does not name a separate task for this mapper. |
| MCP | D8, J6 and J10–J13 cover tool traffic in T4-3 through T4-5 and T4-7. The 6a model ledger accepts already classified metadata. |
| File cache retired | The old file reader, fingerprints, saved indexes, log change detection, warm-up and memory mapping served a mutable JSONL database. SQLite now owns persistence and indexes. E6 keeps the readable file export. |
| Pack retired | Go row packing, string interning, paired chunks, pooling, cached pages, allocation budgets and their eviction rules have no equivalent here. Independent SQL reads return owned values. |

The numbered references above use the feature checklist. N5 retires private GUI routes and N7 retires anonymous usage telemetry. Neither is a reason to add a reader, uploader or hidden reporting setting.

## `internal/access` and `internal/budget`

The service supplies the access-policy store, the caller and issuer identities, the request clock and the normalized model. An unavailable policy or database refuses admission. SQLite tests use temporary on-disk ledgers. Processes also kills a holder, verifies recovery and reopens after two separate processes settle.

| Go file | Function | What the reference checks | Rust evidence or disposition |
| --- | --- | --- | --- |
| `access/limit_test.go` | `TestLimitWindow` | Local day, Monday and first of month. | Boundary |
| `access/limit_test.go` | `TestLimitValid` | Empty caps, default day, validation, normalization and precision. | Policy, Rounding |
| `access/limit_test.go` | `TestLimitDaysCycle` | Elapsed days across DST, clock rollback and missing anchor. | Boundary, Fixed cycles |
| `access/limit_test.go` | `TestLimitCalendarReset` | A reset advances the current start only. | Policy, Windows |
| `access/limit_test.go` | `TestLimitSetAndReset` | Preserve the anchor on cap edits, replace it on cycle changes and reset. | Policy. Service owns legacy key files, renames, reloads and missing-key errors. |
| `access/limit_test.go` | `TestLimitHoursCycle` | Elapsed hours, bounded lengths and clearing irrelevant fields. | Boundary, Fixed cycles, Policy. CLI and Service supply wording. |
| `access/limit_test.go` | `TestLimitHoursSetAndReset` | Switch from days to hours, change length and reset. | Policy, Boundary. Service persists the policy. |
| `access/limit_test.go` | `TestSeveralLimits` | Preserve order, reject duplicates and excess entries, edit and reset individual caps. | Policy, Windows. Service maps the legacy first limit and additional limits. |
| `budget/main_test.go` | `TestMain` | Isolated homes and configuration. | Harness |
| `budget/budget_test.go` | `TestCostLimitCountsTheRateWindow` | A call counts at the price in effect when it ran. | Spend, Billing. Catalog supplies the local window. |
| `budget/hold_price_test.go` | `TestReserveHoldsCostOfBareModel` | A large call blocks the second. Seven small calls may overlap before the eighth is held. | Key burst |
| `budget/hold_price_test.go` | `TestReserveBareModelBurstStopsAtTheCap` | 32 concurrent requests admit one large or seven small requests. Release all holds. | Key burst |
| `budget/hold_price_test.go` | `TestHoldPriceOfEveryName` | Qualified, bare, effort, group, stand-in and unknown names. | Estimate for candidate rates. Routing resolves names and membership. |
| `budget/hold_price_test.go` | `TestHoldPriceWithNothingPriced` | Reserve at USD 30 per million with no priced destinations. | Estimate, Owner |
| `budget/hold_price_test.go` | `TestHoldPriceAtTheTier` | Raise the input rate only above the prompt threshold. | Estimate |
| `budget/hold_price_test.go` | `TestBareModelHoldSettlesAtTheCallsCost` | Replace the initial estimate with real spend and enforce the resulting balance. | Key burst, Settlement |

## `internal/catalog` arithmetic

| Go file | Function | What the reference checks | Rust evidence or disposition |
| --- | --- | --- | --- |
| `peak_test.go` | `TestPeakHours` | Two daily ranges, weekends, zones and Chinese holidays. | Peak, Tier. The ledger requires a call time. |
| `peak_test.go` | `TestPriceIn` | Double all rates once at peak and leave fixed prices unchanged. | Peak, Tier. Applying a rate never mutates the price snapshot. |
| `peak_test.go` | `TestCNHolidaysCoverThisYear` | Validate the current year's published holidays. | Holiday calendar, Peak. Includes the 2027 notice published after the reference table. |
| `price_tiers_test.go` | `TestPriceTiers` | Include cache in the strict threshold, multiply all components and infer Claude writes. | Tier, Estimate. Catalog parses and normalizes input data. |
| `price_tiers_test.go` | `TestCostSplit` | Clamp hourly writes and use the stated or inferred hourly rate. | Tier |
| `price_tiers_test.go` | `TestPriceJSON` | Read legacy and partial price objects and round-trip full prices. | Catalog owns the data format and defaulting. |
| `pricememo_test.go` | `TestPricedOnceALoad` | Cache hits and misses within one catalog load. Replace results on reload. | Catalog owns lookup memoization. Reprice checks snapshot replacement at the ledger. |

## `internal/usage`

389 tests and one test harness. The file-based optimizations below are recorded to make the change of storage explicit.

| Go file | Function | What the reference checks | Rust evidence or disposition |
| --- | --- | --- | --- |
| `accounts_test.go` | `TestSummaryByAccount` | Scopes labels to providers, recovers old host labels, separates missing labels, ranks by tokens and prices the selected month. | Scope, Groups, Days, Billing. View owns ranking. |
| `accounts_test.go` | `TestLedgerByAccount` | Email may span providers. Intersect with provider, match case-insensitive text, export the account after the key name. | Filter, Scope, CSV. View owns search. |
| `accounts_test.go` | `TestRequestPageByAccount` | Repeating the account filter returns both historical rows. Other choices stay visible and missing labels appear only in summary. | Groups, Filter. Choice lists in View. |
| `agy_match_test.go` | `TestAgyStepThroughMagpieCountedOnce` | Count the gateway copy of an Agy step once and keep an unrelated direct step. | Sessions |
| `agy_match_test.go` | `TestAgyStepThroughTheAppsGatewayCountedOnce` | Recognize an Agy step sent via the app gateway. | Sessions |
| `agy_match_test.go` | `TestAntigravityAppCallThroughMagpieCountedOnce` | Distinguish a gateway app call from a call straight to Google. | Sessions |
| `agy_served_test.go` | `TestAgyLogRecordServedModel` | Preserve requested variant vs served family and detect a different reply model on native rows. | Sessions, Catalog |
| `agy_served_test.go` | `TestDirectAntigravityCallsPricedAsTheSubscription` | Use subscription pricing only for direct Antigravity agents. | Sessions and Catalog identify direct Antigravity traffic. Fallback applies a supplied subscription rate. |
| `agy_step_window_test.go` | `TestAgyStepWindowIsTheMatchers` | Use the same longest step duration in the reader and matcher. | Sessions |
| `archive_row_test.go` | `TestRowKeepsArchive` | All 80 archive pointers and input counts survive packing. | Fields, Filter for the reference. Pack retired. |
| `block_price_test.go` | `TestPricedBlocksSharedWhileHeld` | Share priced blocks only while held and keep different pricers apart. | Reprice, Billing. Pack retired. |
| `block_price_test.go` | `TestPricedBlocksGoWithTheScratch` | Releasing scratch evicts the priced block without invalidating a held reader. | Pack retired |
| `block_price_test.go` | `TestMatchScratchGoesPricedBlocksStay` | Release idle pairing scratch independently of live priced blocks. | Pack retired |
| `cache_bounds_test.go` | `TestUsageSameSizeAndMtimeRewrite` | Detect a same-length edit even when mtime is restored. | File cache retired |
| `cache_bounds_test.go` | `TestUsageSameTickRewriteIsNotCached` | A same-clock-tick replacement never reuses unsettled history, even over budget. | File cache retired |
| `cache_bounds_test.go` | `TestUsageRewriteBeforeFingerprintIsNotCached` | A rewrite between stat and fingerprint invalidates the next read. | File cache retired |
| `cache_bounds_test.go` | `TestUsageOverBudgetHistoryIsReadOnce` | Over-budget history matches a cold summary and gets read only once per build. | File cache retired |
| `cache_bounds_test.go` | `TestUsageSessionChunksStayInBudget` | Session chunks fit the request cache byte limit. | Pack retired |
| `cache_bounds_test.go` | `TestUsageLargeSummaryIsCompleteAndKeptTrimmed` | The full summary includes all sessions. Only a trimmed copy is retained. | Groups for paged totals. Pack retired. |
| `cache_bounds_test.go` | `TestUsageOverBudgetPageIsCached` | Keep the requested page even when history exceeds the cache budget. | Pack retired |
| `cache_bounds_test.go` | `TestUsagePageAskedTwiceIsWorkedOutOnce` | Two identical requests build one page equal to the ledger reference. | Pack retired |
| `cache_bounds_test.go` | `TestUsageLedgerReadsTheIndexNotTheFile` | Indexed gateway records equal the file reader even with an incomplete last line. | File cache retired. Tail for export recovery, import in 8. |
| `cache_bounds_test.go` | `TestRequestChunksTrimmedWhenIdle` | Idle request chunks shrink from three to the recent subset. | Pack retired |
| `cache_bounds_test.go` | `TestRequestChunksForgottenLongIdle` | Long idle eventually drops all request chunks. | Pack retired |
| `cache_fields_test.go` | `TestRecordAlwaysCarriesCacheTokens` | Both zero cache counters and populated counters are present on disk. | Defaults, Fields |
| `cache_unknown_test.go` | `TestCacheUnknownKeptInTheLedger` | Respect explicit unknown, counted misses, pre-flag Kiro IDs and Kiro rows with actual counts. | Cache |
| `cache_unknown_test.go` | `TestHitRateLeavesUncountedOut` | Leave uncounted prompts out of mixed hit rates and return no rate for all unknown. | Cache |
| `caller_provider_test.go` | `TestProviderAndCallerIdentitiesRemainIndependent` | Separate caller and provider key totals, intersect route and caller, preserve explicit identity names and CSV order. | Scope, Filter, Fields, CSV. |
| `caller_provider_test.go` | `TestPackedRequestPageCallerAndRouteIdentity` | Switching filters on 80 rows keeps route and key fields and both caller choices. | Scope, Filter. Choice lists in View. Pack retired. |
| `caller_provider_test.go` | `TestCallerPageKeepsUnattributedSessionsSeparate` | Report caller keys separately from unattributed native calls. | Groups for missing attribution. Sessions for merging. |
| `caller_provider_test.go` | `TestCallerKeySplitAndNone` | Caller and missing-caller filters partition rows, including native sessions. | Filter, Groups for exact dimensions. Sessions for native rows. |
| `claude_code_price_test.go` | `TestClaudeCodeSessionCallsAtAnthropicsPrice` | Price three native Claude Code rows at Anthropic rates. | Sessions and Catalog supply the native identities and rates. Tier computes the supplied tariff. |
| `cleared_test.go` | `TestClearedUsageLeavesThePages` | Cleared models and aliases disappear from usage pages. | Clear, Spend. View builds the heatmap from visible day points. |
| `client_agents_test.go` | `TestClientCountedAsAgent` | Changing a client mapping regroups old calls across pages, routing and sessions, retaining the original name. Removing it reverses the change. | Client mapping |
| `clock_test.go` | `TestPeriodsReadTheClock` | Today, page, ledger and series all follow the test clock. | Days, Speed with explicit instants. Service supplies the clock. |
| `clock_test.go` | `TestAnswerReadsTheClockOnce` | Each answer samples the clock once, even when checking session history. | Days takes a supplied instant. Service and Sessions own sampling. |
| `codex_actors_test.go` | `TestCodexActorsTakeFourBytesARow` | Codex actors round trip in a small shared table and survive cloning. | Sessions. Pack retired. |
| `codex_cache_write_test.go` | `TestCodexCacheWriteMatchesGatewayCall` | Deduplicate a Codex cache write seen by the gateway and native reader, including page breakdowns. | Sessions |
| `codex_cache_write_test.go` | `TestCodexCacheWriteNotInInput` | Native cache writes remain separate from input and cache reads. | Sessions |
| `codex_compaction_test.go` | `TestCodexCompactionLedgerCorrelationAndDuplicateMerge` | Correlate and merge duplicate compaction events in either order without changing counts or costs. | Sessions owns pairing and duplicate merging. Billing prices the resulting calls. |
| `codex_compaction_test.go` | `TestCodexRequestPageDoesNotMutateSharedCompactionChunks` | Resolving compaction for one page never changes shared chunks for another. | Sessions. Pack retired. |
| `codex_compaction_test.go` | `TestCodexLateCompactionMarkerInvalidatesRequestAndEffortCaches` | Late compaction markers refresh page, effort and direct usage. | Sessions |
| `codex_compaction_test.go` | `TestCodexCallWithoutResponseIDHasNoCompactionState` | Calls without response IDs have no compaction field. An explicit false remains meaningful. | Defaults, Fields for wire states. Sessions for inference. |
| `codex_effort_rows_test.go` | `TestCodexEffortRowsAreTheWholeLedgers` | Effort rows and model totals match the whole ledger for each period. | Sessions |
| `codex_effort_rows_test.go` | `TestCodexModelEffortLetsUnrelatedCallsGo` | Effort queries avoid building unrelated rows. | Sessions |
| `codex_effort_shared_test.go` | `TestCodexModelEffortConcurrentAsksBuildOnce` | Concurrent Codex model effort queries share a build and return the same input. | Sessions. Pack retired. |
| `codex_effort_shared_test.go` | `TestCodexModelEffortAnswersLastWhileBuilding` | Serve the previous effort answer while rebuilding it. | Sessions. Pack retired. |
| `codex_effort_shared_test.go` | `TestCodexModelEffortHeldForAMinute` | Reuse effort for a minute despite rollout changes. | Sessions. Pack retired. |
| `codex_effort_shared_test.go` | `TestCodexModelEffortKeptWithoutLogAndAcrossAWrite` | Reuse without a gateway log and invalidate correctly across an append during a build. | Sessions. File cache retired. |
| `codex_effort_shared_test.go` | `TestCodexModelEffortIsTheWholeLedgers` | Effort answers match the ledger even with other agents present. | Sessions |
| `codex_effort_shared_test.go` | `TestCodexModelEffortAsksShareTheKeptAnswer` | Callers share the immutable retained effort result. | Sessions. Pack retired. |
| `codex_fold_ids_test.go` | `TestFoldReadsAChunksIDsOnce` | Read only new chunk IDs once when folding copies. | Sessions. Pack retired. |
| `codex_identity_hash_test.go` | `TestCodexIdentitiesHashed` | Identity hash survives large unrelated histories and distinguishes changed parentage and empty identity. | Sessions |
| `codex_identity_test.go` | `TestCodexLedgerResponseIdentityAndOwnConsumption` | Match by response ID and preserve the actor's own model, effort and consumption. | Sessions |
| `codex_identity_test.go` | `TestCodexRequestPageFoldsCopiesBeforeResponseMatching` | Fold copied native events before response matching to prevent double counting. | Sessions |
| `codex_identity_test.go` | `TestCodexExactResponsePairPreemptsLegacyMatchInLedgerAndDirect` | Prefer the exact response pair over the older heuristic in ledger and Direct. | Sessions |
| `codex_identity_test.go` | `TestCodexQueryPageExactResponsePairPreemptsLegacyMatch` | Apply the same exact-pair preference in request rows and totals. | Sessions |
| `codex_identity_test.go` | `TestCodexRejectedGatewayDoesNotPairWithNativeCall` | A rejected gateway call must not consume a native match. | Sessions. Exclusions checks rejected gateway rows alone. |
| `codex_identity_test.go` | `TestCodexKnownSubagentWithUnknownRootKeepsOwnConsumption` | Preserve an orphan subagent's own consumption without inventing a root. | Sessions |
| `codex_identity_test.go` | `TestCodexQueryPageRefreshesIdentityAndSharesJSONFields` | Refresh identity on the request page and retain shared JSON fields. | Sessions |
| `codex_identity_test.go` | `TestLogRecordResponseIDRemainsCodexOnly` | Native response ID and session role appear only for Codex. | Sessions |
| `codex_identity_test.go` | `TestCodexIdentityFixturePath` | Read the fixture path, thread, response ID, model and effort. | Sessions |
| `codex_identity_test.go` | `TestCodexActorSurvivesPackedRequestChunk` | Keep Codex role, main thread and subagent across packing. | Sessions. Pack retired. |
| `codex_identity_test.go` | `TestCodexModelEffortReadsLedgerOnlyWhenCallsChange` | Rebuild per-thread effort only when calls change. | Sessions |
| `codex_identity_test.go` | `TestCodexNewThreadKeepsReadChunks` | Adding a new thread keeps previously read chunks and opens just the new rollout. | Sessions. Pack retired. |
| `codex_pairs_ids_test.go` | `TestPairsReadOnlyChunksTheGatewayNamed` | Pairing opens only chunks named by the gateway. | Sessions. Pack retired. |
| `codex_pairs_ids_test.go` | `TestPairsAllocateNoPickAnID` | Pairing matches all IDs within the per-ID allocation limit. | Sessions. Pack retired. |
| `codex_review_free_test.go` | `TestAutoReviewFreeOnChatGPT` | Treat ChatGPT auto-review as free while keeping other providers and models priced correctly. | Catalog supplies the ChatGPT-only free rate. Fallback and Billing retain zero. Sessions owns native reviews. |
| `codex_used_test.go` | `TestCodexUsed` | Return the ordered Codex models used and narrow by key. | Service and Sessions. Filter covers key selection only. |
| `cold_split_test.go` | `TestFirstBuildPairsSpans` | Partition a cold build into spans without changing page, heatmap or effort results. | Sessions. Pack retired. |
| `cold_split_test.go` | `TestFirstBuildPairsOnceForPageAndEffort` | First page and effort builds share pairing work. | Sessions. Pack retired. |
| `computer_keep_test.go` | `TestUnreadComputerKeptAside` | Keep an unreadable computer identity aside and obtain a nonempty replacement. | Service and migration 8. Fields keeps the computer ID. |
| `cut_advance_test.go` | `TestHeatmapDaysAdvanceACut` | Advance settled heatmap cut at midnight and keep repeated answers identical. | View. File cache retired. |
| `cut_advance_test.go` | `TestPageCellsAdvanceACut` | Advancing the page cut preserves warm and cold answers and seven rows. | Pack retired |
| `cut_advance_test.go` | `TestCodexEffortAdvancesACut` | Carry all seven effort rows and prices across a cut. | Sessions. Pack retired. |
| `derived_idle_test.go` | `TestDerivedLetGoWhenIdle` | Drop idle derived heat and file state and rebuild it on demand. | Pack retired |
| `derived_idle_test.go` | `TestIdleCodexEffortLetGoAndBuiltAgain` | Discard idle effort results and rebuild consistently. | Sessions. Pack retired. |
| `direct_test.go` | `TestDirectCountsOnlySessionFileCalls` | Direct includes only unmatched session-file calls, with agent and model totals. | Sessions |
| `effort_disk_test.go` | `TestCodexEffortDiskKeepsPeriodsAcrossRestart` | Reuse effort periods after restarting. | Sessions. File cache retired. |
| `effort_disk_test.go` | `TestCodexEffortDiskInvalidatesInputsAndDay` | Changes to inputs and local day invalidate saved effort. | Sessions. File cache retired. |
| `effort_disk_test.go` | `TestCodexEffortDiskBadFilesRebuild` | Rebuild effort from source when cached files are corrupt. | Sessions. File cache retired. Opening a corrupt SQLite ledger returns an error. |
| `effort_disk_test.go` | `TestCodexEffortDiskBoundedAndPrivate` | Limit saved periods, evict old entries and keep private modes. | Sessions. File cache retired. Upgrade checks ledger permissions. |
| `effort_split_test.go` | `TestCodexEffortSettledFromDisk` | Reuse settled effort and pair only recent files without changing amounts. | Sessions. Pack retired. |
| `export_index_test.go` | `TestIndexedExportMatchesExhaustiveOracle` | Indexed matching equals exhaustive gateway matching for randomized histories. | Sessions |
| `gateway_fold_test.go` | `TestGatewaySessionsCountedOnAreCountedAfresh` | Incrementally folded gateway sessions match full recalculation after appends. | Sessions. Pack retired. |
| `gateway_sessions_kept_test.go` | `TestGatewayProjectionKeepsNoSpareRoom` | Trim retained gateway session projections to their actual length. | Sessions. Pack retired. |
| `gateway_sessions_shared_test.go` | `TestGatewaySessionsHandOutTheKeptProjection` | Return the retained projection without repeated allocation. | Sessions. Pack retired. |
| `gateway_sessions_test.go` | `TestGatewaySessionsRequiresExplicitIdentityAndKeepsModels` | Require explicit session identity and retain both models and their token counts. | Groups for explicit agent and session. Sessions owns the projection. |
| `gateway_sessions_test.go` | `TestGatewaySessionsCacheRefreshAndOwnership` | Refresh after changes while preserving independent ownership of modified daily points. | Sessions. Pack retired. |
| `gateway_sessions_test.go` | `TestClientRequestPrefixedSessionsCount` | A real client session starting with request- survives summary, routing and lookup. | Sessions and routing 5. No prefix filter in core. |
| `gateway_sessions_test.go` | `TestGatewaySessionsNativeIdentityWins` | A native session takes precedence over the matching gateway projection. | Sessions |
| `gateway_sessions_test.go` | `TestGatewaySessionsCachePricesWindowsAndRewrite` | Windows, price and history rewrites refresh cached gateway sessions. | Billing, Reprice. Sessions owns session materialization. File cache retired. |
| `gateway_sessions_test.go` | `TestGatewayWindowsShareOneProjection` | Concurrent gateway windows share one projection with matching session start times. | Sessions. Pack retired. |
| `glm54_price_test.go` | `TestGLM54UsageRowPriced` | Price GLM 5.4 input, output and cache reads for the resolved provider. | Tier for arithmetic. Catalog owns the GLM fixtures and equivalent names. |
| `growing_rewrite_test.go` | `TestLogGrowingRewriteThenAppend` | A growing replacement followed by append matches a cold read for either writer. | File cache retired |
| `heat_before_test.go` | `TestHeatBeforeKeptBySerial` | Reuse pre-cut heat by serial and open only changed chunks. | Pack retired |
| `heat_pairs_test.go` | `TestHeatmapPairsAsAllDoes` | Pair the heatmap like All, in either build order, without counting duplicates. | Sessions, View |
| `heat_pairs_test.go` | `TestBigBuildsBegunTogetherPairOnce` | Simultaneous large builds pair once. | Pack retired |
| `heatmap_test.go` | `TestHeatmapDays` | Start the heatmap on Monday, exclude rejected and out-of-range calls, sum days. | Days and Exclusions for ledger inputs. Heatmap range in View. |
| `heatmap_test.go` | `TestHeatmapOf` | Count sparse days across three months with expected date and token totals. | Days for daily points. Sparse heatmap in View. |
| `heatmap_test.go` | `TestHeatmapKeptWhileOnlySessionsChange` | Refresh heat after native session changes while keeping unchanged inputs. | Sessions, View. Pack retired. |
| `heatmap_test.go` | `TestHeatmapAfterACallAddsUpOnlyWhatChanged` | Appending a call updates only affected heat and matches a cold build. | View. Pack retired. |
| `heatmap_test.go` | `TestHeatmapAfterACallPairsOnlyTheLastDays` | Re-pair only recent days after an append while matching cold heat. | Sessions. Pack retired. |
| `heatmap_test.go` | `TestHeatmapSettledDaysFromDisk` | Read older days from disk and pair fewer inputs without changing results. | File cache retired |
| `heatmap_test.go` | `TestHeatSettledKeyNamesTheZone` | Cache keys distinguish different zone offsets and share equivalent ones. | File cache retired. Days checks actual zones. |
| `heatmap_test.go` | `TestHeatSettledKeyNamesAProbeChunk` | A probe chunk affects the heat cache key even before it has a serial. | Pack retired |
| `held_log_test.go` | `TestAppendHeldLogFollowsThePath` | Follow a replaced log path, reusing an open file only where platform semantics permit. | File cache retired. Tail checks the current export path. |
| `incremental_log_test.go` | `TestUsageOverviewDoesNotReparseHistory` | Reading today's one call avoids allocations proportional to prior days. | File cache retired. Time index and measured 30-day scan in 6a. |
| `incremental_log_test.go` | `TestUsageViasSkipsOldHistory` | Vias skips old history within its allocation budget. | Routing 5. File cache retired. |
| `incremental_log_test.go` | `TestUsageOverviewRefreshesAfterAppendAndReplacement` | Refresh totals after appends and external replacements. | File cache retired. Cursor sees later commits on a fresh page. |
| `incremental_log_test.go` | `TestLogAppendReusesSealedBlocks` | Appending preserves sealed block pointers and bytes and replaces the tail. | Pack retired |
| `incremental_log_test.go` | `TestLogAppendThenSettleReusesHistory` | Settling an append reuses history and validates the resulting hash. | File cache retired |
| `incremental_log_test.go` | `TestLogPartialLineAndTruncation` | Ignore an incomplete final line until completion and recognize later truncation. | Import in 8. Tail covers interrupted exports only. |
| `incremental_log_test.go` | `TestCachedSummaryRemainsCallerOwned` | Changing a returned series or group leaves the cached answer intact. | Pack retired. Owned Rust values per query. |
| `incremental_log_test.go` | `TestAppendDoesNotWaitForIndexBuild` | Append completes while an index build stalls. | Queue for a blocked real writer. File cache retired. |
| `kept_strings_test.go` | `TestSessionCachesHoldNoDecodedBlocks` | Kept session data releases decoded blocks. | Sessions. Pack retired. |
| `keys_test.go` | `TestKeyUsageKeepsIdentityAndPrices` | Group seven calls under their historical provider keys, keep key identity, assign prices and filter rows. | Scope, Filter, Fields, CSV, Billing. View owns name search. |
| `kimi_code_cost_test.go` | `TestKimiCodeCost` | Resolve the Kimi Code model and price for each call. | Fallback and Billing. Catalog owns Kimi resolution. |
| `ledger_test.go` | `TestLedger` | Order four monthly rows, total failures, preserve requested and served IDs, filter, detect swaps, price, export CSV. | Cursor, Fields, Filter, Totals, Swap, Billing, CSV. View owns search. |
| `ledger_test.go` | `TestSubscriptionListPrice` | Price known subscription models at list rates and leave one unknown unpriced across summaries. | Fallback, Billing. Catalog supplies plan-specific list prices. |
| `ledger_test.go` | `TestLedgerWithSessionLogCalls` | Deduplicate native and gateway rows, preserve errors, providers and models, filter, price and export. | Sessions owns merging. Billing, CSV, Swap for stored rows. |
| `ledger_test.go` | `TestLedgerSeries` | Sum errors, tokens, cache and price by hour and day, fill gaps and begin long weeks on Monday. | Speed, Days, Totals, Billing. View selects weeks. |
| `ledger_test.go` | `TestLedgerSeriesSpeed` | Add TTFT and decode windows of successful samples per model and whole hour. | Speed for provider and hour |
| `ledger_test.go` | `TestLedgerByProvider` | An exact provider filter retains full option lists. Breakdowns rank providers, models and agents by consumption. | Filter, Scope, Groups. Choice lists and ranking in View. |
| `ledger_test.go` | `TestLedgerLogModels` | Native model, request, answer and duration depend on agent. Distinguish aliases and real swaps. | Sessions, Catalog |
| `ledger_test.go` | `TestLedgerUsesTheStatedPrice` | Use the price stated on the record when available. | Tier and Billing for override arithmetic. Catalog resolves the configured price. |
| `ledger_test.go` | `TestLedgerConfiguredPricesAndRefresh` | Refresh configured prices, including provider overrides. | Fallback, Reprice. Catalog reads provider-specific settings. |
| `ledger_test.go` | `TestLedgerJudgesAnAntigravityCallByTheVariantItWentOutUnder` | Judge the Antigravity answer against the variant actually sent after wiring. | `provider_pattern_uses_the_selected_experience_after_local_rename` checks the sent experience against the ledger upstream field. Swap classification against that experience remains for subscription acceptance. |
| `ledger_test.go` | `TestLedgerAntigravityReplyNamingTheFamilyIsNoSwap` | Accept an Antigravity family's own name for its variant and flag unrelated models. | `swap_compares_wire_names_listed_ids_versions_and_deployments` accepts a generic variant-to-family alias and flags unrelated names. The Antigravity-specific family and unrelated-reply cases remain for subscription acceptance. |
| `ledger_test.go` | `TestLedgerPricesARenamedModelAsTheOneServed` | Apply served-model pricing after a rename. | Fallback. Catalog supplies known and free tariffs. |
| `ledger_test.go` | `TestLedgerPricesAModelListedUnderItsCanonicalID` | Use the canonical listed model's effective price. | Catalog resolves canonical IDs. Fallback applies their prices. |
| `ledger_test.go` | `TestPricerRateWindows` | Resolve different provider prices at peak and off-peak times. | Billing, Spend for per-call time. Catalog evaluates configured local windows. |
| `ledger_test.go` | `TestBlockRowsTakeTheirRateWindow` | Different calls in one cached block use their own hours for pricing. | Billing, Spend. Pack retired. |
| `lent_parts_test.go` | `TestPartsReadStringsWhereDecoded` | Group 2,000 rows per model while borrowing decoded strings within the allocation bound. | Pack retired |
| `log_change_windows_test.go` | `TestWindowsFileBasicInfoLayout` | Check the Windows FILE_BASIC_INFO size and field offsets. | File cache retired |
| `log_change_windows_test.go` | `TestWindowsChangeTimeFailureUsesFingerprint` | Fall back to the fingerprint if Windows change time is unavailable. | File cache retired |
| `log_change_windows_test.go` | `TestLogChangeStatFileHasStamp` | Obtain a nonempty Windows stamp from the open file. | File cache retired |
| `log_change_windows_test.go` | `TestLogChangeSnapshotStampImmutable` | A saved change stamp remains immutable across a same-size replacement. | File cache retired |
| `log_change_windows_test.go` | `TestLogChangeSnapshotReuseWithoutFingerprint` | Reuse stamped snapshots without hashing. | File cache retired |
| `log_change_windows_test.go` | `TestLogChangeTrustedAppendReuse` | Trust a proven append, reuse blocks, avoid rereads and keep the correct rolling hash. | File cache retired |
| `log_change_windows_test.go` | `TestLogChangeLongPath` | Long Windows paths still resolve source identity, size and full summaries. | File cache retired. Long SQLite paths untested. |
| `log_disk_test.go` | `TestStartReadsKeptLogBlocks` | Startup reuses saved blocks and probes and yields the original rows. | File cache retired |
| `log_file_test.go` | `TestLogFileInfoPreservesIdentity` | File identity works both ways for wrapped info and rejects unrelated files. | File cache retired |
| `log_hash_cost_test.go` | `TestUsageAppendReadHashesNoPreReadScan` | Limit hashing to the existing passes over append/read cycles. | File cache retired |
| `log_hash_cost_test.go` | `TestUsagePartialLineThenCompletion` | Complete a split JSON line with a hash matching the new length. | File cache retired. Tail checks exact byte recovery. |
| `log_hash_cost_test.go` | `TestUsageReadAfterAppendHashesNothingOnAFineClock` | On a fine clock, a genuine append avoids history hashing. | File cache retired |
| `log_read_alloc_test.go` | `TestLogReadReusesItsRecord` | Reusing the log decoder limits allocations per record. | Import in 8 |
| `log_read_alloc_test.go` | `TestReadLineGathersALongLine` | Read a long line across buffers and return the incomplete suffix at EOF. | Import in 8 |
| `log_unreadable_test.go` | `TestUnreadableLogKeepsItsLastRead` | An unreadable log leaves the previous snapshot intact. | File cache retired. Corrupt, Export check explicit failure. |
| `log_visit_test.go` | `TestLogVisitReusesItsRows` | Visiting many blocks reproduces all records while bounding allocations. | Pack retired |
| `loop_count_test.go` | `TestLoopsCountedPerModel` | Count only final reply-loop failures per provider and model. | Totals for loop exclusions. Scope checks provider boundaries. |
| `main_test.go` | `TestMain` | TestMain isolates all agent homes and disables effort freshness for tests. | Harness, no behavior assertion. TestSandbox or a private temporary directory. |
| `match_chunks_test.go` | `TestMatchOpensOnlyNamedChunks` | Open just the native chunks identified by gateway sessions. | Sessions. Pack retired. |
| `match_chunks_test.go` | `TestMatchOpensAgyChunks` | Open matching Agy chunks even without ordinary thread matches. | Sessions |
| `match_chunks_test.go` | `TestMatchOpensAgyChunksForTheApp` | Include Agy chunks for app-originated gateway rows. | Sessions |
| `match_chunks_test.go` | `TestMatchByIDAllocatesNoSliceAnID` | Match the reference pairs without allocating a separate slice per ID. | Sessions. Pack retired. |
| `mcp_activity_test.go` | `TestMCPActivity` | Compare current and previous MCP windows, counts, failures and day boundaries. | MCP |
| `mcp_activity_test.go` | `TestMCPActivityEmpty` | Return empty collections and 24 hourly points for no MCP activity. | MCP |
| `mcp_activity_test.go` | `TestMCPFailuresByMessage` | Group MCP failures by message and bound stored failures and examples. | MCP |
| `mcp_activity_test.go` | `TestMCPToolName` | Split the tool name from its server correctly. | MCP |
| `mcp_calls_test.go` | `TestMCPCallRowsListedNotCounted` | List MCP calls with tool metadata without adding them to model totals. | Totals for visibility and counts. Tool details in MCP. |
| `mcp_calls_test.go` | `TestMCPToolCallsCounted` | Aggregate tool calls and failures per server, tool and day with last-seen time. | MCP |
| `observe_test.go` | `TestBodiesStayOutOfTheLog` | Model metadata reaches JSON while private request and response bodies stay out. | Fields. Recording in T4-5. |
| `observe_test.go` | `TestObserverServesWithTheGateway` | Start and stop early and late observers with the gateway lifecycle. | Service |
| `observe_test.go` | `TestObserverLedgerAndBodies` | Choose body capture level, notify observers and preserve the ledger independently. | Fields for body exclusion only. Service and T4-5. |
| `own_share_test.go` | `TestSummaryCountsMagpiesOwnCallsApart` | Track internal requests as a subset of model, key and account totals with their prices. | Billing for the amounts. Service and View classify internal requests. |
| `own_share_test.go` | `TestByMagpie` | Recognize internal magpie agent names and reject ordinary client names. | Service |
| `pack_archive_test.go` | `TestPackedArchiveHoldsOnlyItsBytes` | Retained packed archives hold close to their actual byte length and decode correctly. | Pack retired |
| `pack_archive_test.go` | `TestFewRowsArePacked` | Small chunks compress and preserve row count and token values. | Pack retired |
| `pack_archive_test.go` | `TestChunkRowsReuseReadsEachBlock` | Reuse row buffers across different block sizes and release stale contents. | Pack retired |
| `page_split_test.go` | `TestPageSettledFromDisk` | Restore the older page from disk, pair only recent rows and preserve total and page size. | File cache retired |
| `page_split_test.go` | `TestLocalZoneIsTheWarmUpsPage` | Explicit local time and warm-up use one page. | File cache retired. Days checks local fallback. |
| `page_split_test.go` | `TestPageReadAgainStaysOnDisk` | Recently read pages survive disk cache eviction. | File cache retired |
| `page_split_test.go` | `TestKeptPageLeavesSettledBlocksUnpriced` | A saved page leaves older blocks unpriced while returning the same page. | Billing prices only returned request rows. File cache retired. |
| `page_split_test.go` | `TestOlderPageReachesBackForItsRows` | Older offsets open only required history and match a cold build. | Cursor for successive pages. Pack retired. |
| `page_split_test.go` | `TestSearchOfNothingOlderReachesNoFurther` | No historical match avoids fetching old rows for empty and recent-only searches. | View. Pack retired. |
| `page_split_test.go` | `TestPageDiskScannedOnce` | Resolve a retained page without repeated disk scans. | File cache retired |
| `pair_scratch_test.go` | `TestPairScratchKeepsNothingBetweenCalls` | Pairing scratch reuses memory without mixing results across calls. | Pack retired |
| `pair_scratch_test.go` | `TestMatchScratchForgetsTheLastCall` | Forget the preceding match even when identities change. | Sessions. Pack retired. |
| `pair_scratch_test.go` | `TestPairScratchGoesWhenUnused` | Release idle pairing state. | Pack retired |
| `pair_scratch_test.go` | `TestSmallPairingLetsLargeScratchGo` | Drop oversized scratch after a small match. | Pack retired |
| `pair_scratch_test.go` | `TestRowBufferKeptPastCollections` | Reuse buffers across collections without handing them to simultaneous readers. | Pack retired |
| `peak_cost_test.go` | `TestCostAtTheCallsHour` | Compute the effective cost in each call's peak window, retaining fixed prices. | Peak, Tier for the call hour. Catalog selects fixed overrides. |
| `period_last_test.go` | `TestRollingWindowIsAPeriod` | A rolling 24-hour period starts at the exact instant, counts two calls and labels 25 points through now. | CLI, View and Sessions. Days tests explicit clipped calendar buckets only. |
| `period_last_test.go` | `TestRollingWindowOverTwoDaysIsDays` | A rolling 72-hour window uses four day labels. | CLI, View |
| `period_last_test.go` | `TestRollingWindowFractions` | Handle 90 minutes and fractional-day durations. | CLI, View |
| `period_last_test.go` | `TestRollingWindowRejectsJunk` | Reject unknown, negative, empty and zero rolling windows. | CLI, Service |
| `period_last_test.go` | `TestRollingWindowIsNotKeptStale` | An advancing rolling window drops a call even with no new writes. | CLI, View. No retained query results. |
| `period_range_test.go` | `TestPickedDaysArePeriod` | Normalize picked dates, include both ends, reject invalid syntax and switch to Monday weeks after 60 days. | Days, DST. Text parsing in Service, weeks in View, Direct in Sessions. |
| `picked_summary_test.go` | `TestModelsCountARoutersCallsByTheModelItPicked` | Keep each router and selected model separate, leave unnamed picks and ordinary variants on the sent model. | Models |
| `picked_test.go` | `TestPicked` | Recognize auto, default, free and remote groups. Suppress self-reports and ordinary swaps. | Models |
| `picked_test.go` | `TestPickedWorksEachPairOnce` | Memoize nontrivial pairs once and cap retained entries. | No pair memo in the SQLite query. Models checks the returned identities. |
| `picked_test.go` | `TestGroupAskedIsTheRouter` | Recover the asking router and label with or without a host suffix. | Models returns structured router and place. Labels in View. |
| `picked_test.go` | `TestDirectCountsARoutersCallsByTheModelItPicked` | Split native usage by router pick without merging direct model requests. | Sessions. Models for gateway data. |
| `plan_credits_test.go` | `TestPlanCreditsSummed` | Count credited rows including explicit zero and sum credits overall and per model. | Totals |
| `plan_credits_test.go` | `TestFormatCredits` | Format missing, tiny and ordinary plan credit amounts. | CLI, View |
| `plan_credits_test.go` | `TestPlanCreditsPacked` | Preserve present and absent credits in compressed rows. | Defaults, Fields, Totals. Pack retired. |
| `prefetch_test.go` | `TestPrefetchSources` | Prefetch sources within the concurrency and distance bounds and skip excluded sources. | Sessions |
| `prefetch_test.go` | `TestPrefetchEachMakeIsAReadersOwn` | Each prefetch reader gets independent decoder state. | Sessions |
| `priced_blocks_test.go` | `TestRequestPageAppendDoesNotRepriceHistory` | Appending does not reprice old history and the resulting page matches the full ledger. | Refresh and Billing for incremental reads and page pricing. Pack retired. |
| `priced_blocks_test.go` | `TestRequestPageRepricesGatewayBlocks` | Configured price changes reprice gateway results. | Reprice, Billing. |
| `priced_blocks_test.go` | `TestRequestPageInvalidatesLivePrice` | Live catalog price changes invalidate retained costs. | Reprice. Catalog replaces the live snapshot. |
| `probes_test.go` | `TestProbeRowsListedNotCounted` | List test and detection probes with their identity and exclude them from usage. | Exclusions, Totals. Probe production in Catalog. |
| `probes_test.go` | `TestAnsweredModelListIsNoRow` | Successful model lists stay off the page. Failed lists and explicit tests remain visible, including older rows. | Exclusions. Catalog owns suppression before writing a new probe. |
| `provider_spend_test.go` | `TestProviderSpentCountsItsCalls` | Compute provider spend and call counts since a chosen time. | Spend, Provider burst. Processes checks committed calls after restart. |
| `provider_spend_test.go` | `TestProviderSpentUnreadable` | An unreadable source cannot imply a zero provider spend. | Refusal, Corrupt. SQLite replaces the JSONL source. |
| `purpose_test.go` | `TestPurposeFilter` | Include only matching request purposes, with explicit handling of unknown kinds. | View |
| `purpose_test.go` | `TestDescriptionPurposeLabel` | Map the thread-description purpose to its display name. | View |
| `purpose_test.go` | `TestPurposeRequestPages` | Purpose filtering preserves page totals, choices and offsets against the ledger. | View |
| `read_ahead_test.go` | `TestReadAheadLeavesTodayNothingToRead` | Read-ahead leaves no more historical work on today's first query. | File cache retired |
| `reasoning_stream_speed_test.go` | `TestVisibleReasoningSpeed` | Use paced visible reasoning when text never arrives. Exclude hidden reasoning and keep evidence through packing. | Reason, Speed, Fields. Pack retired. |
| `reasoning_stream_speed_test.go` | `TestPricedRowKeepsReasoningEvidence` | Repricing does not erase hidden-reasoning evidence or change decode eligibility. | Reason, Fields, Replay. Decode evidence is stored separately from price. |
| `reasoning_stream_speed_test.go` | `TestRowFlagsApart` | Keep own-cost presence distinct from hidden reasoning and assign disjoint bit flags. | Defaults, Fields for distinct values. No packed-row mask. New flags in database.rs. |
| `reasoning_stream_speed_test.go` | `TestRowKeepsSocket` | Keep WebSocket state with the upstream byte count. | Fields, Filter |
| `refset_test.go` | `TestRefSet` | Reference sets support membership, counting and iteration across word boundaries. | Pack retired |
| `refset_test.go` | `TestMatchKeySum` | Equal match keys hash identically, differing identities separate and hashing stays allocation-free. | Sessions. Pack retired. |
| `rename_usage_test.go` | `TestRenamedProviderShownOnce` | Combine historical rows for a renamed provider once. | Merge. Catalog supplies the historical mappings and View the source counts. |
| `rename_usage_test.go` | `TestProbesOfAProviderBeingAddedListItOnce` | Deduplicate probes of a provider being added. | Catalog, View |
| `rename_usage_test.go` | `TestProbesOfADeletedProviderStayWithIt` | Keep a deleted provider's probes attached to its history. | Catalog, View |
| `rename_usage_test.go` | `TestProbesOfAProviderOnAnotherHostOfItsSiteListIt` | Recognize another host on the same site while keeping unrelated sites apart. | Catalog, View |
| `rename_usage_test.go` | `TestDeletedProviderKeepsItsCallsFromOneAddedUnderItsID` | Reusing a deleted provider ID leaves its original calls distinguishable. | Models for historical destinations. Catalog for lifecycle. |
| `rename_usage_test.go` | `TestDeletedProviderMergedIntoAnother` | Merge a deleted provider into the chosen destination. | Merge, Clear. Catalog owns the merge and View the source counts. |
| `rename_usage_test.go` | `TestMergedProviderJudgedByItsOwnWires` | Use the original wire mappings when judging a merged provider's history. | Merge, Swap. Catalog supplies the wires. |
| `reported_test.go` | `TestIngestReported` | Ingest and deduplicate reported rows in order, including replays. | Validation, Replay, Billing. Use reported IDs only for deduplication. |
| `reported_test.go` | `TestIngestReportedConcurrent` | Deduplicate concurrent reports alongside gateway writes and retain their source. | Concurrent reports, Replay. |
| `reported_test.go` | `TestReportedTouchesNothingLive` | Reports leave live state and gateway-only timestamps untouched. | Backfill, Spend. Service and Routing own live session timestamps. |
| `request_big_build_test.go` | `TestBigPagesPairInTurn` | Serialize expensive whole-page pairing jobs. | Pack retired |
| `request_build_share_test.go` | `TestSharedBuildMakesAFileOnce` | Concurrent page builds share file work without sharing mutable storage. | Pack retired |
| `request_cells_test.go` | `TestRequestCellsFollowIdentityAndFiles` | Identity and source-file changes refresh text search and page cell totals. | Sessions, View. Pack retired. |
| `request_day_test.go` | `TestRequestPageDay` | A picked day lists four rows and sums only three, keeping filtered choices and pagination consistent. | Days, Exclusions for bounds and counts. Choice lists in View. |
| `request_day_test.go` | `TestDayFilterDST` | Keep instants inside short and long DST days and exclude both neighboring instants. | DST, Days |
| `request_disk_entry_test.go` | `TestDiskEntryArchive` | Round-trip archived chunks, source size and modification time. | File cache retired |
| `request_disk_entry_test.go` | `TestDiskEntryAllocatesOnce` | Reuse the disk entry buffer without allocating again. | File cache retired |
| `request_disk_entry_test.go` | `TestDiskEntryKeepsNoLatest` | Preserve the difference between no latest time and an actual time. | File cache retired |
| `request_disk_map_unix_test.go` | `TestRequestDiskChunksMapped` | Map cached chunk archives into the file-backed region. | File cache retired |
| `request_disk_map_unix_test.go` | `TestRequestDiskBuiltChunksMapped` | Newly built disk chunks also use the mapped region. | File cache retired |
| `request_disk_map_unix_test.go` | `TestRequestDiskMappingCutShort` | Fail safely if a mapped archive is truncated during a read. | File cache retired |
| `request_disk_map_unix_test.go` | `TestRequestDiskBuildSpills` | Spill large builds to a mapped area. | File cache retired |
| `request_disk_map_unix_test.go` | `TestArchiveSpillFailedMadeAgain` | Rebuild an archive when spilling it failed. | File cache retired |
| `request_disk_map_unix_test.go` | `TestLogDiskBlocksMapped` | Map historical log blocks directly from the cache file. | File cache retired |
| `request_disk_test.go` | `TestRequestChunksFromDisk` | Reload filtered rows from disk without rereading sources and detect changes. | File cache retired |
| `request_disk_test.go` | `TestRequestDiskNamesItsSource` | Derive disk cache identity from the relevant production sources. | File cache retired |
| `request_disk_test.go` | `TestRequestDiskRowsWrittenOnce` | Write a single row archive despite page changes and appends. | File cache retired |
| `request_groups_test.go` | `TestRequestPageGroupsAndMismatch` | Compute swap count, optional grouped totals and mismatch-only rows. | View, Catalog. Models distinguishes picks without judging swaps. |
| `request_groups_test.go` | `TestServedAs` | Classify same, renamed, picked, routed and swapped replies against the sent wire name. | Catalog, View |
| `request_groups_test.go` | `TestRequestPageGroupsCut` | Cap displayed groups and keep the full number and correct ranking. | View. Groups uses cursor pages. |
| `request_groups_test.go` | `TestKeepPartsLeastRecent` | Evict the least recently used breakdown when the part limit is reached. | Pack retired |
| `request_index_review_test.go` | `TestRequestMatchIndexEquivalent` | Indexed matching agrees with the legacy matcher on mixed histories. | Sessions |
| `request_index_review_test.go` | `TestQueryPageIOOutsideCacheLock` | Today's query can finish while an all-history file read is blocked. | File cache retired. Parallel checks concurrent reads and writes. |
| `request_index_review_test.go` | `TestPackedGatewayRetainsOversizedSnapshot` | Retain an oversized gateway snapshot in packed form and recover it intact. | Pack retired |
| `request_index_review_test.go` | `TestRequestModelFilterExact` | Match the model exactly while a free-text search may match its prefix. | Filter and Models check exact selection. Search in View. |
| `request_key_test.go` | `TestRequestPageKeepsProviderKey` | Filter by provider key and keep its ID, name and route attribution. | Filter, Fields, Scope |
| `request_key_test.go` | `TestRequestPageKeepsRouteID` | Filter route 102 from four routes without changing other IDs. | Filter, Scope |
| `request_main_sync_test.go` | `TestRequestPageUpstreamNamesAndRemoteRouting` | Keep upstream identities, remote via and routed vs swapped flags on 80 rows. | Fields for raw names. Catalog, View for flags. |
| `request_page_test.go` | `TestCompactPageMatchesLedger` | Paged and full ledger results agree on ordering, failures, filters, totals, prices and choices. | Cursor, Filter, Totals, Billing, Partial. View builds choices. Pack retired. |
| `request_page_test.go` | `TestRequestPageModelRankingKeepsAlternatives` | Filtering one model keeps other models in the ranking. | View |
| `request_page_test.go` | `TestQueryPageSourceAndIdentityInvalidation` | Changing native source or identity refreshes session account and official-login fields. | Sessions. Filter preserves supplied metadata. |
| `request_page_test.go` | `TestRequestPageRanksModelAtEachProvider` | Rank one model separately at each provider, with its own speed and calls. | Scope, Speed for the two dimensions. Ranking in View. |
| `request_page_test.go` | `TestVisibleLocalLeavesOutRepeatedMessages` | Drop repeated native messages from visible rows. | Sessions |
| `request_page_test.go` | `TestVisibleLocalKeptBySerial` | Reuse visibility by chunk serial as histories change. | Sessions. Pack retired. |
| `request_page_test.go` | `TestVisibleLocalSettledNotKept` | Do not retain settled visibility maps. | Pack retired |
| `request_page_test.go` | `TestVisibleLocalSeenKeptEmpty` | Retain an empty ID set for a source with no visible messages. | Pack retired |
| `request_page_test.go` | `TestNewestKeptOnPart` | Retain the newest references and their models on each part. | Pack retired. Cursor checks newest-first rows. |
| `request_page_test.go` | `TestRequestBlocksKeepOneChunkASource` | Use one chunk per source with current last-use state. | Pack retired |
| `request_page_via_test.go` | `TestRequestPageViaSplit` | Partition gateway and native counts, keep rejected rows visible and conserve token totals. | Sessions. Exclusions for rejected rows. |
| `request_page_via_test.go` | `TestRequestPageViaPicksTheRows` | Via filters select gateway or logged native rows correctly. | Sessions |
| `request_page_via_test.go` | `TestRequestPageViaSplitStreams` | Streaming page construction preserves the same via split and filtered row counts. | Sessions. Pack retired. |
| `request_pairs_test.go` | `TestRequestPairsReusedAcrossPages` | Different pages reuse pairs and agree with full ledger counts and input. | Sessions. Pack retired. |
| `request_pairs_test.go` | `TestCodexEffortReusesPagePairing` | Reuse request pairing in Codex effort totals. | Sessions. Pack retired. |
| `request_stream_test.go` | `TestRequestPageSameFromPackedLocalChunks` | Packed and unpacked local histories produce the same request page. | Sessions. Pack retired. |
| `request_stream_test.go` | `TestRequestPageOwnsItsStrings` | Returned strings never pin backing blocks and retained counts match. | Pack retired. Query results own strings. |
| `response_id_storage_test.go` | `TestResponseIdentityStorageRoundTrip` | Request, response and message IDs survive packing. JSON preserves the instant and offset. CSV includes response ID. | Fields, Filter, Wide, CSV. Sessions supplies native message IDs. |
| `retried_requests_test.go` | `TestRequestsCountedOnceWithTheirRetries` | Seven rows end five requests. Distinguish retries, final errors and handed-on traffic. | Totals |
| `review_test.go` | `TestGatewayCorrelation` | Correlate native and gateway records by identity and timing with negative controls. | Sessions |
| `review_test.go` | `TestRejectedOnlyInRequestRows` | Three listed rows include rejected calls. Only one contributes to calls, errors and summary groups. | Exclusions |
| `review_test.go` | `TestCalendarBucketsAcrossDST` | Use the right hour count across DST, keep the last point and count calendar days across a shift. | DST, Days |
| `review_test.go` | `TestUsageLogIncrementalAndReplacement` | Recognize appended and replaced logs, including split lines. | File cache retired. Tail for interrupted exports, 8 for import. |
| `review_test.go` | `TestZeroTokenFailuresDeduplicateAndRejectedStayVisible` | Deduplicate zero-token failures one to one and retain rejected entries. | Sessions. Exclusions for rejected rows. |
| `row_shape_test.go` | `TestRowsOfOneSessionShareAShape` | Fit packed rows into 152 bytes, share two shapes across 200 rows and retain message IDs. | Pack retired |
| `row_shape_test.go` | `TestRowTimesPastWhatARowKeeps` | Clamp durations outside 32-bit limits without wrapping or changing TTFT. | Wide deliberately retains full values. |
| `row_shape_test.go` | `TestRowTokensAndZoneKept` | Clamp large signed tokens, preserve nanoseconds, offset and a zero instant through packing. | Wide retains full counts and a real offset. No packed zero-time sentinel. Import policy in 8. |
| `row_shape_test.go` | `TestRowBytesKept` | Keep signed image savings, bytes and old zero defaults in rows and sums, clamping oversized bytes. | Wide, Totals, Defaults. Full byte counts retained. |
| `row_shape_test.go` | `TestRowImageFilesKept` | Keep image counts and retries, omit zero image counts in JSON, clamp packed overflow and preserve row size. | Wide, Fields, Defaults. Full counts retained. Pack retired. |
| `row_zone_test.go` | `TestPackedRowsAreNotScanned` | Packed rows have no pointers for Go's garbage collector to scan. | Pack retired |
| `row_zone_test.go` | `TestRowZoneKeptThroughPack` | Preserve time zones and zero timestamps through compression. | Wide, Fields for serialized offsets. Go location identity and packing retired. |
| `search_calls_test.go` | `TestSearchAPIRowsListedNotCounted` | List search requests with their vendor and requested model without billing them as model calls. | Totals for counting. Search metadata production in T4-5. |
| `search_calls_test.go` | `TestSearchRowsListTheirPurpose` | Offer and filter search purposes without counting them. | View, T4-5 |
| `series_bytes_test.go` | `TestSeriesPartsKeepBytes` | Keep upload and download sums both overall and per series part. | Totals for byte sums and groups. Speed checks common hourly accumulators. |
| `served_alias_test.go` | `TestSwappedVendorAlias` | Allow vendor aliases and reject actual model changes. | Catalog |
| `served_alias_test.go` | `TestKeptRowVendorAliasNotSwapped` | Re-evaluate vendor alias swap status on kept rows. | Catalog. Pack retired. |
| `served_bedrock_test.go` | `TestBedrockListedMakersAnsweredByOwnNameAreNoSwap` | Recognize over 100 Bedrock maker and geography combinations as the same model. | Catalog |
| `served_cline_test.go` | `TestSwappedClineServingName` | Recognize Cline deployment names and unrelated controls. | Catalog |
| `served_cline_test.go` | `TestKeptRowClineServingNameNotSwapped` | Correct stale Cline swap bits on packed rows. | Catalog. Pack retired. |
| `served_gemini_test.go` | `TestSwappedGeminiServingName` | Accept Gemini serving names but reject unrelated models. | Catalog |
| `served_gemini_test.go` | `TestLedgerGeminiServingNameIsNoSwap` | Distinguish a true swap among Gemini serving names in ledger rows. | `swap_compares_wire_names_listed_ids_versions_and_deployments` accepts a Gemini serving suffix and flags a different Gemini family on constructed records. Classification on rows produced by Gemini subscription calls remains for subscription acceptance. |
| `served_gemini_test.go` | `TestKeptRowGeminiServingNameNotSwapped` | Correct kept Gemini serving-name swap flags. | Catalog. Pack retired. |
| `served_grok_test.go` | `TestSwappedGrokServingName` | Recognize Grok deployment and build names with negative controls. | Catalog |
| `served_grok_test.go` | `TestSwappedGrokWindowID` | Ignore a Grok context-window suffix when judging model equivalence. | Catalog |
| `served_grok_test.go` | `TestKeptRowGrokServingNameNotSwapped` | Correct older Grok serving-name swap flags. | Catalog. Pack retired. |
| `served_listed_test.go` | `TestListedNameIsTheModelAskedFor` | Consult listed model names only for the matching provider and model. | Catalog |
| `served_listed_test.go` | `TestListedNamesReadOnceAMinute` | Refresh the live list once per minute. | Catalog |
| `served_listed_test.go` | `TestKeptRowListedNameNotSwapped` | Do not report a listed model name as a swap on a retained row. | Catalog. Pack retired. |
| `served_listed_test.go` | `TestBlockPricerListedNameNotSwapped` | Apply listed names and reject wrong versions during block pricing. | Swap. Catalog supplies listed IDs. Pack retired. |
| `served_relay_test.go` | `TestSwappedIgnoresARelaysRename` | Recognize relay-specific renames and reject unrelated ones. | Catalog |
| `served_relay_test.go` | `TestKeptRowRelayRenamedNotSwapped` | Re-evaluate retained relay names to remove false swaps. | Catalog. Pack retired. |
| `served_sep_test.go` | `TestSwappedIgnoresSeparators` | Ignore separators and case for equivalent spellings but distinguish different models. | Catalog. Models uses spelling only for pick suppression. |
| `served_sep_test.go` | `TestKeptRowSameSpelledNotSwapped` | Clear stale swaps for an alternate spelling in retained rows. | Catalog. Pack retired. |
| `session_attribution_review_test.go` | `TestNamedProviderHistoryDoesNotFollowCurrentConfig` | A current provider configuration cannot relabel earlier named sessions. | Sessions |
| `session_attribution_review_test.go` | `TestSeparateCodexHomesAndDisabledProvider` | Resolve identities across distinct Codex homes and disabled providers. | Sessions |
| `session_attribution_review_test.go` | `TestCodexConfigurationDoesNotChangeRecordedAccount` | Configuration changes leave a recorded account untouched. | Sessions |
| `session_attribution_review_test.go` | `TestSharedWorkspaceDoesNotIdentifyItsMember` | Workspace membership alone does not establish a user. | Sessions |
| `session_login_test.go` | `TestSessionOfficialLoginRequiresMatchedAccount` | Only a matching account can be marked as an official login. | Sessions |
| `session_price_test.go` | `TestUnknownProviderPricedBySessionProvider` | Use the recorded session provider to price otherwise unattributed calls. | Sessions and Catalog verify an exact session listing before passing a native price. Outside the gateway ledger. |
| `session_provider_test.go` | `TestCodexSessionAttributionRequiresRecordedIdentity` | Resolve Codex session accounts from recorded identity evidence only. | Sessions |
| `session_provider_test.go` | `TestDesktopSessionAccountMetadata` | Read desktop session metadata from its own files. | Sessions |
| `session_provider_test.go` | `TestLedgerResolvesOAuthIdentityAndExportsIt` | Resolve OAuth identity for native ledger rows and CSV. | Sessions resolves OAuth identities. CSV exports supplied attribution. |
| `session_provider_test.go` | `TestModelsNeverEstablishProviderOrAccount` | Model names alone establish neither provider nor account. | Sessions |
| `session_provider_test.go` | `TestLocalSessionAccountsDoNotEstablishProviders` | A native account alone cannot establish a provider. | Sessions |
| `session_provider_test.go` | `TestLedgerKeepsLocalAccountsSeparateFromGatewayProviders` | Keep local session accounts separate from gateway providers. | Sessions |
| `session_provider_test.go` | `TestOpenCodeSessionCallIsWhatItAskedFor` | An OpenCode log names what it requested without inventing a served name. | Sessions |
| `session_provider_test.go` | `TestDesktopIdentityOfCLICallAllocatesNothing` | Look up a CLI call's desktop identity without allocation. | Sessions |
| `settled_touch_test.go` | `TestSettledFileTouchedPairsRecentOnly` | Touching a settled source only re-pairs recent inputs. | File cache retired |
| `settled_version_test.go` | `TestSettledCountedAsVersioned` | Version cached page, heat and effort results together. | File cache retired |
| `speed_count_test.go` | `TestGroupSpeedSaysHowManyRepliesItIsOf` | Expose the number of measured replies beside speed and whole-turn floor samples. | Speed for measured counts. Sessions for native floors. |
| `speed_count_test.go` | `TestCodexRowsTellAFloor` | Only qualifying Codex native rows contribute a turn floor. | Sessions |
| `speed_count_test.go` | `TestCodexWholeTurnFloorNeedsAThousandTokens` | Require 1,000 tokens for a whole-turn Codex floor and exclude other clients. | Sessions |
| `speed_count_test.go` | `TestCodexTurnMeasuredOnlyOverASecondAndAHundredTokens` | Apply the native turn duration and token minimums for measured versus floor speed. | Sessions |
| `stop_row_test.go` | `TestRequestPageKeepsUpstreamStop` | Preserve upstream stop and response ID for the selected route. | Filter, Fields |
| `stop_row_test.go` | `TestRowTextHoldsEveryString` | Reflect over exported record strings and verify packed text contains them. | Fields checks the 70-field JSON shape. Pack retired. |
| `subagent_row_test.go` | `TestRowKeepsSubagent` | Derive subagent and parent from native paths and retain attribution in rows. | Sessions. Fields for supplied identities. |
| `summary_cache_test.go` | `TestSummaryInvalidatesLiveFreePrice` | Invalidate summaries when the live catalog marks a model free. | Billing, Reprice. Catalog detects a live change to free. |
| `summary_cache_test.go` | `TestSummaryInvalidatesSameStampPrice` | Refresh prices even when a settings rewrite preserves its timestamp. | Reprice. Catalog detects a settings rewrite without relying solely on mtime. |
| `summary_fold_test.go` | `TestSummaryCountedOnIsCountedAfresh` | Incremental and full summaries agree after appends and key changes. | File cache retired. Groups checks snapshots across appends. |
| `totals_plus_test.go` | `TestTotalsPlusAddsEveryField` | Reflect over all total fields and verify addition doubles every number. | No incremental plus method. Totals and Speed compare SQL accumulators. |
| `totals_plus_test.go` | `TestPartPlusIsAdd` | Adding a part matches direct accumulation. | No part cache. Totals and Speed check shared group and series calculations. |
| `up_parts_test.go` | `TestRowUpPartsKept` | Keep upstream components through packing within quantization error, including absent breakdowns and retries. | Fields, Defaults. Components remain exact. |
| `up_parts_test.go` | `TestTotalsSumUpParts` | Count positive uploads and sum only measured system, tool and image parts. | Totals |
| `usage_alias_test.go` | `TestUsageAliasCountsTwoIdsAsOne` | A configured usage alias merges model IDs in summary and sessions. | Catalog, View, Sessions |
| `usage_alias_test.go` | `TestUsageAliasKeepsUnpricedCallsUnpriced` | Applying a usage alias never makes an unknown price known. | Billing for unknown and aliased models. Catalog supplies aliases. |
| `usage_test.go` | `TestSummarize` | Summarize periods, failures, inputs and model and agent counts, with empty hours, long weeks and missing prices. | Days, Totals, Groups, Billing. View selects weeks. |
| `usage_test.go` | `TestSummarizeTellsPlacesApart` | Split a provider ID across old and new hosts while leaving hostless history distinct. Suppress the sole current label. | Models for destinations. Current label formatting in View. |
| `usage_test.go` | `TestSummarizeKeepsMovedAccountTogether` | Keep the same account together as it moves between built-in and plugin hosts. | Models |
| `usage_test.go` | `TestSummarizeSessions` | Sum each agent's named sessions separately and rank them without unnamed sessions. | Groups. Management includes a null bucket. Named-session ranking in View. |
| `usage_test.go` | `TestSummarizeTimesFirstTokens` | Aggregate successful TTFT, decode milliseconds and output into weighted speed by model and hour. | Speed for totals, provider and hour |
| `usage_test.go` | `TestBurstTellsNoSpeed` | Keep TTFT but reject burst speeds in summary and row calculations. | End, Speed |
| `usage_test.go` | `TestReasoningReplyTimedByItsAnswer` | Measure from first text using answer tokens, excluding implausible reasoning bursts. | Reason, Speed |
| `usage_test.go` | `TestFormatCost` | Format USD or converted CNY according to magnitude and valid rates. | CLI, View |
| `usage_test.go` | `TestSawIsLastSeen` | Update last-seen state when an agent appears. | Service |
| `usage_test.go` | `TestIsLibrary` | Recognize library user agents without hiding ordinary clients. | Service |
| `vias_cache_test.go` | `TestViasHandOutTheKeptCopy` | Return the retained routing projection with low allocation cost. | Routing 5. Pack retired. |
| `vias_fold_test.go` | `TestViasCountedOnAreCountedAfresh` | Incremental via counts equal a fresh build after appends. | Routing 5. Pack retired. |
| `vias_since_test.go` | `TestViasAnswerEverySinceFromOneIndex` | Serve multiple lower bounds from one via index. | Routing 5. File cache retired. |
| `window_holds_history_test.go` | `TestHistoricalWindowHoldsUsesEachWindowsOwnReading` | Use each historical window's own reading to estimate capacity. | Allowances |
| `window_holds_history_test.go` | `TestWindowHoldsUsesObservedRefillStart` | Anchor holds at the observed refill start. | Allowances |
| `window_holds_history_test.go` | `TestWindowHoldsFirstReadingIsNotARefill` | Treat a first reading as evidence without inventing a refill. | Allowances |
| `window_holds_multi_test.go` | `TestWindowHoldsAttributesMultiAccountAgyByQuotaDrops` | Attribute direct Agy calls by quota drops across accounts. | Allowances, Sessions |
| `window_holds_multi_test.go` | `TestWindowHoldsAgyTimelineDisambiguationAndGuards` | Disambiguate the Agy timeline and apply attribution safeguards. | Allowances, Sessions |
| `window_holds_multi_test.go` | `TestWindowHoldsDirectOnlyLookbackCoversWindowStart` | Include the start of a direct-only allowance window in the lookback. | Allowances, Sessions |
| `window_holds_multi_test.go` | `TestWindowHoldsIdleToActiveRoundedStartKeepsCalls` | Retain calls near the rounded transition from idle to active. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsReckonsWhatMagpieRouted` | Compute routed tokens, calls and estimated capacity using the selected window. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsNeedsTheWholeWindowLogged` | Require sufficient log coverage before estimating full-window capacity. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsReckonsAPlanKeysWindowByItsName` | Match a plan key's allowance window by its name. | Allowances |
| `window_holds_test.go` | `TestWindowBoundsOfAMonth` | Compute the UTC calendar month start and reset boundary. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsLeavesOutCallsPaidOtherwise` | Exclude calls charged to a different payment pool. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsDryPoolLeavesTheOtherPoolsReckoned` | Exhausting one pool keeps the other estimates usable. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsResetBeforeRefillReading` | Distinguish a reset before the first refill reading. | Allowances |
| `window_holds_test.go` | `TestDryRunsKeepsTheCurrentReadingReset` | Retain the current reading's reset deadline on a dry run. | Allowances |
| `window_holds_test.go` | `TestWindowHoldsDryAgainAfterReset` | Estimate a pool that became dry again after resetting. | Allowances |
| `window_holds_test.go` | `TestQuotaReportsReckonByTheLog` | Quota reports use logged calls and expose price coverage. | Billing for price coverage. Allowances extrapolates subscription windows. |
| `window_holds_test.go` | `TestHoldsPriceTheModelItIsTheSameAs` | Price an equivalent model through its known counterpart. | Catalog resolves equivalent names. Allowances owns API-price estimates. |
| `window_holds_test.go` | `TestWindowHoldsReckonsAntigravityPools` | Separate Antigravity pools and their routed consumption and price. | `f1a_d2_history_only_protects_google_pool_and_family` checks that history restores matching Antigravity pool and family windows while preserving an unrelated family. Routed consumption and pricing by pool remain for subscription acceptance. |
| `window_holds_test.go` | `TestHoldsPriceTheModelTheReplyNamed` | Use the reply model for the estimate, respecting equivalence and explicit price. | Fallback for precedence. Allowances owns window estimates. |
| `window_holds_test.go` | `TestWindowRoutedAndDeltaHolds` | Return routed usage and delta estimates with reasons for insufficient evidence. | Allowances |
| `window_holds_test.go` | `TestTotalsCacheSavedAndTTFTPercentiles` | Sum cache savings and derive ordered median and p95 first-token times. | Billing checks USD 1.08 saved. View owns percentiles. Speed supplies counts and mean. |
| `window_holds_test.go` | `TestWindowHoldsIncludesDirectSessions` | Include direct native sessions in allowance totals. | Allowances, Sessions |
| `window_holds_test.go` | `TestSummarizeWithDirectInMergesGatewayAndDirect` | Merge direct and gateway tokens and savings into one summary. | Sessions owns merging. Billing and Tier calculate savings. |
| `window_spend_test.go` | `TestReckonSpendChensExamples` | Fit spend, outside activity, sample size and confidence against reference traces. | Allowances |
| `window_spend_test.go` | `TestReckonSpendCarriesALateReading` | Carry a late reading into the spend estimate. | Allowances |
| `window_spend_test.go` | `TestReckonSpendSaysWhyNot` | Explain insufficient or inconsistent readings. | Allowances |
| `window_spend_test.go` | `TestSpendSkipsAShortWindow` | Skip a short window and preserve the eligible one. | Allowances |
| `window_spend_test.go` | `TestWithWindowHoldsTellsASoleKeysSpend` | Report the sole key's spend after merging quota history. | Allowances |
| `window_spend_test.go` | `TestReckonSpendFitsAgainFromAnotherModel` | Refit after another model changes the initial estimate. | Allowances |
| `window_spend_test.go` | `TestReckonSpendFitsAgainAfterAnIdleDay` | Recover after an idle day when fitting spend. | Allowances |
| `window_spend_test.go` | `TestReckonSpendChensSevenDaysAsBefore` | Match the original seven-day estimate across the same trace. | Allowances |
| `window_spend_test.go` | `TestWithWindowHoldsReckonsCreditsWithNoSpan` | Compute credit spend even for a pool without a window span. | Allowances |
| `window_spend_test.go` | `TestWithWindowHoldsReckonsAPoolAcrossItsGrants` | Account for grants across the same pool. | Allowances |
| `window_spend_test.go` | `TestWithWindowHoldsReckonsAUsedUpPool` | Retain a measured estimate after the pool runs out. | Allowances |
| `window_spend_test.go` | `TestCycleReadingsCutsAPoolWithNoWhole` | Cut readings around spent pools with and without a whole cycle. | Allowances |
| `zone_test.go` | `TestUsageReadsTheViewersZone` | Apply the viewer's day boundary and hour labels across summary, ledger and page. | Days, DST. Native rows in Sessions. |
| `zone_test.go` | `TestZoneNames` | Empty, local and unknown zones use local time. Known names and equivalent clocks share cached locations. | Days for zone semantics. No location pointer cache. |

## `internal/usageapi`

| Go file | Function | What the reference checks | Rust evidence or disposition |
| --- | --- | --- | --- |
| `key_order_test.go` | `TestLedgerKeyFilterInKeyOrder` | Return configured keys in configured order, then historical keys. | View, Service |
| `page_cache_test.go` | `TestPageSummaryCacheCoalescesAndExpires` | Coalesce concurrent reads, keep the first result until expiry and then rebuild. | Pack retired |
| `page_cache_test.go` | `TestPageInReadsTheKeptSummary` | Reuse the retained summary when building a page. | Pack retired |
| `page_cache_test.go` | `TestPageSummaryCacheSeparatesKeys` | Keep distinct requests separate in the summary cache. | Pack retired. Filter checks exact selections. |
| `page_cache_test.go` | `TestPageSummaryCacheKeysOnState` | Refresh the cached model and call count only after state changes. | Pack retired |
| `page_cache_test.go` | `TestSummaryStateKeyMovesWithSettings` | Include settings changes in the cache key. | Pack retired |
| `picked_test.go` | `TestModelsNameTheRouterAndTheModelItPicked` | Expose asked and picked fields for a router and omit asked for the direct model. | Models for the structured selection. Service for JSON. |
| `usageapi_test.go` | `TestMain` | Isolate test configuration and client homes. | Harness |
| `usageapi_test.go` | `TestProvidersNotSetUpAreNamed` | Resolve names for unconfigured providers in options, rows and group labels. | View, Catalog |
| `usageapi_test.go` | `TestDeletedProviderListedApartAndMarked` | Distinguish the historical and current providers that share an ID. | Catalog, View. Models separates historical destinations. |
| `usageapi_test.go` | `TestDeletedProviderNamedAndMerged` | Respect the deleted name and merge it into the specified provider. | Catalog, View |

## `internal/cli`

| Go file | Function | What the reference checks | Rust evidence or disposition |
| --- | --- | --- | --- |
| `usage_cli_test.go` | `TestUsageCSV` | Keep the header order, model, failure, status and usage in the two CSV rows. | CSV, Streaming, Swap. CLI handles arguments and output. |
| `usage_cli_test.go` | `TestUsageProviderKeys` | Expose key ID and name without credentials in CSV. | CSV, Fields. CLI supplies redacted labels. |
| `usage_cli_test.go` | `TestUsageShowsCallsNotThroughMagpie` | Show direct tokens and gateway models separately. | CLI, Sessions |
| `usage_cli_test.go` | `TestUsageAskedAtMidnight` | Keep both sources when queried at the day boundary. | CLI, Sessions. Days checks the ledger boundary. |
| `usage_cli_test.go` | `TestUsageSaysCallsUnpriced` | Indicate that two calls have no price alongside known costs. | Totals, Billing. CLI renders the count. |
| `usage_cli_test.go` | `TestUsageSaysCredits` | Show credits on each applicable summary, agent, model and session line. | CLI. Totals checks the sums. |
| `usage_rolling_cli_test.go` | `TestUsageRollingWindow` | A 24-hour window includes one call and a 36-hour window includes both. | Days, Filter, CSV. CLI parses the rolling duration. |
| `usage_rolling_cli_test.go` | `TestUsageRollingWindowRejectsJunk` | Reject unsupported rolling-window arguments. | CLI |
| `usage_rolling_cli_test.go` | `TestUsageRollingWindowWithAccount` | Intersect the rolling period and account. | CLI, Filter |

## `internal/gateway`

These are integration obligations. A storage test in this column covers only the indicated data or calculation. Batch 7 must run the HTTP scenarios against the assembled gateway.

| Go file | Function | What the reference checks | Rust evidence or disposition |
| --- | --- | --- | --- |
| `account_usage_test.go` | `TestUsageNamesAccountThatTookOver` | The refused account and the answering account get distinct rows. The latter has status 200 and seven input tokens. | Service, Totals |
| `account_usage_test.go` | `TestUsageNamesPinnedAccount` | The pinned account, provider and route order agree. | Service, Scope |
| `adaptive_output_effort_test.go` | `TestAdaptiveOnOutputEffortModelAsksItsLevel` | Record the adaptive effort actually sent and match route and output configuration. | Service, Protocol |
| `agy_agent_test.go` | `TestAgyAgent` | Attribute Agy turns from the request's query or headers. | Antigravity caller attribution from the request query and headers through to usage records remains for subscription acceptance. |
| `agy_agent_test.go` | `TestGooseAgentByKey` | Resolve a Goose turn by key and store it once. | Service |
| `anthropic_cache_ttl_test.go` | `TestAnthropicCacheWriteSplit` | Of 3,000 written tokens, 2,000 are hourly. Both TTL fields round-trip. | Protocol, Totals |
| `antigravity_rest_test.go` | `TestAntigravityTurnedAwayLastIsNoQuota` | The final turned-away request is a 400 of the right kind, without consuming a quota check. | `prompt_refusal` checks prompt-refusal classification and `antigravity_prompt_is_not_account_exhaustion` checks that a 429 prompt refusal leaves the seat available for fallback. The final refusal's HTTP 400, error type and quota-check count remain for subscription acceptance. |
| `antigravity_rest_test.go` | `TestAntigravityTurnedAwayStillLandsInTheLedger` | A successful fallback leaves the first provider's failed 429 row visible. | Routing, Service |
| `archive_test.go` | `TestArchiveOffUsage` | A disabled archive leaves no ledger reference. | T4-5, Defaults |
| `archive_test.go` | `TestArchiveWholeBodies` | Archive references agree across record and trace and temporary objects are removed. | T4-5, Fields |
| `autoref_test.go` | `TestFoundGroupServedByBothIDs` | Accept both group IDs and retain the requested group name. | Service, Routing |
| `bedrock_served_test.go` | `TestBedrockProfileAnsweredByItsModelIsNoSwap` | The Bedrock profile's own answer triggers no swap on the route or ledger. | Catalog |
| `budget_plugin_test.go` | `TestKeyLimitsOnAndOff` | A disabled key limit rejects a limited caller with its identity and reason while other calls continue. | Refusal for unavailable policies. Service selects the plugin and supplies the refusal reason. |
| `cache_unknown_test.go` | `TestCacheCountedIsNotUnknown` | A known cache count does not become unknown. | Cache, Service |
| `cache_unknown_test.go` | `TestCacheUnknownNotTold` | Do not announce internal uncertainty on the vendor wire. | Protocol |
| `cache_unknown_test.go` | `TestCacheUnknownReachesTheRoute` | Responses cache uncertainty agrees in the route and log. | Protocol, Service, Cache |
| `cache_unknown_test.go` | `TestChatCacheUnknownReachesTheRoute` | Chat cache uncertainty agrees in the route and log. | Protocol, Service, Cache |
| `caller_own_key_test.go` | `TestOwnKeyValueIsTheKey` | A personal credential maps two calls to the same named key until revoked. | Service |
| `caller_regression_test.go` | `TestCallerUsageCodexOwnModel` | Codex native calls preserve route and caller despite upstream credentials. | `assembly::codex_turns::production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger` |
| `caller_regression_test.go` | `TestCallerUsageSystemOne` | System One records route, caller and provider IDs without forwarding the caller secret. | Service, T4-5 |
| `caller_regression_test.go` | `TestConcurrentCallerAttribution` | Concurrent requests leave exactly 60 rows per key with matching names. | Service. Parallel checks persistence without the guard. |
| `caller_regression_test.go` | `TestLegacyCallerWithReadOnlyConfiguration` | A read-only configuration retains a stable legacy identity without leaking its secret. | Service, 8 |
| `caller_usage_test.go` | `TestCallerIdentitySurvivesStreamingFailover` | On streaming failover the caller stays fixed, the provider key changes and tokens are attributed to the answer. | Routing, Service |
| `caller_usage_test.go` | `TestCallerUsageAcrossKeys` | Three calls across two keys retain separate identities, request ID, endpoint and token counts. | Service, Filter, Scope |
| `caller_usage_test.go` | `TestCallerUsageWithRequestArchive` | Archive, route and call share attribution without exposing either credential. | Service, T4-5 |
| `caller_usage_test.go` | `TestImageUsageIncludesCaller` | Image calls name caller and vendor key and record seven input tokens. | Service, T4-5 |
| `caller_usage_test.go` | `TestManagedLANGuard` | LAN authentication resolves a query key and rejects unauthorized calls. | Service |
| `caller_usage_test.go` | `TestMigratedLANKeyUsageAndRevocation` | A migrated key retains attribution, can be revoked and cannot supply the upstream credential. | 8, Service |
| `caller_usage_test.go` | `TestRejectedRequestRetainsCallerIdentity` | An unknown model keeps caller identity on its rejected 404. | Exclusions, Service |
| `caller_video_usage_test.go` | `TestCallerUsageVideos` | Video status and key names follow the caller across endpoints and auth forms. | Service, T4-5 |
| `canceled_usage_test.go` | `TestCanceledRouteUsageKeepsAttemptedModel` | A canceled turn stores one 499, the attempted provider and model, the original request and no invented answer. | Service, Routing |
| `classify_test.go` | `TestIntentRoutesATurn` | Classifier calls carry their internal agent and routing purpose. | Routing, Service |
| `claude_chat_usage_test.go` | `TestClaudeChatCacheWrites` | Claude cache writes survive chat translation for JSON and SSE. | Protocol |
| `claude_client_cache_test.go` | `TestClaudeClientCacheUsage` | Whole and streaming Claude replies keep read and TTL counters and preserve omitted splits. | `native_cache_counts_keep_hourly_writes_and_reasoning_inside_their_totals` checks cache reads, total writes and hourly writes in the ledger for buffered and streaming Messages replies. Preservation of omitted TTL splits in Claude client replies remains for subscription acceptance. |
| `claude_dashed_test.go` | `TestClaudeDashedIDsReachTheDottedModel` | Record the provider and canonical request for an alternative model spelling. | Catalog, Service |
| `codex_app_list_test.go` | `TestCodexCatalogKeepsTheKeysUsedModelsFirst` | Prioritize the authenticated key's own history when building its model list. | `assembly::codex_catalog::catalog_uses_only_current_keys_codex_turns_for_first_hundred` |
| `codex_app_list_test.go` | `TestCodexModelListKeepsUsedModelsInTheAppsHundred` | Include newly used models among the first hundred and change the list tag. | `assembly::codex_catalog` covers promotion in `/v1/codex/models`. `models::denial_cache_and_tag` covers tag changes in the backend list. |
| `codex_backend_test.go` | `TestCodexAPIKeyRecordedAsOpenAI` | Record OpenAI key calls with four input tokens and no subscription account. | `assembly::codex_turns::rejections::ordinary_openai_key_never_uses_subscription_signing_or_account` |
| `codex_backend_test.go` | `TestCodexBackendKeepsNativeSession` | Keep native thread and routing override as distinct session IDs. | `native_scope_and_agents` checks native session precedence and `record_keeps_every_legacy_field_without_body_or_management_ids` checks storage of distinct session fields. Recording both IDs from a Codex subscription turn with a routing override remains for subscription acceptance. |
| `codex_backend_test.go` | `TestCodexOwnModelKindAccounting` | Match call kind across route, recent activity and the ledger. | `metadata_and_parent_precedence` checks Codex thread-kind extraction. Agreement across routing, recent activity and the ledger on a Codex subscription turn remains for subscription acceptance. |
| `codex_backend_test.go` | `TestCodexOwnModelLogsEffort` | Persist the wire effort and agree with the attempt and trace. | `final_effort_responses_uses_last_nonempty_update` checks Codex wire effort against route attempts. Agreement with the persisted Codex ledger effort remains for subscription acceptance. |
| `codex_backend_test.go` | `TestCodexOwnModelRecordedAsCodexAccount` | Preserve Codex account attribution, usage and host formatting on a native call. | `assembly::codex_turns::production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger` |
| `codex_backend_test.go` | `TestCodexOwnModelTraced` | The sole native call and finished trace share a nonzero route ID. | Service, Filter |
| `codex_backend_test.go` | `TestCodexOwnRelayAnswersNoLead` | Keep a relay response out of a native lead's answering history. | Service, Routing |
| `codex_backend_test.go` | `TestCodexOwnSignInKeepsItsMaskingTime` | Keep identical masking time in the trace and record. | T5-1, Service |
| `codex_backend_test.go` | `TestCodexServedNamesTheAccountThatSigned` | Derive the account from sign-in evidence, leaving it absent for a key. | `assembly::codex_turns` pins the signing workspace and checks the persisted account label. The OpenAI key case checks the empty label. |
| `codex_backend_test.go` | `TestRenamedProviderAnsweredItsLead` | Resolve a historical answering key after a provider rename. | Catalog, Routing |
| `codex_memory_test.go` | `TestCodexMemoryCallsGoWhereItsTurnsGo` | Send memory consolidation to the conversation's provider and reject unsupported standalone calls. | T4-1 (Codex client extras), Routing |
| `codex_plugin_agent_test.go` | `TestCodexPluginForClaudeCodeIsCodex` | Name the originating Codex agent on turns from a Claude plugin. | T4-1 and T4-2 client acceptance. Verify that turns from the Codex plugin for Claude Code are attributed to Codex in usage records. |
| `codex_predictions_test.go` | `TestCodexPredictionsSetting` | Record prediction calls with the provider and purpose selected by settings. | T4-1 (Codex client extras), Service |
| `codex_predictions_test.go` | `TestNoPrediction` | A failed prediction has an explicit error and purpose even when the client gets a null suggestion. | T4-1 (Codex client extras), Service |
| `codex_side_test.go` | `TestCodexSideTurnsOnThePickedModel` | Title, description and summary calls follow the selected side model and retain their kinds. | T4-1 (Codex client extras), Service |
| `codex_socket_keep_test.go` | `TestCodexSocketRowCountsWhatTheSocketSent` | Each socket row counts only the bytes actually sent, including a small delta. | 3, Service, Fields |
| `codex_stream_cut_test.go` | `TestCodexStreamCutToldTheClient` | A truncated native stream produces one 502 with an endpoint and diagnostic. | Socket tests cover upstream cuts. `assembly::codex_turns::disconnect_after_output_never_replays_and_reopens_one_ledger_attempt` covers downstream cancellation with one 499. The exact upstream 502 ledger assertion remains with Service. |
| `codex_titles_test.go` | `TestCodexDescriptionsSetting` | Record description calls under the selected provider and purpose. | T4-1 (Codex client extras), Service |
| `codex_titles_test.go` | `TestCodexTitleOnMagpieProvider` | Preserve the title failure while returning empty text. | T4-1 (Codex client extras), Service |
| `codex_titles_test.go` | `TestCodexTitlesSetting` | Title purposes and providers reflect title settings and reconsiderations. | T4-1 (Codex client extras), Service |
| `codex_titles_test.go` | `TestNoDescription` | Keep the reason for a failed description call despite returning no text. | T4-1 (Codex client extras), Service |
| `codex_usage_only_test.go` | `TestCodexUsageOnlyCatalog` | Model lists, spawning and cache tags react to a usage-only catalog. | T4-1 client acceptance. Verify that switching to a usage-only Codex catalog updates the client model list, spawn choices and cache tags. |
| `continuation_test.go` | `TestStreamCutUsageSumsTries` | Continuation adds two prompt counts into 18 input and four output tokens. | Protocol, Service |
| `conversations_test.go` | `TestGatewayConversationClientRequestPrefixedSession` | Record two real client turns with a request-prefixed session and keep a transcript. | Sessions, Service |
| `decide_test.go` | `TestJevPicksTheIntent` | Identify internal classifier usage by routing purpose and agent. | Routing, Service |
| `decide_test.go` | `TestSystemOneRoutesByPrefix` | Attribute a System One decision to the selected provider, model and session. | Routing, T4-5 |
| `deferred_usage_test.go` | `TestChatDecoderKeepsDeferredUsage` | The chat decoder keeps current prompt and deferred counters separate. | Protocol |
| `deferred_usage_test.go` | `TestChatDecoderKeepsDeferredUsageWithNoOwn` | A deferred-only chunk still emits one usage event. | Protocol |
| `deferred_usage_test.go` | `TestDeferredUsageIsBilledNotPrompt` | Include deferred work in billing without inflating the current prompt. | Tier and Billing use finalized counters. Protocol separates deferred work from the current prompt. |
| `deferred_usage_test.go` | `TestDeferredUsageThroughTheGateway` | Record and export billed totals once and omit the deferred extension on Messages. | Protocol, Service, T4-5 |
| `deferred_usage_test.go` | `TestNoDeferredUsageAsBefore` | An absent deferred block leaves a single unchanged route entry. | Protocol |
| `deferred_usage_test.go` | `TestSniffChatDeferredUsage` | Decode a separate deferred usage block with input, output, cache read and write. | Protocol |
| `deferred_usage_test.go` | `TestTranslatedReplyTellsOwnUsageBillsDeferred` | Translated replies expose own usage and retain the deferred block for accounting. | Protocol, Service |
| `desktop_subagent_effort_test.go` | `TestDesktopSubagentEffortIndependentOfModel` | Keep subagent effort distinct from the parent's setting. | Service, T4-2 |
| `desktop_subagent_test.go` | `TestDesktopSubagentMoved` | Keep the original requested model, replacement model and both agent IDs. | Service, T4-2, Fields |
| `done_nospace_test.go` | `TestHangUpAfterStreamEndIsNotCanceled` | A disconnect after the stream ends leaves a successful row with 31 output tokens. | Protocol, Service |
| `dsh_marks_test.go` | `TestDshMarksOnEveryRoute` | Each route keeps the native session and purpose without forwarding private harness headers. | Service |
| `dsh_marks_test.go` | `TestDshMarksSessionAndCompaction` | DeepSeek session markers and compaction purposes stay local. | Service |
| `effort_test.go` | `TestTraceRecordsTheEffortSent` | The trace and saved effort reflect what was sent. Group model variants by effort. | Service, Sessions |
| `embeddings_test.go` | `TestEmbeddingsGoToTheModelsProvider` | Record the embeddings operation, provider, model, original request, five tokens and success. | T4-5, Service |
| `first_token_test.go` | `TestGroupFirstTokenFailsOver` | Fail over at the first-token deadline, preserve sent and TTFT ordering and accept an in-time response. | Routing, Service |
| `flat_model_test.go` | `TestFlatModelIDsReachTheirProvider` | Resolve flat IDs to the provider, model and original qualified request. | Catalog, Service |
| `gateway_test.go` | `TestUsagePromptCountsCacheWrites` | Prompt and total counts include cache creation exactly once. | Protocol, Totals for separate fields |
| `held_speed_test.go` | `TestJohnsRowsTellNoSpeed` | The reference held windows all produce zero decode time. | End, Reason for burst rules |
| `held_speed_test.go` | `TestKimiHeldBurstAtJohnsTimes` | At sampled burst timings, token and duration eligibility match the reference cases. | Service, End, Reason |
| `held_speed_test.go` | `TestKimiHeldBurstTellsNoSpeed` | A held Kimi burst cannot produce a measured speed. | Service, End |
| `history_test.go` | `TestHistoryKeepsSessionAndTokenTiers` | Stored route history preserves the session and separate input, output, read and write counters. | Routing. Route history has a separate format. |
| `history_test.go` | `TestRouteUsageCompactAndLegacyJSON` | Load old route usage JSON and write its compact representation. | Routing. Separate file format. |
| `hub_roots_test.go` | `TestHubRowNamesTheImageModel` | Record the hub image tool's provider and model without assigning one to a file tool. | MCP |
| `key_accounts_test.go` | `TestGatewayKeyAccountsHoldAKey` | Honor the key's account restriction before routing. | Service |
| `key_limit_test.go` | `TestKeyLimitCalendarReset` | Calendar limits restart at the expected month boundary. | Boundary, Policy, Windows. Service persists resets. |
| `key_limit_test.go` | `TestKeyLimitDaysCycleAndReset` | Cycle and manually reset day limits without double charging. | Boundary, Policy, Windows, Processes. Service persists cycle anchors. |
| `key_limit_test.go` | `TestKeyLimitHoldsParallelRequests` | Bound concurrent spending and clear all reservations. | Key burst, Settlement, Processes. Service handles upstream calls. |
| `key_limit_test.go` | `TestKeyLimitHoursCycle` | An hourly cycle expires at the specified elapsed hour. | Boundary, Policy. Service exposes the status and persists anchors. |
| `key_limit_test.go` | `TestKeyLimitRefusesBeforeUpstream` | Refuse a spent key before contacting upstream and report the weekly balance. | Windows, Spend, Refusal. Service handles preflight, identity, status and headers. |
| `key_limit_test.go` | `TestKeyLimitReservationsStayInTheirWindow` | Keep active reservations in their original windows and reject excess work. | Windows, Late completion, Key burst for in-flight isolation and admission. |
| `key_limit_test.go` | `TestKeyLimitSeveralLimits` | Return the limiting reset time across multiple windows. | Windows, Policy, Settlement. Service exposes balances. |
| `key_limit_test.go` | `TestKeyLimitWindowResets` | Reset a key at its window boundary. | Boundary, Windows. Service supplies the request clock. |
| `key_limit_test.go` | `TestKeyLimitWindowsThatStartTogetherCountACallOnce` | Account for four calls and 400 tokens once across coincident windows. | Windows and Spend for one charge across coincident starts. |
| `key_limit_test.go` | `TestKeyModelLimitHoldsGeminiCallsAtOnce` | Admit only three simultaneous Gemini calls under a model limit. | Key burst checks three of ten admissions at 700 tokens. Service extracts the Gemini path model. |
| `key_models_test.go` | `TestGatewayKeyModelsHoldAKey` | Enforce model restrictions across fallback attempts. | Service, Routing |
| `key_page_test.go` | `TestKeyPageTellsAKeyItsOwn` | Show a key its own models and its own allowance, including 70 spent tokens. | Spend, Windows, Scope. Service scopes and formats the key page. |
| `key_usage_test.go` | `TestImageUsageNamesTheKey` | Name the provider key for an image generation request. | Service, T4-5 |
| `key_usage_test.go` | `TestUsageNamesTheKeyThatAnswered` | Keep the answering provider key identifier without saving raw key material. | Service, Fields |
| `lane_usage_test.go` | `TestQueueRefusalIsInTheUsageLedger` | A queue refusal creates exactly one recent and one rejected 429 entry. | Service, Routing, Exclusions |
| `lane_usage_test.go` | `TestUnknownModelRefusalIsInTheUsageLedger` | An unknown model refusal appears as rejected in usage. | Service, Exclusions |
| `local_id_plugin_test.go` | `TestLocalModelIDAtAPlugin` | Keep the local model ID while using the plugin's own wire model. | `home_is_exact_and_saved_order_and_limits_survive_real_publication` resolves catalog ID `demo-b` to plugin native ID `native-b`. Using the native ID on the wire while retaining the configured local ID in usage remains for subscription acceptance. |
| `local_id_test.go` | `TestLocalModelIDOnEveryRoute` | Keep local and served names distinct across routes and enforce key selection. | Catalog, Service |
| `loop_guard_test.go` | `TestReasoningLoopIsAskedAgain` | A successful retry after a reasoning loop has two attempts and no final error. | Totals, Routing, Service |
| `mcp_calls_test.go` | `TestMCPCallCountsInNoKeyLimit` | Keep the caller ID while spending no key allowance on a tool call. | Spend, Exclusions. MCP supplies the source classification. |
| `mcp_calls_test.go` | `TestMCPCalledFromStdioIsARow` | Identify stdio activity and preserve duration and failure text. | MCP |
| `mcp_calls_test.go` | `TestMCPGenerationResultNamesTheJobsModel` | Attribute result polling to the model used by the underlying job. | MCP |
| `mcp_calls_test.go` | `TestMCPHubCallIsARequestRow` | Keep hub server, agent and error while excluding private titles. | MCP |
| `mcp_calls_test.go` | `TestMCPSearchCallIsARequestRow` | Log search tool metadata without the search text. | MCP |
| `mcp_calls_test.go` | `TestMCPToolCallFailureIsKept` | Retain the failed tool and its specific error. | MCP |
| `mcp_calls_test.go` | `TestMCPToolCallIsARequestRow` | Keep a tool call's metadata and exclude secrets and tool activity from model usage. | MCP, Exclusions |
| `otel_test.go` | `TestOTelClaudeMainAndChildDedupRetainsHelper` | Deduplicate main and child telemetry while keeping helper tokens and all three local rows. | T4-5, Sessions |
| `otel_test.go` | `TestOTelSessionDedupOnlyUnkeyedLoopback` | Deduplicate only unkeyed loopback telemetry and retain the full local ledger. | T4-5, Sessions |
| `otel_test.go` | `TestOTelWaterfallIncludesUnbilledFallback` | Show an unbilled fallback in tracing but write one record with ten input tokens. | T4-5, Service |
| `plan_credits_test.go` | `TestPlanCreditsReachTheLedger` | Credits survive when present and remain absent otherwise. | Fields, Defaults, Totals. Protocol for extraction. |
| `plugin_grok_parity_test.go` | `TestGrokPluginNonStreamKeepsHostedTools` | Preserve hosted tool details and record 50 input and seven output tokens. | Preservation of Grok hosted-tool details and ledger counts of 50 input and seven output tokens on a nonstreaming plugin call remains for subscription acceptance. |
| `provider_budget_test.go` | `TestBudgetHoldsEmbeddings` | A spent provider refuses embeddings before sending another call. | Spend for a spent provider. T4-5 and Routing apply it to embeddings. |
| `provider_budget_test.go` | `TestBudgetHoldsParallelRequests` | Bound parallel spend and release all reservations. | Provider burst, Settlement for the mean hold and release. |
| `provider_budget_test.go` | `TestBudgetPassesTheProviderOver` | Skip a spent provider while allowing eligible calls. | Spend, Provider burst, Windows. Routing skips providers. Catalog and Service supply the saved USD cap and currency wording. |
| `provider_budget_test.go` | `TestBudgetRenews` | A provider becomes eligible again after its deadline. | Boundary, Provider burst. Routing handles eligibility after renewal. |
| `provider_budget_test.go` | `TestBudgetUnreadableLogHolds` | An unreadable ledger holds a budgeted provider before network access. | Refusal, Corrupt. Routing handles the failed provider before any network call. |
| `reasoning_speed_fallback_test.go` | `TestSummaryAfterEndpointFallbackStaysHidden` | A hidden summary after endpoint fallback produces no decode sample. | Reason, Service |
| `reasoning_speed_test.go` | `TestCodexBackendHiddenReasoningWithoutCount` | Hidden Codex reasoning without token counts is still untimed. | `reasoning_speed_requires_a_visible_answer_or_paced_reasoning` checks that a record with hidden reasoning and zero reasoning tokens has no decode window. Producing that record from a native Codex response with no reasoning count remains for subscription acceptance. |
| `reasoning_speed_test.go` | `TestEncryptedReasoningWithoutTokenDetails` | Encrypted reasoning marks the turn hidden even without token details. | Protocol, Service |
| `reasoning_speed_test.go` | `TestGeminiSummaryWithoutThoughtCount` | A Gemini summary with or without thought counts cannot establish first reasoning. | Protocol, Service |
| `reasoning_speed_test.go` | `TestHiddenReasoningThroughTranslation` | Hidden reasoning survives translation with no timed start or decode sample. | Reason, Protocol, Service |
| `reasoning_speed_test.go` | `TestLiveVisibleReasoningFixture` | Visible fixture events fix the paced reasoning start. | Service |
| `reasoning_speed_test.go` | `TestMixedRedactedReasoning` | Mixed redacted thoughts produce no usable reasoning interval. | Reason, Service |
| `reasoning_speed_test.go` | `TestMultipleVisibleReasoningBlocks` | Multiple visible thought blocks retain the first start. | Service |
| `reasoning_speed_test.go` | `TestReasoningPacingEdges` | Visible reasoning needs enough paced evidence around each boundary. | Service |
| `reasoning_speed_test.go` | `TestReasoningSpeedEvidence` | Recognize which protocols supply paced, visible reasoning. | Protocol, Service |
| `reasoning_speed_test.go` | `TestReasoningSpeedThroughGateway` | An eligible reasoning-only stream has a first reasoning time and no first text time. | Reason, Service |
| `reasoning_speed_test.go` | `TestResponsesToolWithoutReasoningStillTimed` | A tool-only Responses stream without reasoning still measures ten tokens. | End for plain samples, Service |
| `reasoning_speed_test.go` | `TestSlowReleasedReasoningIsUntimed` | Slowly released held reasoning cannot qualify for speed. | Reason, Service |
| `reasoning_speed_test.go` | `TestSpeedEndsWithTheReply` | A post-reply save delays the handler without inflating duration or decode rate. | Queue, End. Actual handler in Service. |
| `reasoning_uncounted_test.go` | `TestStreamedReasoningWithoutCount` | Hidden-state evidence without counts agrees across streams, routes, recent calls and timing. | Reason, Service |
| `redact_phase_test.go` | `TestMaskingIsAPhaseWithItsTime` | Masking is timed separately and agrees in the trace and ledger. | Service, T5-1 |
| `redact_phase_test.go` | `TestMaskingTimeKeptWhenOwnIsUnknown` | Preserve masking time when total internal time is unknown. | Service, T5-1 |
| `redact_phase_test.go` | `TestNoMaskingNoMaskingTime` | A turn without masking has zero masking time. | Service, T5-1 |
| `refusal_accounts_test.go` | `TestClaudeRefusalMovesToNextKey` | Keep two distinct provider keys across a Claude refusal and successful retry. | Routing, Service |
| `refusal_test.go` | `TestRefusalFailsOverToTheNextMember` | Attribute refusal and answer counters to the right provider with the same route ID. | Routing, Service, Totals |
| `refusal_test.go` | `TestRefusalWithNobodyLeftIsAnError` | A final refusal has one failed 400 row with all cache reads intact. | Routing, Service |
| `relay_stop_test.go` | `TestRelayStopReasonRecorded` | Retain the upstream tool-call stop reason. | Filter, Service |
| `remote_group_served_test.go` | `TestRemoteMagpieGroupHistory` | The routed flag survives in history and its first attempt. | Routing, Service |
| `remote_group_served_test.go` | `TestRemoteMagpieGroupLedgerRow` | A remote group row is marked routed without a swap. | Catalog, View. Models retains the pick. |
| `remote_group_served_test.go` | `TestRemoteMagpieGroupNotSwapped` | Remote group routing preserves model identity and does not flag a swap. | Catalog, Service |
| `remote_magpie_agent_test.go` | `TestLastSeenNotVia` | Remote-only calls leave the local last-seen time unchanged. | Service |
| `remote_magpie_agent_test.go` | `TestRemoteMagpieAgent` | Keep remote agent and via distinct and prevent header leaks. | Catalog, Service |
| `remote_magpie_apis_test.go` | `TestRemoteMagpieRetrieval` | Remote retrieval records both calls with correct agent and via. | Service, T4-5 |
| `remote_magpie_apis_test.go` | `TestRemoteMagpieSystemOne` | Remote decisions retain requesting agent, via and session. | Service, T4-5 |
| `remote_magpie_prices_test.go` | `TestRemoteMagpiePrices` | Remote and local price rules produce the expected individual costs. | Catalog owns remote tariffs. Tier consumes the returned rates. |
| `remote_magpie_session_test.go` | `TestRemoteMagpieKeepsTheSession` | Keep remote routing and native session IDs separate and strip private headers before forwarding. | Service, Fields |
| `reqlog_test.go` | `TestAnsweredRequestKeepsItsIDAndEndpoint` | Keep response ID, request ID and endpoint distinct on success. | Service, Fields |
| `reqlog_test.go` | `TestClaudeAnswerKeepsClaudeCodesRequestID` | Preserve Claude's request ID and omit an error type on success. | `record_keeps_every_legacy_field_without_body_or_management_ids` checks storage of a supplied request ID. Capturing Claude Code's request ID and omitting the error type on success remain for subscription acceptance. |
| `reqlog_test.go` | `TestClaudeFailureKeepsClaudeCodesStatus` | Propagate Claude's 529 and server error type. | `first_event_error_is_not_a_success` checks HTTP 529 normalization for a streamed overload. Preserving Claude Code's original 529 and recording its server error type remain for subscription acceptance. |
| `reqlog_test.go` | `TestErrorType` | Derive the correct vendor error type from each body shape. | Protocol |
| `reqlog_test.go` | `TestFailedRequestKeepsWhatTheVendorSaid` | Preserve upstream 429 message, type, request ID and endpoint. | Service, Fields |
| `reqlog_test.go` | `TestTurnedAwayRequestIsLogged` | Store an unknown-model rejection with status, request and endpoint. | Service, Exclusions |
| `response_id_test.go` | `TestEncoderUsageKeepsActualClientResponseID` | Client-visible response ID and header request ID remain distinct after translation. | Protocol, Fields |
| `response_id_test.go` | `TestGatewayPersistsTranslatedClientResponseID` | Persist the translated response ID exactly as delivered to the client. | Service, Protocol, Filter |
| `response_id_test.go` | `TestSnifferResponseIDIgnoresItemIDs` | Never mistake item IDs for a response ID. | Protocol |
| `responses_cache_write_test.go` | `TestResponsesUsageCacheWrite` | Read and re-emit cache creation across Responses shapes. | Protocol |
| `retried_usage_test.go` | `TestRetriedRequestCountsOnce` | Count a retried call once, keep earlier usage and distinguish a final failed single try. | Totals, Service, Routing |
| `sealed_lead_record_test.go` | `TestSealedTaskLogDoesNotOpenItToAnotherProvider` | Lead history cannot authorize an unrelated provider to open a sealed subagent task. | Service, Routing |
| `search_api_log_test.go` | `TestOwnSearchIsLogged` | Log the native search agent, vendor and purpose with accurate success and failure states. | T4-5 |
| `search_api_log_test.go` | `TestSearchAPIAsksAreLogged` | Retain search failures and provider key identity without leaking search terms or counting model calls. | T4-5, Exclusions |
| `search_api_log_test.go` | `TestSearchAPIFailureKeepsNoURL` | Keep the failing search host without URL parameters or secrets. | T4-5 |
| `search_native_test.go` | `TestOwnProviderSearchesAreLogged` | Log vendor search metadata without the query or an extra record for an ordinary call. | T4-5 |
| `sent_split_test.go` | `TestSentTellsMagpieFromEarlierTries` | Separate earlier tries and queue time from own time before send and TTFT. | Routing, Service, Fields |
| `sent_split_test.go` | `TestSplitSent` | Apportion send time across internal, retry and wait intervals. | Routing, Service |
| `served_test.go` | `TestCodexOwnModelServedTraced` | Keep native served model and swap classification in route and attempt. | `actual_vendor_name_is_recorded_before_public_naming` checks that the route result and ledger carry the vendor name on Chat calls. Native Codex served-name and swap classification in the route and its attempt remain for subscription acceptance. |
| `served_test.go` | `TestServedModelRecorded` | Keep requested, attempted and served names across trace, recent activity and the ledger. | Fields, Service |
| `served_test.go` | `TestServedModelUnnamed` | An unnamed answer leaves served empty and triggers no swap. | Defaults, Catalog, Service |
| `served_test.go` | `TestSniffServedModel` | Read the served model from a reply. | Protocol |
| `served_test.go` | `TestSwappedModel` | Distinguish a swap from equivalent model spellings. | Catalog |
| `sniff_test.go` | `TestSniffAnthropicStream` | Keep Anthropic stream counts and response ID. | Protocol |
| `sniff_test.go` | `TestSniffChatStreamSplitAcrossWrites` | Parse cached and reasoning counts across fragmented Chat writes. | Protocol |
| `sniff_test.go` | `TestSniffGeminiUsage` | Split Gemini prompt, cache, output, reasoning and served model. | Protocol |
| `sniff_test.go` | `TestSniffResponsesJSON` | Extract Responses counts and ID, including the shorter form. | Protocol |
| `sniff_test.go` | `TestSniffResponsesMultilineAndUnterminatedSSE` | Handle multiline and unterminated Responses events without losing usage. | Protocol |
| `sniff_test.go` | `TestSniffSingleNewlineEvents` | Recover usage from events separated by one newline. | Protocol |
| `speed_test.go` | `TestSpeedFirstGroupSendsTheFastestLately` | Choose the fastest recently measured route. | Routing |
| `speed_test.go` | `TestSpeedFirstProbeSkipsKeptConversations` | Exclude cache-pinned conversations from speed probing. | Routing |
| `speed_test.go` | `TestSpeedFirstTriesTheOthersWhenNoneIsMeasured` | Probe the other members periodically when all lack samples. | Routing |
| `speed_test.go` | `TestSpeedLatelyDecaysAndGoesStale` | Recent routing speed decays and expires. A lone TTFT can exist without a pace. | Routing. Speed covers the separate accumulators. |
| `stream_accounting_test.go` | `TestNativeStreamFailureAccounting` | Keep a native stream's failure type and message even when the HTTP status is 200. | Service, Totals |
| `stream_accounting_test.go` | `TestStreamFailureAccounting` | Failure messages and request counts agree across trace, recent activity and ledger. | Service, Totals |
| `stream_frame_status_test.go` | `TestRelayStreamErrorFrameNamesItsStatusInWords` | Preserve a 503 named in the error while leaving successful controls alone. | Protocol, Service |
| `stream_frame_status_test.go` | `TestRelayStreamErrorFrameSaysItsStatus` | An error frame can report 504 after a 200 header. | Protocol, Service |
| `systemone_key_usage_test.go` | `TestSystemOneUsageNamesProviderKey` | System One names the actual provider key on success and failure. | Service, T4-5 |
| `systemone_key_usage_test.go` | `TestSystemOneWithoutProviderKeyStaysUnattributed` | Do not invent attribution for keyless System One. | Service, T4-5 |
| `thirdparty_app_test.go` | `TestThirdPartyAppIsCountedAsItself` | Attribute the third-party application to its own agent. | Service, Groups |
| `tier_accounts_test.go` | `TestCodexFastForOtherAgents` | An explicit fast choice changes the selected attempt for other agents. | `codex_fast_for_claude_and_opencode_and_messages_speed` and `other_agent_control`. |
| `tier_accounts_test.go` | `TestFastPickKeepsTheClientsUltrafast` | Preserve the requested ultrafast tier and handle a priority fallback. | `fast_pick_preserves_an_explicit_ultra_in_responses_and_chat`, `no_eligible_account`, `exhausted_eligible_account`. |
| `tier_accounts_test.go` | `TestTierRecordedPerTry` | Keep asked, sent and served tiers through attempts, records and CSV. | `records_asked_sent_and_reported_tiers_for_each_try` checks trace and ledger fields per attempt. See Fields and CSV for export. |
| `tier_accounts_test.go` | `TestUltraPickSentUltrafast` | Send ultrafast only for the selected ultra model. | `ultra_pick_crosses_protocols_and_can_switch_back_or_off`, `group_fast_is_independent_of_exact_agent_and_model_picks`. |
| `tier_accounts_test.go` | `TestUltrafastGoesToAnAccountOfferingIt` | Select an account supporting ultrafast. | `native_codex_and_responses_prefer_the_second_seat_only_for_ultra` and `explicit_pin_and_account_restricted_key_stay_on_the_granted_seat` check preference and eligibility. |
| `tier_chatgpt_test.go` | `TestChatGPTBackendTierUnknown` | A ChatGPT backend may leave served tier unknown even after sending priority. | `records_asked_sent_and_reported_tiers_for_each_try` checks that a fallback sent at `priority` with no reported tier stays unknown in both the trace and ledger. |
| `tier_chatgpt_test.go` | `TestOpenAIAPITierKept` | Preserve reported OpenAI tier across session route and call. | Fields, Service |
| `tier_record_test.go` | `TestUpstreamTierShapes` | Read the tier from different upstream body shapes and streamed usage. | Protocol |
| `tool_loop_test.go` | `TestToolLoopIsStoppedOnEveryProtocol` | A rejected tool loop records the session, provider and reason on every protocol. | Routing, Service, Exclusions |
| `trace_test.go` | `TestTraceTellsTheRoute` | Use one nonzero route identifier across trace and ledger and count reroutes correctly. | Service, Filter |
| `traffic_test.go` | `TestTrafficCountsAStreamAsItFlows` | A stream updates traffic before completion. | Service. Only completed calls enter the ledger. |
| `traffic_test.go` | `TestTrafficCountsWhatRowsCount` | Live byte counts equal the stored upload and download lengths. | Totals, Service |
| `traffic_test.go` | `TestTrafficCountsWhatTheSocketSent` | Count socket deltas and fallback POST bodies exactly once. | 3, Service, Totals |
| `transcribe_test.go` | `TestTranscriptionGoesToTheModelsProvider` | Record a transcription's operation, provider, models, 14 input and seven output tokens. | T4-5, Service |
| `ttft_test.go` | `TestBurstTellsNoSpeed` | Bursts lack speed while a steady stream has a measured interval. | End, Service |
| `ttft_test.go` | `TestCodexBackendBurstTellsNoSpeed` | Keep Codex burst TTFT but discard its decode window. | `finish_freezes_elapsed_and_excludes_bursts` checks decode-window exclusion on records with supplied TTFT. Retaining measured TTFT while excluding the decode window on a native Codex burst remains for subscription acceptance. |
| `ttft_test.go` | `TestCodexBackendTimesFirstToken` | Codex native streaming records first token and first text. | `stream_timing_reaches_the_trace_and_the_final_accounting_row` checks TTFT and first-text timing on a Chat stream and matches TTFT across the ledger and trace. Native Codex streaming measurement remains for subscription acceptance. |
| `ttft_test.go` | `TestFirstTokenKinds` | Distinguish first content and first text for different event types. | Protocol, Service |
| `ttft_test.go` | `TestGroupFailoverTimesEachTry` | Time each failover attempt separately and preserve the failed status. | Routing, Service. Filter stores attempt detail. |
| `ttft_test.go` | `TestUsageKeepsTimeToFirstToken` | For paced native and translated streams, TTFT precedes text and agrees across route, usage and recent calls even with a late reader. | Service, Protocol. Speed for stored samples. |
| `ttft_test.go` | `TestUsageLeavesTTFTOfAWholeReply` | A whole reply keeps output tokens but has no TTFT or first text. | End, Service |
| `upbytes_test.go` | `TestCodexOwnTurnKeepsUpBytes` | Count compressed Codex bytes and record the original uncompressed length. | `production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger` checks zstd on the Codex wire and `account_headers_and_body` checks the decompressed body against the retained plain body. Ledger counts matching both actual lengths remain for subscription acceptance. |
| `upbytes_test.go` | `TestLedgerCountsATrysSecondAsk` | A second ask within one try also contributes upstream bytes. | Service, Totals |
| `upbytes_test.go` | `TestLedgerKeepsDownBytes` | Count delivered bytes across retries for whole and streaming answers. | Service, Totals |
| `upbytes_test.go` | `TestLedgerKeepsUpBytes` | Account for the actual size of each upstream request across retries. | Totals, Service |
| `upparts_test.go` | `TestLedgerKeepsUpParts` | Keep the measured parts and wire size with their route. | Fields, Filter, Totals, Service |
| `upparts_test.go` | `TestPromptKnowsWhatItsBytesWere` | Recognize files, system text and other parts of a prompt. | Service |
| `upparts_test.go` | `TestUpPartsScaleToTheWire` | Scale measured components to bytes on the wire. Skip unsuitable inputs. | Service |
| `upstream_test.go` | `TestClinePassUpstreamRecorded` | Keep Cline's reported provider through route and ledger. | Service, Fields |
| `upstream_test.go` | `TestUpstreamOf` | Extract the vendor from each response shape. | Protocol |
| `upstream_test.go` | `TestUpstreamOfClinePass` | Recover Cline's final provider from a whole or last event. | Protocol |
| `upstream_test.go` | `TestUpstreamRecorded` | Retain the upstream vendor in route, recent call and ledger. | Fields, Service |
| `usage_api_test.go` | `TestUsageOverGateway` | Three rows, two keys and one child. Check path hiding, denial without credentials and isolation of a limited caller even under a conflicting filter. | Filter, Groups, Fields for inputs. Service must enforce access. |
| `usage_cache_agent_test.go` | `TestAgentReadsCacheTokensOnEveryRoute` | Report cache reads, writes and prompt totals correctly to clients across protocols. | Protocol |
| `usage_cache_agent_test.go` | `TestMayMendUsageOnlyOtherNames` | Repair alternate names only when necessary, including nested cached tokens. | Protocol |
| `usage_cache_agent_test.go` | `TestOpenAIUsageLeavesOpenAIsAlone` | Leave conforming OpenAI usage unchanged. | Protocol |
| `usage_cache_agent_test.go` | `TestPluginAgentReadsCacheTokens` | Return accurate cache and prompt counts for plugin routes. | `Pi snapshots prompt and output separately, replays thought signatures only to the selected account and model` checks streamed input, cache reads and cache writes from the Pi adapter. Those counts through the routed plugin response remain for subscription acceptance. |
| `usage_cache_partial_test.go` | `TestCachePartialUpdateMatrix` | Check partial cache updates in bridge, continuation and search paths. | Protocol |
| `usage_cache_partial_test.go` | `TestCacheZeroFilledPartialUpdateOmitsSplit` | Suppress an unknown TTL split after a partial update, retaining a known zero. | Protocol |
| `usage_cache_rounds_test.go` | `TestClaudeInternalMessagesKeepCacheWrites` | Internal Claude messages keep earlier writes and yield one answer. | `usage_includes_early_cache_counts_and_ignores_late_padding` checks that Messages translation retains early cache writes and `interactive_mcp_before_transcript_delivers_the_tool_once` checks a single final bridge answer after a tool result. Preserving cache writes across Claude Code's internal messages remains for subscription acceptance. |
| `usage_cache_rounds_test.go` | `TestStreamCutZeroCacheSplitKeepsWrites` | Zero split from a continuation leaves the earlier writes intact. | Protocol, Service |
| `usage_cache_split_test.go` | `TestAnthropicCacheSplitPresence` | Keep present and absent TTL splits distinct across output-only updates. | Protocol |
| `usage_cache_split_test.go` | `TestAnthropicCacheSplitUnreportedDeltaKeepsHour` | Keep 35 hourly tokens among 60 writes when a delta omits its split. | Protocol |
| `usage_cache_split_test.go` | `TestAnthropicCacheSplitUpdatesAndTotals` | Merge partial splits and correct total writes while retaining hourly writes. | Protocol |
| `usage_cache_split_test.go` | `TestAnthropicCacheSplitZeroDeltaKeepsEarlierRound` | A zero delta leaves 50 writes across rounds. | Protocol |
| `usage_cache_split_test.go` | `TestAnthropicCacheSplitZeroDeltaKeepsWrites` | A zero delta preserves 30 earlier writes. | Protocol |
| `usage_cache_split_test.go` | `TestOtherUsageDoesNotInventAnthropicSplit` | Leave other protocols' absent TTL splits unspecified. | Protocol |
| `usage_cache_test.go` | `TestClaudeSubscriptionUsageKeepsCacheTokens` | Claude subscription calls keep cache counters in the usage record. | `bridge_uses_the_admitted_account_and_reopens_usage_after_stream_and_whole` checks ledger cache reads and writes for both buffered and streaming bridge replies from a stand-in CLI. Live Claude Code cache reporting remains for subscription acceptance. |
| `usage_cache_test.go` | `TestPluginUsageRecordsCacheTokens` | Plugin routes keep cache counters for both whole and streaming replies. | `gateway_lists_pins_and_bills_then_pins_only_the_open_stream_across_reload` checks stored input and output counts for plugin replies and `Pi snapshots prompt and output separately, replays thought signatures only to the selected account and model` checks streamed adapter cache fields. Ledger cache counts from completed buffered and streaming plugin replies remain for subscription acceptance. |
| `usage_cache_test.go` | `TestUsageRecordsCacheTokensOnEveryRoute` | Native and translated routes log the proper cache counters. | Protocol, Service, Fields |
| `usage_cache_zero_split_test.go` | `TestProbe1717BridgeTotalZeroSplit` | A zero split on the bridge retains 15 hourly writes. | `attempt_counters_merge_without_counting_the_cache_twice` checks that a later zero hourly split preserves an earlier nonzero hourly count in Messages accumulation. Preserving the observed 15 hourly writes on the Claude Code bridge remains for subscription acceptance. |
| `usage_cache_zero_split_test.go` | `TestProbe1717ContinuationTotalZeroSplit` | A zero split on continuation retains 15 hourly writes. | Protocol |
| `usage_cache_zero_split_test.go` | `TestProbe1717SearchTotalZeroSplit` | A zero split on search retains 15 hourly writes. | Protocol, T4-5 |
| `usage_ingest_test.go` | `TestUsageIngest` | Validate per-row accepted and skipped results and deduplicate repeated IDs. | Validation, Replay, Billing. Service handles transport and filters. |
| `usage_ingest_test.go` | `TestUsageIngestAccess` | Apply reporter network and credential checks. | Service only. D10 checks the network and credentials before parsing. |
| `usage_ingest_test.go` | `TestUsageIngestBackfill` | Accept a 5,000-row backfill and preserve indexes and per-row results. | Backfill, Replay. Service checks the request and response envelopes. |
| `usage_ingest_test.go` | `TestUsageIngestConcurrent` | Parallel duplicate reports count each request once. | Concurrent reports, Replay. |
| `usage_ingest_test.go` | `TestUsageIngestTellsSpeed` | Accepted reports show the expected per-request decode windows. | Replay, End, Reason, Speed. Service builds per-request JSON. |
| `usage_ingest_test.go` | `TestUsageIngestTimesChecked` | Reject inconsistent time fields without writing any records and accept valid combinations. | Validation, Replay, Backfill for timing, validation order and rollback. |
| `usage_ingest_test.go` | `TestUsageIngestTouchesNoLimit` | Reporting a call spends no live allowance. | Spend, Replay. Routing keeps reported sessions out of live state. |
| `usage_ingest_test.go` | `TestUsageIngestValidation` | Invalid fields reject the batch and identify the bad field and row index. | Validation, Backfill. Service limits bytes before buffering and formats errors. |
| `vertex_test.go` | `TestVertexGeminiClients` | Preserve the client endpoint and Vertex token counts. | Catalog, Service |
| `vertex_test.go` | `TestVertexThoughtsApart` | Keep Vertex reasoning tokens inside output and separate thought text. | Protocol, Catalog, Service |
| `vertex_test.go` | `TestVertexUpstreamName` | Keep the requested endpoint distinct from Vertex's wire model and path. | Catalog, Service |
| `vision_wait_test.go` | `TestVisionLimitEndsASlowDescriber` | Log a vision wait timeout as 499 with the correct cancellation reason. | T4-5, Service |
| `wire_effort_test.go` | `TestTranslatedEffortLoggedAsSent` | Log translated wire effort and preserve the request's original effort on the route. | Protocol, Service |
| `wire_test.go` | `TestAntigravityEnvelopeIsNamedAsTheLedgerJudgesIt` | Use the Antigravity envelope variant for swap judgments. | `ledger_keeps_the_sent_model_when_the_reply_omits_its_version` checks that the Antigravity envelope experience matches the ledger upstream field. Swap classification based on that envelope experience remains for subscription acceptance. |
| `wire_test.go` | `TestUpstreamNameReachesTheVendorOnly` | Keep the local model on a row and the upstream alias in the answer. | Catalog, Fields |
| `wire_test.go` | `TestUpstreamNameReadTheSameByTheRouteAndTheLedger` | Judge the actually sent upstream name consistently in trace and ledger. | Catalog, Service |
| `wire_test.go` | `TestUpstreamWildcardNamesEachModel` | Apply wildcard mappings separately without false swaps. | Catalog, Service |
| `workbuddy_session_test.go` | `TestWorkBuddySessionThroughGateway` | Keep WorkBuddy's session in records and the latest route without leaking its headers. | Service, Sessions |
