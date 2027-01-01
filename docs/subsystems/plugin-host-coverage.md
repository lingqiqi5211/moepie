# Shared Bun host, private stdio protocol v1

The Rust core owns one active `magpie-bun` (`magpie-bun.exe` on Windows) for
all enabled Bun plugins. With none installed there is no host. Sharing keeps
memory use down and lets config hooks pass JS objects and functions to each
other. Plugins are trusted code with the user's OS access. E1 covers the host
and installation. Provider RPCs belong to E2, tools and async hooks to T4.

## Frames

Each pipe carries UTF-8 JSON objects terminated by LF, at most 32 MiB before
LF. Rust writes [ToHost](../../crates/moepie-core/src/plugins.rs) to stdin.
Bun writes [FromHost](../../plugin-host/src/wire.ts) to stdout. Every frame
requires the string `v: "1"`. `init` must be first. Reject unsupported versions,
unknown fields or tags, missing required values, malformed or incomplete lines
and mismatched replies. Never attempt a downgrade. Rust assigns increasing
positive uint32 IDs. Retire before wraparound. Match the pipe pair, ID and
reply type. When a session ends discard its callbacks and late replies, even
if the new host has reused an ID. Return at most one answer per call.

Rust owns monotonic deadlines including writes. Shorter caller limits win.
One-way controls reuse the target ID. Neither events nor partial replies reset
the clock. [The shared examples](../../tests/plugin-host/wire.ndjson) show a
partial startup, a cancelled call and a renewal that finishes during shutdown.

| Request | Success | Limit and effect |
| --- | --- | --- |
| `init` | `initialized` | 120 s overall. Each import plus factory and each config hook has 20 s. |
| `expire` | none | Immediate. Release the named pending `phase` and `index` of `init` and discard its late result. |
| `setProviderOptions` | `optionsSet` | 2 s. Replace provider switches with the full map and invalidate cached listings. |
| `abort` | none | Immediate best effort. Stop only the named call. Ignore completed IDs. |
| `ping` | `pong` | 5 s from the probe. Only probe after a timeout. |
| `shutdown` | `stopped` | 2 s including exit, up to 15 s total while renewals remain unsaved. EOF on stdin also requests exit. |

## Loading and recovery

`init.params` carries the ordered `plugins` array of exact `spec`, resolved
local `target` and optional second argument `options`, plus the project
`directory`, user `config`, `prefer` map, `providerOptions` switches,
`serial` flag and `heavyMb` RSS limit. Keep `plugins.json`, `plugins/` and
`plugin-auth.json` in their existing formats. Never include a credentials
file in an init frame.

Start imports concurrently. Before entering plugin code flush a `progress`
frame with the init ID, zero-based index, phase (`import` or `config`) and
`done: false`. Send `done: true` on completion or expiry. Run config hooks
in list order on one shared object starting with the user's config over
`{"provider":{}}`. No intermediate JSON conversion or separate batch timer.
Among eligible plugins, an exact `prefer` match wins. Otherwise process
claims in list order. Once an `@magpie-community/` package holds a provider,
only another community package or a local file or folder can replace it
by order. A failed config hook triggers a fresh selection. The Bun loader
and the Rust check for late saves use the same [20 ownership cases](../../tests/plugin-host/ownership.json),
including selection after a failure and exclusion by an account binding.
Return one ordered `plugins` entry per input,
with `spec`, `provides`, `ok` and `reason` (null on success). A throw or
asynchronous timeout fails only that entry.

If startup exits, sends bad data or stops responding, reap the process tree
through `moepie-core::proc` and try serial initialization. Only the active
start frame **in the serial pass** can identify a fatal plugin. Skip it for
this generation and start the survivors. Bound diagnosis to one serial pass
and one final launch, all inside the original 120 s. Never blame the last
concurrent starter. Never publish a partial list from a dead session.

