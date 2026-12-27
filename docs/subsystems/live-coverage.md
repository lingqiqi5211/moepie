# Live gateway inputs and outbound transport

The serving listener does not start these workers yet. Run the `live*`,
`gateway_settings` and `catalog_*` integration tests and `cargo test --locked
-p moepie-server --lib` for the private DNS, route and schedule checks.

## Contracts

`Runtime::create(root, settings, clock)` is explicit initialization. Use
`Runtime::open(root, clock)` on an existing directory. Both block. The private
`v2/gateway.json` envelope contains `version`, `revision` and `settings`.
Only imports with an invalid global proxy add `legacy_proxy_hash`, the SHA-256
of the exact stored proxy string. This allows the unchanged proxy to survive a
reload or an unrelated edit. Requests that need it fail until the user repairs
it. Replacing the proxy through `GatewayFile::replace` removes the exception.
Version 1 retains the old setting names below. Only `port` is mirrored into
`settings.json`. A failed mirror returns `Discovery` after the private commit.
Retry with the current revision. A failed access read keeps the published
frame and prevents cold start if there is no previous frame.

| Consumer | Keys |
| --- | --- |
| 7-2 access | `lan`, `allowIPs`, `corsOrigins` |
| 7-4 listener and discovery | `port`, `lan` |
| 5d-5 attempts and groups | `retryAfterCap`, `refusalRetries`, `classifyTimeout`, `groupFirstToken`, `groupPatience`, `groupSink`, `fallback`, `busyLoad`, `memberModel`, `noLoopGuard` |
| Outbound | `proxy`, with per-key and provider overrides from the provider store |
| Assembly | `preferences` holds the 4b model maps including prices. `providerOffUntil` is a new map of temporary stops by provider id. A manual disable survives expiry. |

The provider, group and catalog files are under `v2`. `Runtime::pin()` retains
one generation and its connection handles per request or WebSocket turn.
`Live::current()` returns that generation alone. After an edit call
`Workers::changed()`. A one-second poll also checks file stamps and timed
stops. A minute check rereads content. Reload retries a concurrent edit up to
four times. A persistent failure is reported through `Workers::problems()`.
`Frame::skipped` lists the indices of isolated provider errors. A malformed
envelope, duplicate id or newer version prevents publication. A bad provider
listing leaves manual routes and scheduled discovery available. The poll tracks
both primary and backup files for listings and metadata. A listing recovered
from backup remains the previous model set for automatic inclusion. Its age
is ignored at the next scheduled check, subject to the normal retry limit
(the shorter of the refresh interval and 15 minutes). Explicitly disabled
refresh stays disabled. Account-only and decision-only listings have no
recurring fetch. On a regular check, the worker revalidates a damaged primary
and its backup under the writer lock, archives the damage and restores the
exact backup bytes. Before retrying a failed replacement, the worker reuses
an existing regular `.bad-YYYYMMDD-HHMMSS[-N]` copy of the same file with
identical bytes. Both ordinary state updates and backup restoration skip
unreadable historical copies and reuse a matching readable one. They tighten
Unix permissions without rewriting the copy.
If it cannot finish checking the directory within 65,536 entries, it leaves
the damaged primary in place. A concurrent repair or removal wins. A failed repair
leaves the warning visible and does not trigger a download.
Metadata falls back to a usable backup or bundled data.
A damaged primary is due at the next metadata check (five seconds after startup,
then hourly or on failure backoff). `Workers::problems()` combines assembly
errors, isolated rows, cache damage and failed saves without listing credentials
or request URLs. A clean poll clears read errors. A successful save clears the
corresponding write error. A different, fresh primary timestamp also clears a
listing or metadata save error. The retry delay alone cannot clear it. Listing
and provider write errors each occupy at most one entry per provider ID. The
next list check drops them for removed, disabled or temporarily stopped rows
and for ordinary providers with automatic refresh turned off. An initial-only
row also drops its save errors when it loses readiness or no longer needs
initial data. Each error tracks its own listing timestamp. A fresh external
replacement can clear either error, even when `providers.json` is still
unwritable. This warning tracks a missed addition for that listing, not
ongoing file health. The listing saved by a failed pair does not count as
an external repair.

