# Live gateway inputs and outbound transport

The four 7-3 test targets passed on Windows, including 120 comparisons with
0.1.17 using seed 731217. The serving listener does not start these workers yet.

## Contracts

`Runtime::create(root, settings, clock)` is explicit initialization. Use
`Runtime::open(root, clock)` on an existing directory. Both block. The private
`v2/gateway.json` envelope contains `version`, `revision` and `settings`.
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
envelope, duplicate id or newer version prevents publication.

`Workers::start` belongs to the serving listener. Register `ProbeHost` once and
call `shutdown().await` when it stops. The host delegates claims and results to
`RestTable::due` and `RestTable::probed` under its own short lock. It supplies
the list request, resolves the stable key and handles a successful lift. There
are at most eight simultaneous probes and one schedule per current provider.
Removed provider schedules expire on the next beat. Shutdown joins all workers.

Use `Clients::send` for ordinary vendor requests. It follows at most nine
same-origin redirects. Scheme, host and effective port must all match. For
301/302/303, HEAD stays HEAD and all other methods become GET, with no body or
body headers. For 307/308 only a replayable body can be sent again. A dropped
body never comes back. Cross-origin, invalid, excessive and non-replayable
redirects fail with `SendError::Redirect(status)` and disclose no URL.
The `redirect` tests cover these cases. The origin restriction intentionally
tightens Go's default to protect custom credentials and request data.

Use `Clients::for_target` for single exchanges with inherited proxies. The pool
keeps 32 entries keyed by origin, effective proxy and HTTP/2 health policy.
It evicts the oldest and allows eight idle connections per host for
90 seconds. LAN decisions expire in a minute and clear at 256 names. Explicit
provider choices override LAN bypass except for loopback. The application can
supply system settings through `Proxies`. The default reads the environment.
Platform proxy discovery remains open.
Single-exchange clients never follow a redirect. They are restricted to configured destinations.
User-supplied download URLs require their separate address policy.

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
| Broken row versus broken envelope | `bad_row_is_local_but_bad_envelopes_keep_the_previous_generation` |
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
| `AccountProxy`, `ClaudeAccountProxyEnv` | 3c account selection and agent environment export supply the effective account choice. |
| `RegionRefusalDropsItsConnection` | `remote_calls_reuse_tcp_do_not_follow_and_retire_after_region_failure`. 5d-5 must call `retire` on a classified region refusal. |
| `AntigravityRegionRefusalAsksTheNextOnANewConnection`, `AntigravityRegionRefusalAsksTheLastAgain`, `RegionRefusalRestsNoAccount`, `RegionRefusalOfTheModelEndsAfterOneMoreAsk`, `RegionNote` | 5d-5 needs the attempt result, next candidate and rest table. |
| `DroppedKeepAliveIsAskedAgainAtOnce`, `ClosedBeforeSentIsSentAgain`, `EndedBeforeWriteBeganIsSentAgain`, `EndedAfterWriteIsNotSentAgain`, `ClosedBeforeSentEveryTimeSaysWhy`, `ClosedAfterSentIsNotSentAgain`, `ClosedUnsentFailureScoped` | 5d-5 send and retry policy. The pool cannot prove that a failed POST was never delivered. |
| `SilentHTTP2ConnectionIsDropped`, `UploadStillUnderwayIsNotCutByHealthPing` | `live_outbound::http2::alpn_silence_reconnect_and_slow_upload` checks ALPN, missing PING ACK, a new connection and continuing upload progress. See the timing differences below. |
| `LongSilenceIsNotPingedIntoGoaway`, `TryAfterGoawayDialsAnew` | Fixed five-minute spacing. The fixture exercises reconnection after a missing ACK. It does not emulate an explicit GOAWAY. |
| `SlowUplinkSkipsTheLostTry`, `LargeBodyOnSilentConnectionIsSentAgain` | Large and unknown-length bodies skip health pings from the first attempt. No automatic replay after lost progress. |
| `GroupMovesOnFromSilentHTTP2Connection` | 5d-5 selects the next group member on a transport failure. |
| `OnlyDrawingsWaitPastTheHeaderWait`, `ImageTimeoutSettingReachesTheVendor`, `LongImageTimeoutLetsASlowVendorFinish`, `ImageDownloadGetsTheSetMinutes` | Drawing and send handlers own operation deadlines. The pool sets no whole-response timeout. |

## Differential check

Run `tests/support/live_reference.py <old-internal-directory> --seed 731217`
from a scratch directory and capture stdout as JSON. Pass the file path in
`MOEPIE_LIVE_REFERENCE` to the `live_outbound` test target. The script extracts
0.1.17 `netproxy.Func`, its helpers and `plainVendorTransport` unchanged, with
empty host proxy inputs and deterministic DNS. It enumerates 120 cases in seeded
order. Only the redirect check uses a socket, on a random loopback port. Both
sides compare a single transport exchange. The reference returned 307 in all
120 cases, with 82 direct routes and 38 proxied routes. This does not exercise
Go's higher-level `http.Client` in `gateway.go`. It follows up to nine redirects
by default, subject to method and request body replay rules. `Clients::send`
applies the additional origin restriction above.
Credential-bearing peer, Vertex and catalog requests stop at the first response.
Without a reference file the test runs a single fixed smoke case.

The reference uses empty system and environment settings. The precedence test
injects both directly on the Rust side. The old Go transport resolves both
SOCKS5 schemes through the proxy. `socks::both_schemes_resolve_at_the_proxy_and_sanitize_refusals`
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
No vendor names are dialed. Tokio's paused clock drives all health deadlines.

Go's `netproxy/calm.go` probes after ten seconds of silence and repeats after
five minutes. reqwest offers one interval. Active requests use five minutes
and a ten-second ACK timeout to avoid frequent pings during long responses.
Detection on a newly silent connection can take about 310 seconds instead of
20. Idle connections do not send health pings.

For `Clients::send`, an unknown length or at least 64 KiB selects a separate
client without HTTP/2 pings immediately. This protects a slow upload from a
PING timeout behind queued data. Go's `gateway/upstream_transport.go` first
tries the regular connection, then retries a replayable upload after a lost
PING and remembers a slow link for 30 minutes. reqwest exposes neither a
reliable lost-PING classification nor Go's one-minute write-progress timer.
There is no speculative POST replay. A stalled upload or a silent peer after
upload may wait until the caller's deadline or a socket failure. The caller
must supply a deadline if a bounded wait is required.