If both the parallel and serial processes actually exit before the first
plugin starts, a managed host may try **one** earlier Bun within the same
120 s deadline. Use the cached `previous` or, if omitted, the cached floor
(1.4.2). Reject versions below the floor, entries in `bad` and the version
that just failed. A spawn error, a closed pipe with a live process, a timeout,
plugin progress or `MAGPIE_BUN` rules out this fallback. The previous Bun
runs the same plugin diagnosis. If it also fails, report the original exit
and leave `state.json` untouched. Shutdown and process cleanup errors take
precedence.

During normal operation detach a cancelled ID and discard its late answer.
On a timeout abort the call, then send one fresh probe. A `pong` keeps the host
alive. Never use idle time as evidence of a hang. After a missed probe, broken
pipe, protocol failure or exit, fail outstanding calls without replay and reap
the tree. The next demand starts one shared replacement. Three consecutive
failures suspend restarts until reload or configuration change. Ten minutes
of uptime after successful initialization break the streak, so a subsequent
crash counts as one. A successful ordinary call or switch update also clears
the count. Getting a snapshot or answering a probe does not. Coalesce
simultaneous starts. Gateway exit prevents restarts and drains active and
retiring hosts.

## Private sign-in saves

Bun sends one proposed change and its comparison values over the existing
session pipes. Rust selects the directory and validates the operation, seat
and binding against the initiating request. The storage queue admits up to
192 jobs and 64 MiB of changes across sessions. Jobs for one directory run
in sequence. The pipe reader never waits for file IO or a free call slot.

- A renewal acquires the per-seat marker before asking for `reserveAuth`.
  Rust returns `authReserved` with the call ID, ticket and a boolean grant.
  The hook can exchange the token only after a positive reply. A retiring
  session may grant an admitted call until it finishes or its deadline
  expires. A cancelled call cannot obtain a new ticket. `releaseAuth` ends
  the reservation after the outcome is known.
- `saveAuth` names the original call and a monotonically increasing serial.
  The private `authResult` echoes both and reports a status and optional file
  versions. No credential data goes to ordinary replies or the event stream.
  Bun handles both kinds of receipt during startup and shutdown, ahead of
  ordinary request ID checks. A reserved exchange can save after shutdown
  starts, within the existing grace period.
- A queued login or logout can send `cancelAuth`. The store arbitrates
  cancellation against the final decision to write. `auth_busy` means the
  change has not been applied. `auth_unknown` requires checking the saved
  state before another attempt. `auth_legacy` means the previous version
  must exit, or its remaining lock needs migration review. `auth_unsupported`
  means this filesystem cannot provide the required cross-process lock.

[Protocol tests](../../tests/plugin-host/auth-commit.test.ts) exercise
refused reservations, cancellation, control traffic and saturation.
[Service tests](../../tests/unit-rust/src/private/auth_service.rs) run the
embedded host through reload, cancellation and delayed shutdown.

Known boundaries of the current save model:
- Within a single host session, active `set`, `piSeat.modify`, renewals,
  `signOut`, `auth_unknown`, and queued write-lock races verify per-seat login
  generations across both Bun and the Rust write lock so concurrent saves to
  unrelated seats never interfere. Only a re-login performed by another host
  (a separate OS process, or the new/old host during a brief reload overlap,
  including while recovering from `.bak`) where the target seat compares
  identical under row comparison (`JSON.stringify`-visible values) can still
  allow an in-flight call on that seat to commit; re-logins whose target seat
  differs under row comparison are still rejected.
- Late saves (`Kind::Late`) verify the whole-file version via `followAuth`. If
  a separate host process writes only an unrelated seat while a call is
  finishing late, that late save can still be rejected without emitting an
  expired sign-in notice.
- `reportLost` caps its wait on pending writes in the same call at 15 s; if an
  earlier write stalls past that cap, an expired sign-in notice can be missed.

## Events, errors and diagnostics

Events are one-way with no ID or waiting period. They cannot extend a call.

- `renewing.count` counts in-flight credential operations that must finish
  before exit. Increment before waiting for a renewal marker and decrement
  after releasing the reservation. Shutdown closes admission and waits for
  zero within the total cap.
- `heavy.count` reports held RSS in MiB once. Check every minute after ten
  minutes of uptime. Above the limit run a full GC and report only if still
  above it. Use 512 MiB or half the container limit rounded down in MiB,
  clamped to 128–512 MiB. Retire the old host, let admitted calls finish for
  up to ten minutes and apply the same renewal grace. New calls start a fresh host.