While a provider save error is pending, the worker checks `providers.json`
once per beat. It tries the writer lock, parses the current file, checks both
replacement paths and syncs temporary files beside them. It clears the
settings warning when those checks pass, even during a long refresh interval.
This check leaves the settings and backup untouched. It cannot guarantee a
later rename or enough space for a full write.
On a coarse filesystem a same-size edit within one timestamp tick can escape
the cheap poll. Use `changed()` after saving to force a content read.

Each list request takes the current published settings. A reload that edits
other rows leaves the current request eligible to commit in the same pass.
A failed watcher read delays the next check by one second. A notification
sent during that delay remains pending, so publication can follow the save
without another fetch. The held-reply test edits an unrelated row while
`end` is in flight and checks that its first fetch still commits at 30s.
This agrees with 0.1.17 `provider/autolist.go` (`refreshDueLists`) for an
unchanged provider. Go walks the original rows. Rust checks the current row
before each request so it also observes a disable, removal or new endpoint.
A change to the fetched row itself before the save is a separate conflict.
The next attempt respects the shorter of its interval and 15 minutes.

After downloading a listing or metadata, the worker reloads disk inputs and
rejects a changed proxy
or shutdown. A listing also requires the same baseline timestamp and provider
revision, an enabled provider and an unexpired deadline. The update uses the
latest preferences and metadata. When the provider store cannot safely edit an
envelope with an isolated row, healthy listings still advance. The original
provider bytes stay intact. Matching private `.bad-N` files are reused even
across gaps in the numbering. Unix copies with broad permissions are secured.

The worker saves the listing and backup before changing provider models. A
failed cache write cannot reintroduce a manually removed model. Shutdown drains
an already started pair. These are separate atomic commits. An edit detected
before the save leaves the old baseline intact. A conflicting revision during
the provider write gets up to two local retries. Each reload uses the original
listing delta with the latest rules, preferences and metadata. A disabled or
temporarily stopped row, changed endpoints, changed proxy or replaced listing
blocks the retry. The worker also compares the preset, `modelsURL`, request
headers, authentication mode and ordered credentials (ID, secret, enabled
state, pause deadline, plan, protocol and effective proxy). A mismatch
blocks both additions and removals. The worker never rewinds the committed cache.

An isolated bad row, persistent write failure or exhausted retries can leave
a listing ahead of the provider file. The warning reports missed additions.
Fixing the file will not replay that delta. A crash between commits can also
lose additions. 3c must supply actual signed-in readiness
for `account_only` discovery because `ProviderSettings::ready` lacks that state.

`Workers::start` belongs to the serving listener. Register `ProbeHost` once and
call `shutdown().await` when it stops. Keep one `ProbeQueue` beside each
`RestTable` across listener restarts. Under the same short lock, delegate
`ProbeHost::due(now, slots)` to `queue.take(&mut table, now, slots)`, `cancel`
to `queue.cancel(key, until)` and `probed` to `table.probed`. The queue keeps
excess and cancelled claims until dispatch, expiry or replacement. Dispatch
and completion use `RestTable::awaiting_probe` to check the current claim.
Cancellation returns a claim once and preserves the backoff step. The loop
returns any claims above the slot limit to the host before starting requests.
The host resolves credentials and handles a
successful lift. Dispatch checks once per second and on completion, with eight
slots and a 20-second deadline. Removed provider schedules expire on the next
beat. Shutdown joins all workers.

For ordinary vendor requests 5d-5 should call
`Clients::send_until(request, choice, tokio::time::Instant)` with an absolute
first-header deadline across DNS and redirects. Do not wrap `send` in an outer
timeout that drops the future before cleanup. `send` has no header deadline.
Both methods evict the exact cached client on a network error or timeout during
execution before headers. An already replaced client and ongoing responses
survive. This is a pool handle, possibly shared by multiple sockets. Neither
method sets a response body deadline. A request's own timeout still applies to
the body. Keep using `retire` for a classified region refusal.

Both methods follow at most nine same-origin redirects. Scheme, host and
effective port must all match. For
301/302/303, HEAD stays HEAD and all other methods become GET, with no body or
body headers. For 307/308 Go checks the original request's replayability
even after an earlier hop dropped the body. A streaming POST followed by a
303 and a 307 stops at the 307. A dropped body never comes back. Cross-origin,
invalid, excessive and non-replayable redirects fail with
`SendError::Redirect(status)` and disclose no URL.
The `redirect` tests cover these cases. The origin restriction intentionally
tightens Go's default to protect custom credentials and request data.