- `load` carries provider, optional account key and model percentages (0–10000,
  -1 clears). Keep provider and account scopes distinct. Readings age out after
  five minutes. Bound each scope at 1000 models and each provider at 200 accounts.

`error` shares the call deadline. `ErrorCode` in `plugin-host/src/wire.ts`
contains the common, provider and sign-in errors. Timeout, exit and protocol errors
are local to Rust. Treat all reason text and stderr as private input. Before
logging or display strip controls, suppress request bodies and account data,
redact credentials and local paths with core outage rules, then clip to 2048
UTF-8 bytes. Plugin names may be shown after the same checks. Route console
output to stderr. Before queueing a console message, keep the first 32 KiB
plus four bytes of each line, ending at a
UTF-8 boundary. This matches the Rust diagnostic scanner and leaves room
for the next line in the pipe. Rust drains raw stderr line by line,
dropping excess bytes after 4 MiB until the next LF. EOF also ends a nonempty
line. A registered logger receives the cleaned prefix of each nonempty
message, including the final one during shutdown. The server worker currently
discards those messages to keep arbitrary plugin text out of service logs.
The 0.1.20 host wrote up to 16 KiB per stderr line. Review this difference
when connecting the desktop application log. Never log wire bytes, options
or parser exceptions.
At shutdown, close renewal admission and wait for saves before draining
queued stderr for up to one second. A transition from a positive renewal
count to zero allows up to two seconds to finish draining and exit, always
within 15 seconds of shutdown. Without renewal the original two seconds
cover everything. On Windows, queue console writes as ordered `Blob`s.
Bun 1.5.0 can block on a short string or buffer when the pipe fills, which
also blocks the shutdown handler. On Unix, an empty line
serves as a write barrier and the log reader discards it. Rust drains the
reader within the original 2 s or 15 s deadline.

## E2 flow control reservation

After an ordinary provider call succeeds, invoke `Snapshot::record_call_success()`
on the snapshot that admitted it. Each session has its own success flag, so
late completions cannot reset the next session's crash count.

Reserve `fetch`, `credit`, `head` and `chunk` for E2. A 512 KiB window per
stream shares a 64 MiB budget, with at most 128 streams. Reserve another
64 call slots for RPCs. Count retiring calls too so pending control messages
stay bounded. Charge each frame its payload (up to 64 KiB) plus 2048 bytes
of metadata. Grant credit as bytes drain. Wait at most one minute for a window.
E1 does not send these frames.

## Integration

Create `plugins::bun::Runtime` with a caller-provided HTTP client and
`environment::Environment` containing the data directory, cache directory
and environment for child processes. `Store::init` reads `plugins.json`,
including its backup, resolves installed targets and omits disabled entries.
It never installs or upgrades anything. Use `Store::add`, `add_exact`,
`remove`, `repair_missing`, `update` or `check_updates` explicitly. E2 supplies
marketplace names to `add` and the busy flag to `check_updates`. An ambiguous
short name needs a full name. Use `npm:` to request an unscoped package
when no marketplace list is available. Keep auto-update checks separate
from serving requests. `Runtime::check_upgrade` considers stable Bun releases
at least 48 hours old. Callers schedule checks and reload when idle.

Use a client with automatic redirects disabled. `Runtime` follows redirects
only for unsigned release downloads. Each source can refer to its own origin
or its configured asset origin on the same scheme. The checksum list for an
upgrade always starts at the official source. Each download has one 120 s
budget and at most ten requests, including the initial GET. Only a final
HTTP 200 can supply bytes. A mirror transport failure allows an official
retry. A checksum mismatch aborts the installation and preserves the
previous executable. `tests/plugin-host/release_redirects.rs` exercises
both origins and these error paths with synthetic archives on loopback.

For npm updates, compare the three release numbers and then each prerelease
identifier. Ignore build metadata. Skip unknown versions and check the installed
version again under the installation permit before accepting an update. Explicit
installs can still select an older version. Bun runtime versions are independent.
Automatic checks leave pinned versions alone. A successful manual upgrade of a
pin moves its spec and matching provider preferences to `@latest`. A scoped
npm registry only handles its scope. Bun reads the original registry files.
Classify release-age holds before sanitizing stderr and never retry a held
version via the mirror fallback or community distribution.

Git plugins wait for manual approval by default. Explicit opt-in allows
updates while idle. A commit pin never follows a branch. `Store::update`
uses `bun update --ignore-scripts <package>` with the name from the current
manifest. Repeating `bun add` can keep the old revision in `bun.lock`.
Read the installed SHA from `.bun-tag` or the package's own lock entry.
If it differs from the check, ask the remote again and accept a newer match.
Automatic history records the confirmed revision. If the installation is
still stale, refresh at most one matching bare clone in Bun's install cache
and retry once. Skip links, ambiguous configs and credential-bearing origins.
An unconfirmed revision returns an error even when Bun exits successfully.

Keep the 0.1.17 `bun/state.json` fields. After the fallback host initializes,
recheck the selected pair, append the failed version to `bad`, move `previous`
to `current` and clear `previous`. An omitted `current` selects the floor.
Preserve `checked` and unrelated fields. After saving a release switch or
quarantine, prune only direct version directories under the active cache
root (`bun/musl` for musl). Keep the current and fallback versions. Active
and retiring hosts hold a shared `.host.lock` in their version directory.
Cleanup skips links, busy locks and deletion errors, and retries on the next
release change.

`Store::host` returns a cloneable `Host`. `get` starts Bun on demand and
returns a `Snapshot` with the PID, ordered outcomes and generation-local
load readings. `reload` replaces the input list and resets the crash counter.
`set_provider_options` replaces the switches. When Bun has not started,
store them for the next `init` and return an idle snapshot without a PID,
as in the old `SetProviderOptions` idle path. A request that expired while
queued during startup is discarded. A live RPC timeout still reports timeout.
Await `shutdown` before leaving
Tokio. The bounded owner queue holds up to 64 requests. Every session gets
new pipes, IDs and load readings. At most 4096 active load scopes are kept.
E1 serializes ordinary control calls so they finish before retirement. E2
must track in-flight streams through `RETIRE_TIMEOUT` and use the callback
returned by `renewals.begin()` after saving the new credentials. No model,
account routing, stream or gateway handlers are installed here.

Use a fast, nonblocking sink for `Logger`. Treat `Outcome.spec` as the original
configuration identifier. Only `reason` is prepared for display. Never log a
snapshot. Structured console arguments are withheld because they can contain
entire credentials or requests. Pattern-based filtering cannot recognize
arbitrary secrets that a trusted plugin deliberately prints as unlabeled text.

## Download settings

Each uncached runtime download, market fetch, registry lookup and GitHub API
request reads the current installation preferences from `settings.json`.
The migration reader validates the complete file and can recover a damaged
primary from a valid backup. Removing the primary restores defaults. When
neither copy is usable, the operation fails or the market keeps its last
list. An already installed runtime remains available.

For the default npm registry, an explicit installer override takes priority,
followed by `npmRegistry`, `BUN_CONFIG_REGISTRY`, `NPM_CONFIG_REGISTRY`,
`npm_config_registry`, the registry files, `chinaMirror` and the official
registry. Scoped packages retain their configured registries. The installer
uses the process environment supplied at startup. It does not launch a login
shell to discover additional variables.

The GitHub API uses the explicit runtime token or `githubToken` before
`GITHUB_TOKEN` and `GH_TOKEN`. A rejected token gets an anonymous retry.
The host removes these variables and the registry overrides before starting
children. The installer sets the selected registry URL for Bun. The local
servers in `tests/plugin-host/download_settings.rs` and `download.rs` check
changes between calls, credential boundaries and recovery.

Package removal uses a local Bun and `bun remove --offline --ignore-scripts`.
It can proceed with damaged download settings. Bun reports missing cached
files or dependencies without contacting a registry. The saved plugin list
changes only after removal succeeds. When an installation has no entry point,
the installer uses the same Bun for offline cleanup and reports the missing
entry even if cleanup fails. The loopback tests exercise both errors and
count registry requests. [npm_remove.rs](../../tests/plugin-host/npm_remove.rs)