Use `Clients::for_target` for single exchanges with inherited proxies. The pool
keeps 128 entries keyed by origin, effective proxy, certificate verification
and HTTP/2 health policy. With verification enabled throughout, this fits
64 active origin/proxy pairs using both normal and upload clients.
A hit moves the entry to the back. Eviction drops the least recently used
handle. Each client allows eight idle connections per host for
90 seconds. LAN decisions expire in a minute and clear at 256 names. Explicit
provider choices override LAN bypass except for loopback. A key's nonempty
choice overrides the provider. `direct` stops inheritance at any explicit
level. Next come the global choice, scheme environment variable, `ALL_PROXY`,
the system manual proxy, then direct. `NO_PROXY` can skip the scheme proxy
and still select `ALL_PROXY` or the system proxy. `Clients::with_proxies`
uses only the supplied values. `Clients::new` captures the environment once.

Windows reads only HKCU Internet Settings with `KEY_QUERY_VALUE`. Missing
keys or required values clear the setting. Wrong types and denied reads keep
the previous setting. A missing `ProxyOverride` means no exceptions.
Unlike 0.1.17, an unreadable override keeps the last snapshot to avoid
silently losing bypass rules. macOS runs `/usr/sbin/scutil --proxy` through the process layer.
Both prefer HTTPS, HTTP then SOCKS for all vendor traffic. Windows splits
exceptions at semicolons, macOS reads `ExceptionsList`. Exact names, dotless
`<local>` and `.domain` or `*.domain` including the apex bypass the proxy.
Neither evaluates or downloads PAC. Linux follows 0.1.17 `system_other.go`
and only uses environment variables for desktop proxy settings.

One demand-driven worker per automatic pool holds one setting and one local
port check. The last receiver dropping ends the worker. Reads expire after
15 seconds when configured or two otherwise. On failure the old result stays,
initially direct. Async callers share a two-second wait from read start and
skip the wait after a failure. The tool deadline is ten seconds. Synchronous
lookups take the last result and signal a refresh. Only loopback system
proxies get a 300 ms TCP check. While down they are bypassed and rechecked
after two seconds. A changed effective proxy selects a different pool entry
without interrupting in-flight responses.
Single-exchange clients never follow a redirect. They are restricted to configured destinations.
User-supplied download URLs require their separate address policy.

### Provider certificate exceptions

The private `transport.insecureTLS` flag must be JSON `true`. `ProviderTls`
defaults to verification. A custom provider can authorize its own HTTPS chat,
responses, Anthropic, Gemini and decision bases. The host and effective port
must match, ignoring case and one trailing dot. Discovery URLs cannot add
hosts. Presets, subscriptions, built-ins and account-only plugins cannot opt
in. Saves reject ineligible exceptions and reads recheck eligibility.

The gateway passes the selected provider's policy to `Network::send_for`.
Listing and probes use `Outbound::execute_for`. Neither returns an unchecked
client. The gateway rejects cross-origin redirects and background clients
stop at the first response. As in 0.1.17, an HTTPS proxy cannot carry an
unchecked request because it would share the upstream TLS configuration.
Direct connections, HTTP proxies and SOCKS5 proxies remain available.

## Test inventory

Rust names refer to `tests/unit-rust/tests`. Go names omit the `Test` prefix.