## Offline checks

Run `cargo test --locked -p moepie-unit-tests --test plugin_host --test plugin_bun`
with Python 3 and Bun 1.4.2 or newer on PATH. `MOEPIE_TEST_BUN` can point to
an absolute Bun executable. Run `bun --no-install test tests/plugin-host`
for the JS side. The tests use disposable homes and loopback listeners. The
TLS test uses the repository's local test certificate. It makes no change to
the system trust store. The test harness shortens individual deadlines and
checks production defaults separately.

## Coverage against 0.1.17

Follow-ups to `92e9641ab1` cover bounded stderr drain (`1d1defe2bb`),
Windows console writes (`c8ecfa62a4`), consecutive crashes (`80aa158273`)
and cached Bun rollback and cleanup (`f345e69b22`).

The table groups related Go tests by behavior. Rust cases are under
[plugin_host](../../tests/unit-rust/tests/plugin_host.rs) and
[plugin_bun](../../tests/unit-rust/tests/plugin_bun.rs). Fixture modules live
in [tests/plugin-host](../../tests/plugin-host/). The two wire tests share
20 frames. [runtime.test.ts](../../tests/plugin-host/runtime.test.ts) runs
the actual JavaScript host.

| Original case or file | E1 checks |
| --- | --- |
| `StuckPluginLoadHoldsNoOther` | `late_rejection_leaves_siblings_and_process_alive`, `pending_factory_expires`, `synchronous_loop_is_diagnosed`, `process_exit_is_diagnosed`, `thrown_import_is_local`, `stuck_config_is_diagnosed`, `malformed_output_is_diagnosed`. Each checks the failed spec, both survivors and a subsequent call. |
| `HostFailureRejectsLateWork`, `HostShutdownWithoutAnswerEndsRead`, `FreezeWaitsForEveryHost` | `serial_confirmation_is_bounded_and_preserves_order`, `lazy_restarts_coalesce_and_stop_after_three_crashes`, `shutdown_during_init_stops_the_pending_launch`, `shutdown_reaps_bun_and_its_grandchild`, `retirement_cannot_publish_to_the_new_session` |
| `HostBlockedWriterHonorsCtx`, `HostReadRejectsAnUnboundedLine` | `lifetime_and_log_limits_are_the_contract` checks limits. `missed_probe_replaces_only_an_unresponsive_process` and `a_late_answer_after_pong_cannot_kill_the_host` cover timeouts. Direct blocked writes and a full 32 MiB protocol overflow still need stress coverage. |
| `SetProviderOptions`, `PluginOptions` | `cold_options_are_applied_on_first_start`, `queued_options_timeout_does_not_apply_later` use the real Bun host. |
| Child cleanup and shutdown | `failed_wait_never_blocks_on_a_live_writer` injects a failed wait while the frame sender stays open. `renewal_tail_is_drained_before_bun_exits` checks the last line from Bun. `no_renewal_has_no_extended_shutdown` checks the short deadline. |
| `StopLetsARenewalEnd`, `StopWithoutRenewalIsQuick`, `HeavyHostIsReplaced`, `LightHostIsKept`, `HeavyBoundFitsTheContainer` | `unsaved_renewals_survive_shutdown_and_replacement`, `least_cgroup_limit_including_parents_and_v1`, JS renewal and RSS tests |
| `DrainStderrKeepsTheChildGoing`, `HostStartsPastAnOverlongStderrLine` | `oversized_console_lines_are_drained_and_redacted`, `raw_stderr_drains_past_the_line_limit`, `shutdown_is_bounded_with_an_unread_stderr_pipe`, `lifetime_and_log_limits_are_the_contract`. `diagnostic_stream_drains_long_lines_and_keeps_the_unterminated_tail` checks one process, a multibyte line over 4 MiB, the cleaned next line and an unterminated last line on shutdown. `runtime.test.ts` checks the console prefix and subsequent lines at UTF-8 boundaries. |
| `MuslBunKeptApartFromGlibc`, `pathBuns`, `inUseLocked` | `runtime_libc_selects_the_cache_and_release_together` simulates both Linux loaders. `home_bun_recovers_without_path_or_a_trial_directory` tries a real local executable. `missing_current_downloads_the_release_again` verifies a fresh checksum request. |
| `BunTarget`, `BunTargetForMusl`, `WindowsOnArmGetsNativeBun`, `BunDefaultSums`, `MinBunIsBunVersion` | `release_targets_are_pinned_including_musl_and_android` covers the ten target names and checksum table shape. Native CPU selection still needs platform runs. |
| `BunDownloadedAsMagpieBun`, `BunDownloadedBeforeTakesTheName`, `HostRunsAsMagpieBun`, `BunOnPathAfterDownloadFailed`, `DownloadBunDefaultSkipsOfficialSums`, `DownloadBunGoesThroughAFileLeftBehindNever` | `old_bun_cache_is_renamed_without_network`, `cached_runtime_uses_the_proxy_process_name`, `interrupted_or_corrupt_release_never_publishes_and_retry_uses_mirror` |
| `HostFallsBackWhenTheNewBunDies`, #1877 | `startup_exit_rolls_back_only_after_success`, `passed_trial_then_died_before_the_first_plugin`, `plugin_exits_do_not_quarantine_bun`, `explicit_bun_and_spawn_errors_never_roll_back`, `unsuccessful_fallback_keeps_state_and_original_error`, `closed_stdout_with_a_live_process_is_not_a_bun_crash`, `fallback_rejects_quarantined_or_too_old_versions` |
| `CheckBunTakesASettledRelease`, `pruneBuns` | `upgrade_prunes_only_unused_version_directories` checks active and released versions, non-version directories, files and Unix symlinks. |
| E1 crash suspension | `stable_runs_restart_the_crash_count_at_one`, `only_success_in_the_current_generation_breaks_a_crash_streak`, `lazy_restarts_coalesce_and_stop_after_three_crashes` |
| `CheckBunWaitsAndKeepsTheFloor`, `CheckBunSetsAsideOneThatFailsItsTry`, `TryBunOnRealBun` | `release_feed_waits_two_days_and_quarantines_a_failed_trial`, `cached_runtime_uses_the_proxy_process_name` |
| `BunIsGivenTheSystemsRoots`, `BunReadsTheSystemsStore`, `BunTrustsTheSystemsStore` | `system_trust_is_passed_to_the_child_and_respects_overrides` checks the child environment. `bun_verifies_loopback_tls_with_the_supplied_roots` checks rejection and acceptance with test roots. Native store contents require separate platform validation. |
| `PluginReportsModelLoad`, `PluginReportsAccountLoad`, `ModelLoadGoesStale`, `AccountLoadsKeptApart`, `AccountLoadsCapped` | `model_load_scopes_age_and_caps`, `upgrade_reuses_manifests_auth_and_local_install`, JS shared factory test |
| Windows auth file sharing | [auth_sharing.rs](../../tests/unit-rust/src/private/auth_sharing.rs) runs under `cargo test`. Four real handle conflicts hold up reads or replacement for 120 ms or through the retry limit. Each case verifies the primary, backup, stable lock file, immediate relocking and a subsequent save. |
| `ZeroedPluginAuthReadFromBackup` and sign-in recovery | `auth.test.ts` covers the Bun reader. [auth_disk.rs](../../tests/unit-rust/src/private/auth_disk.rs) exercises Rust backup rotation, exact preservation of damaged bytes, identical re-login and refusal to overwrite two unreadable copies. Deletion of the primary leaves the backup alone. Recovery requires valid UTF-8 and a valid object. |
| `TwoPluginsOneProvider`, `PluginOptions`, `ZeroedPluginListReadFromBackup` | JS shared factory tests, `legacy_list_backup_and_registry_precedence`, `upgrade_reuses_manifests_auth_and_local_install` |
| `RegistryPrecedence`, `SetRegistryRefusesWhatIsntOne`, `BunTakesTheUsersRegistry`, `LookupsAskTheUsersRegistry`, `ResolveCommunityNames`, `ResolveRefusesWhatItCantName`, `ResolveListUnread`, `GitPluginLeavesTheTypedTokenOut`, `OldPluginTokensLeftOut` | `legacy_list_backup_and_registry_precedence`, `resolution_and_git_credentials_are_safe`, `legacy_null_lists_and_repository_userinfo`, `local_registry_install_update_and_remove` |
| `pruneDist`, `mendDist` | `dist_prunes_only_unreferenced_archives`, `dist_keeps_both_lock_and_manifest_references`, `dist_reconciles_stale_package_resolution` cover #3622, duplicate sources of references, and Unix links. |
| `DistInstallsAPackageNPMDoesntHave`, `DistRefusesATarballNotItsIndexs` | `community_fallback_requires_the_index_digest` uses a missing npm package, a corrupted archive and a valid local archive. |
| `CheckUpdates`, `CheckUpdatesFollowsTheUsersChoice`, `AutoUpdateChoiceKept`, `Pinned`, `AutoUpdateKeepsTheHostWhileInUse`, `AutoUpdateWithNoHost` | `local_registry_install_update_and_remove` and `resolution_and_git_credentials_are_safe` cover version switches, held updates, saved options, explicit opt-in and removal. |
| `TestUpdateBunHoldsBackSaysWhy`, scoped npm, manual pins | `minimum_release_age_blocks_dist`, `classify_before_redaction_and_line_limits`, `auth_package_is_not_an_auth_field`, `scoped_install_keeps_public_dependencies_and_credentials_separate`, `manual_update_unpins_only_after_install_and_repairs_latest` |
| npm update ordering (`update.Newer`) | `prerelease_must_not_downgrade`, `prereleases_advance_numerically_then_to_stable`, `stale_waiting_cannot_undo_a_newer_install`, `npm_candidates_use_the_highest_valid_source`, `npm_waiting_rejects_invalid_or_equivalent_versions_before_bun` |
| `GitUpdateInstallsTheBranchsCommitNow`, `GitUpdateKeepsACommitPin`, `GitPluginUpdateOnlyWhenItsRepositoryMoved` | `branch_updates_follow_the_installed_revision`, `fixed_commit_never_tracks_main` use a real `git+file` repository and Bun. `automatic_history_records_the_commit_installed_after_check` advances the default branch during the update on Unix. |
| `OldPluginTokensLeftOut`, `refreshGitCache` | `legacy_http_credentials_are_removed_before_bun` covers matching HTTP(S) dependencies, lock entries and unambiguous bare origins. `ssh_username_refreshes_only_an_exact_safe_origin` routes an SSH fixture through local file transport. Keep the username, path case and `.git` suffix significant. Skip unknown Git configuration. |
| `GitCommitAsBunWritesIt`, `GitUpdateSaysWhenItDidnt` | `git_metadata_uses_only_the_packages_own_revision` covers short GitHub SHAs. `stale_clone_is_refreshed_once_and_only_for_this_origin` simulates stale successful exits on Unix and checks real Git refs, isolation, retry and failure. |

### Remaining coverage and boundaries

- The old `systemca_darwin` trust export and Windows ASCII PEM path workaround
  applied to older Bun versions. E1 uses Bun's native system trust switch on
  Windows and macOS, and also supplies the distribution bundle on Linux.
  The old export fallback for an explicitly selected pre-1.4.2 Bun is absent.
- The full `bunload` and `bunmusl` OS diagnostic matrix, live Git services,
  mirror races, malformed lockfile tails, install-cache pruning, concurrent edits
  and filesystem fault injection are outside the exercised cases above.
- E2 owns `StuckModelListHoldsNoOther`, `chunk_frame`, `host_flow`, `host_send`,
  the streaming and admission tests in `host_test`, `providers_*`, `pi`,
  `market_*`, `github*`, account scoping, renewal single-flight, model list
  refresh, proxy routing and gateway notifications. They need real provider
  calls or gateway state. T4 owns tool and middleware hook dispatch. UI and
  terminal actions, including update prompts and page tests, need their callers.