| Reference case or requirement | Rust case or remaining owner |
| --- | --- |
| Version, revision, backup, port-only public export | `gateway_settings::gateway_revisions_backups_and_public_projection` |
| R-SEC-03, missing, corrupt, unreadable, future version | `invalid_access_never_becomes_an_empty_list`, `watcher_reports_an_unreadable_rule_and_recovers_on_notification` |
| Private commit followed by failed public export | `failed_discovery_export_is_explicit_and_repairable` |
| `holdcatalog.go` request pin | `live::readers_pin_complete_generations_while_a_writer_is_building`. Per-turn WebSocket pinning needs 5d-5 request wiring. |
| Concurrent replacement and duplicate publication | `edit_during_build_is_seen_without_a_second_notification`, `readers_pin_complete_generations_while_a_writer_is_building` |
| Key and provider deadlines | `timed_stops_expire_without_a_write_and_manual_disable_wins`, `watcher_rebuilds_at_expiry_without_a_notification` |
| Provider, group, listing, preference, price and proxy changes | `provider_group_catalog_and_proxy_changes_replace_only_complete_frames`, `readers_pin_complete_generations_while_a_writer_is_building` |
| Broken row versus broken envelope | `bad_row_is_local_but_bad_envelopes_keep_the_previous_generation`, `isolated_row_preserves_bytes_and_all_healthy_listings_refresh` |
| Backup watches, early repair and retry delay | `poll_tracks_a_listing_backup_and_primary_recovery_with_identical_bytes`, `fresh_backup_triggers_early_repair_with_bounded_retry`, `unreadable_cache_path_and_replaced_backup_do_not_block_publication` (checks the new context limit) |
| Stop after the listing commit, before the provider update | `a_committed_provider_keeps_its_listing_during_shutdown` checks both files before signalling and again after draining |
| Save errors, backoff, disablement and external repair | `failed_cache_writes_do_not_restore_deleted_models`, `metadata_damage_and_write_failures_are_reported_until_repaired`, `a_failed_listing_save_survives_backoff_until_disabled_or_repaired`, `a_new_metadata_file_clears_the_save_error_before_retry`, `a_missing_or_unchanged_file_is_not_a_repair` |
| Provider write failures and bounded local retries | `blocked_provider_backup_reports_the_missed_addition_without_rewinding`, `only_revision_conflicts_get_two_retries_and_save_errors_are_visible`, `same_row_conflicts_reapply_only_the_original_delta_with_current_policy` |
| Provider error lifetime and independent cache timestamps | `repairs_and_lost_readiness_retire_only_resolved_errors`, `disabled_rows_never_allocate_a_schedule`, `checking_provider_recovery_leaves_both_files_untouched`, `blocked_provider_backup_reports_the_missed_addition_without_rewinding` |
| Changed discovery source, headers, key state or credentials during commit | `new_discovery_inputs_block_removals_as_well_as_additions` |
| Repeated restores and blocked primary replacement | `restoration_reuses_only_a_matching_private_archive_for_this_file`, `failed_replacements_keep_one_copy_until_the_primary_is_released` (Windows) |
| Delayed blocking job and response under paused time | `a_late_beat_and_its_response_both_make_progress`, `failed_cache_writes_do_not_restore_deleted_models`, `a_failed_listing_save_survives_backoff_until_disabled_or_repaired` |
| Reload during the last request, with and without a failed watcher read | `each_list_request_observes_current_enablement_and_endpoint` holds the first and last replies across separate edits. It checks the first scheduled timestamp on disk, the exact request sequence, the saved models and publication. |
| Offline restoration and concurrent replacement | `account_and_decision_listings_restore_exact_backup_without_fetching`, `local_repair_waits_for_the_regular_check_and_wakes_the_reader`, `catalog_recovery::restore_rechecks_current_primary_and_backup_without_using_memory` |
| Quarantine modification time, gaps and permissions | `provider_store::bad_edits_are_set_aside_once_never_publish_and_recover_after_repair`, `an_existing_quarantine_copy_survives_a_gap_in_the_numbering`, `unreadable_quarantine_slot_never_gets_replaced` |
| Proxy, temporary stop, preferences and shutdown during download | `metadata_rechecks_disk_proxy_after_download`, `shutdown_during_metadata_commit_check_leaves_the_file_alone`, `stale_reply_cannot_apply_after_proxy_switch_or_a_newer_directory`, `auto_include_uses_the_latest_published_alias` |
| Replaced, returned and excess probe claims | `only_the_outstanding_claim_can_be_dispatched_or_lifted`, `repeated_cancel_returns_a_single_claim`, `an_overproducing_host_cannot_overbook_the_eight_slots` |
| Bad listing, metadata with and without a backup, inaccessible cache paths | `corrupt_listing_keeps_manual_routes_and_heals_on_schedule`, `metadata_damage_never_blocks_config_or_postpones_repair`, `unreadable_cache_path_and_replaced_backup_do_not_block_publication`, `unreadable_metadata_path_keeps_bundled_data_and_manual_routes` |
| Slow fetch, concurrent edits, newer listing, disabled or removed row | `a_slow_fetch_cannot_advance_the_baseline_past_a_concurrent_edit`, `stale_reply_cannot_apply_after_proxy_switch_or_a_newer_directory`, `each_list_request_observes_current_enablement_and_endpoint` |
| Cancel during a blocking operation | `shutdown_during_blocking_reload_prevents_publication`, `shutdown_while_opening_provider_store_does_not_apply_list_changes` |
| Eight probe slots, 20-second timeout and claim return | `free_slots_fill_while_an_earlier_probe_is_still_waiting`, `cancellation_returns_the_claim_without_advancing_backoff`, `cancelled_claims_for_changed_or_lifted_rests_are_discarded` |
| Schedule cleanup and missing labs retry | `next_beat_prunes_only_removed_ids`, `disabled_rows_never_allocate_a_schedule`, `expired_deadline_rejects_an_answer_before_the_watcher_publishes`, `missing_labs_obeys_failure_backoff_then_resumes_six_hour_cadence` |
| Global proxy validation and CIDR exclusions | `global_proxy_is_validated_before_publication`, `no_proxy_cidr_boundaries_on_both_address_families` |
| 60-second LAN TTL, 256 names, 400 ms lookup timeout, SOCKS DNS | `lan_ttl_capacity_and_deadline`, `inherited_socks_does_not_poll_the_resolver` |
| Recency, health split, pre-header failure, ongoing body after eviction and concurrent replacement | `recent_hit_survives_a_full_pool_but_an_idle_origin_is_evicted`, `health_policy_covers_coding_contexts_and_exact_upload_boundary`, `only_the_failed_handle_is_retired_before_headers` |
| `ParseRefreshEvery` | `catalog_cache::retry_windows_are_independent_and_respect_an_explicit_off` |
| `KeepListsFreshFetchesWhatIsDue` | `live_refresh::directory_and_metadata_stagger_retry_and_publish` |
| `RemoteMagpieListFollowsTheOtherMagpie` | `catalog_remote::remote_schedule_and_refresh_preserve_manual_picks_on_failure` |
| `AutoIncludeTakesNewlyListedMatches`, `AutoIncludeKeepsWhatIsServedWithNothingPicked`, `AutoIncludeRefusesWhatIsNoRule` | `catalog_cache::auto_include_preserves_the_bounded_implicit_selection` and 4b catalog coverage |
| `SaveKeepsTheListsScheduleAndRules` | 4b `Refresh::apply` and provider-store tests. The management edit round trip belongs to the settings handler. |
| `RestProbeLiftsAKeyBackUp` | `outage::probe_timing`, `only_a_running_listener_probes_and_shutdown_joins_pending_io` |
| `RestProbeLeavesOtherRests` | `outage::probe_timing` checks stale deadlines and repeated failure after a lift. Actual per-candidate eligibility needs 5d-5. |
| `RestProbeOnlyByARunningLoop` | `only_a_running_listener_probes_and_shutdown_joins_pending_io` |
| `RestProbeServingLifecycle` | Same worker shutdown test. Listener ownership needs 7-4. |
| `ProviderProxy`, `KeyProxy`, `LANGoesAroundTheProxy`, `For`, `With`, `AllProxyFromTheEnvironment`, `NoProxyList` | `live_outbound::precedence_loopback_lan_and_bypass`, `compare_legacy_transport_decisions`, `changing_proxy_keeps_an_inflight_response_and_the_cache_is_bounded` |
| `ParseWindows`, `WindowsDeadSystemProxyGoesDirect`, `ParseScutil` | `internet_options_manual_servers_ignore_pac_and_split_exceptions`, `windows_read_only_internet_settings_smoke`, `missing_registry_settings_clear_the_cache_but_errors_keep_it`, `scutil_uses_enabled_entries_only_and_never_fetches_pac`, `linux_uses_only_environment` |
| `SystemProxySetAfterStartIsTakenSoon`, `StuckSystemProxyReadHoldsNoRequest`, `FailedSystemProxyReadKeepsTheProxy`, `QuickSystemProxyReadIsWaitedFor`, `SystemProxyToolThatHangsIsEnded` | `read_deadlines_are_shared_and_previous_success_survives_failure`, `inherited_proxy_tracks_changes_and_credentials_stay_private` use paused time and injected reads. Process termination is owned by `core::proc`. |
| `DeadLoopbackSystemProxyGoesDirect`, `RemoteSystemProxyIsNotProbed`, `DeadEnvProxyIsKept`, `DeadProxySetInMagpieStillFails` | `only_local_system_ports_are_probed`, `dead_loopback_is_rechecked_without_rereading_the_registry`, `explicit_and_inherited_choices_precede_environment_and_system` |
| `DescribeHidesProxyCredentials`, `DescribeHidesMalformedSystemProxy`, `RedactLeavesOutUserAndPassword` | `inherited_proxy_tracks_changes_and_credentials_stay_private` checks errors and client Debug. Settings display belongs to T3. `Env`, `EnvWith` and login subprocesses belong to A2a. |
| `InsecureTLSOwnProviderOnly`, `InsecureTLSNotForPresetsOrSubscriptions` | `private_file_preserves_the_legacy_flag_but_refuses_ineligible_saves`, `only_explicit_custom_https_bases_can_grant_an_exception`, `opted_in_provider_reuses_only_its_own_unchecked_connection`, `checked_provider_on_same_host_never_reuses_unchecked_connection` |
| `UncheckedTLSOnlyItsHost`, `UncheckedTLSStillChecksItsProxy` | `unchecked_requests_reject_cross_host_redirects_and_check_other_hosts`, `unchecked_route_never_disables_https_proxy_verification` |
| `InsecureTLSEveryRoute` | The two same-host chat tests above and `responses_messages_counts_and_gemini_follow_the_selected_provider` check both providers against the same self-signed server. |
| `AccountProxy`, `ClaudeAccountProxyEnv` | A2a selects the login override and exports the agent environment. The outbound pool accepts the effective choice in the same position as a key override. |
| `RegionRefusalDropsItsConnection` | `remote_calls_reuse_tcp_do_not_follow_and_retire_after_region_failure`. 5d-5 must call `retire` on a classified region refusal. |
| `AntigravityRegionRefusalAsksTheNextOnANewConnection`, `AntigravityRegionRefusalAsksTheLastAgain`, `RegionRefusalRestsNoAccount`, `RegionRefusalOfTheModelEndsAfterOneMoreAsk`, `RegionNote` | 5d-5 needs the attempt result, next candidate and rest table. |
| `DroppedKeepAliveIsAskedAgainAtOnce`, `ClosedBeforeSentIsSentAgain`, `EndedBeforeWriteBeganIsSentAgain`, `EndedAfterWriteIsNotSentAgain`, `ClosedBeforeSentEveryTimeSaysWhy`, `ClosedAfterSentIsNotSentAgain`, `ClosedUnsentFailureScoped` | 5d-5 send and retry policy. The pool cannot prove that a failed POST was never delivered. |
| `SilentHTTP2ConnectionIsDropped`, `UploadStillUnderwayIsNotCutByHealthPing` | `live_outbound::http2::alpn_silence_reconnect_and_slow_upload` checks ALPN, missing PING ACK, a new connection and continuing upload progress. See the timing differences below. |
| `LongSilenceIsNotPingedIntoGoaway`, `TryAfterGoawayDialsAnew` | `alpn_silence_reconnect_and_slow_upload` reads the full body after the first PING is acknowledged and another 299.999 seconds pass without a second PING. It also checks reconnection after a missing ACK. No explicit GOAWAY is sent. |
| `SlowUplinkSkipsTheLostTry`, `LargeBodyOnSilentConnectionIsSentAgain` | Large and unknown-length bodies skip health pings from the first attempt. No automatic replay after lost progress. |
| `GroupMovesOnFromSilentHTTP2Connection` | 5d-5 selects the next group member on a transport failure. |
| `OnlyDrawingsWaitPastTheHeaderWait`, `ImageTimeoutSettingReachesTheVendor`, `LongImageTimeoutLetsASlowVendorFinish`, `ImageDownloadGetsTheSetMinutes` | Drawing and send handlers own operation deadlines. The pool sets no whole-response timeout. |

## Differential check

Run `tests/support/live_reference.py <old-internal-directory> --seed 731217`
from a scratch directory and capture stdout as JSON. Pass the file path in
`MOEPIE_LIVE_REFERENCE` to the `live_outbound` test target. The script extracts
0.1.17 `netproxy.Func`, its helpers, `settings.CheckProxy` and
`plainVendorTransport` unchanged. Seed 731217 shuffles 146 fixed inputs.
The 120 HTTPS cases combine ten names or IPs, three global settings and four
overrides. They yield 82 direct and 38 proxied decisions. The separate
loopback transport exchange returns 307 in all 120 cases. Six HTTP cases
check IPv4 and IPv6 CIDR inclusion, exclusion and excessive prefix length.
Eight global proxy strings check acceptance. Twelve loopback `http.Client`
cases combine 301/302/303, 307/308 and streaming or replayable POST bodies.
Compare the final status and every method and body sent. `Clients::send`
applies the additional origin restriction above.
Credential-bearing peer, Vertex and catalog requests stop at the first response.
Without a reference file the test runs a single fixed smoke case.

The reference injects only `HTTP_PROXY` and `NO_PROXY` for the CIDR cases.
The precedence test injects system and environment settings on the Rust side.
The old Go transport resolves both SOCKS5 schemes through the proxy.
`socks::both_schemes_resolve_at_the_proxy_and_sanitize_refusals`
checks the SOCKS handshake, domain address type, authentication and sanitized
refusal. Both spellings use `socks5h` for dialing. An inherited SOCKS proxy
skips the local DNS probe to avoid leaking the vendor name. Literal LAN
addresses and `.local` names still bypass inherited proxies. A private address
known only by a regular DNS name may therefore need an explicit direct route.

## HTTP/2 health and uploads

As in `provider/codex_http1.go`, the exact ChatGPT backend uses HTTP/1.1.
Other TLS origins negotiate via ALPN. The loopback fixture in
`tests/support/live_tls.py` requires Python 3 with ALPN and the OpenSSL CLI.
It generates and trusts a short-lived certificate only for the test client.
No vendor names are dialed. Tokio's paused clock drives the HTTP/2 deadlines.

Go's `netproxy/calm.go` probes after ten seconds of silence and repeats after
five minutes. reqwest offers one interval. Active requests use five minutes
and a ten-second ACK timeout to avoid frequent pings during long responses.
When TCP still answers but the HTTP/2 peer stops acknowledging PING, detection
can take about 310 seconds. Idle connections do not send HTTP/2 health pings.

All routes request TCP keepalive after 15 seconds, with a two-second interval
and three retries where supported. The locked reqwest version already enables
keepalive with a 15-second interval. Linux also uses its default 30-second
TCP user timeout. On Windows hyper-util leaves the retry count to the OS.
The manual
`live_outbound` test `keepalive::tcp_blackhole` uses a loopback HTTP/1.1 server
in Linux or mirrored WSL. It discards subsequent packets on the accepted socket
after receiving the request. Run with `--ignored --nocapture` on an idle host.
Initial measurements from request start were 35.07 seconds on Windows and
31.28 seconds on WSL. TCP probes reach only the next TCP peer. A responsive
proxy can hide a failed upstream. A server that answers PINGs but never sends
headers needs the application deadline.

For `send` and `send_until`, 512 KiB takes 256 seconds at 2 KiB/s, leaving
44 seconds before the first PING. Smaller known bodies keep health checks.
An unknown length or at least 512 KiB selects a separate client without HTTP/2
pings immediately. Single-exchange clients for catalog, peer and Vertex calls
keep normal health checks regardless of body size. The upload policy protects
a slow upload from a PING timeout behind queued data.
Go's `gateway/upstream_transport.go` first
tries the regular connection, then retries a replayable upload after a lost
PING and remembers a slow link for 30 minutes. reqwest exposes neither a
reliable lost-PING classification nor Go's one-minute write-progress timer.
Body polls measure producer activity or buffering. They cannot establish that
bytes reached the socket, and the last buffered chunk can stall after EOF.
There is no speculative POST replay. A stalled upload or a silent peer after
upload may wait until the caller's deadline or a socket failure. The caller
must supply a deadline if a bounded wait is required.
