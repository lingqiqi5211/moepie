# Codex login and storage

## Entry points

The `serve` process and `accounts add codex` explicitly supply `host_codex`.
`Paths` supplies the home directory. The primary directory is `CODEX_HOME` when
set, otherwise `.codex` under that home. Portable and container installations
can supply either path. `MOEPIE_TEST_NO_HOST_ACCOUNTS` in a sandbox child
turns off both host entry points, including the platform credential backend.
Changing `HOME` alone would still leave the macOS login keychain accessible.
Use `Codex::isolated` and `ChatGpt::fixture` with synthetic identities, a fake
`security` executable and a random IPv4 loopback endpoint in tests.

`Runtime::with_codex` collects local facts outside the publication lock.
`Library::with_views` projects the resulting `Source` without file or network
access under the account lock. Disabled discovery or unreadable settings stop
local discovery. A conflicting, disabled or reserved provider prevents implicit
registration. A valid local account or saved bookmark can supply an in-memory
account-only provider. Only a successful explicit addition can insert that
provider into `v2/providers.json`. The insert checks absence again under lock.

Additional homes are found under the user home or beside the primary, in a
subdirectory named with the `codex` or `.codex` prefix or one level below it.
An `auth.json` file or a `sessions` directory establishes a home. Within the
same scan, a directory with explicit `auto` configuration and system storage
enabled also qualifies if its canonical path matches a current Codex bookmark
or a valid removal digest. Backup bookmarks are used for account recovery.
Discovery still scans children of a parent that qualifies through `auto`.

`Registry::builtins` supplies the CLI and gateway hosts. Use one gateway's
`Running::sign_in` across reloads. After admission, call `Codex::checkout`
on a blocking thread with the current library, `AccountKey` and clock. Keep
`auth.account_id`, `auth.access()` and `auth.observed()` private. For an
eligible renewal call `Renewals::renew_for` with that key, observation and
`Reason::{Expiry, Unauthorized, Scheduled, Forced}`. Recheck the complete
seat before retrying the request. A rejected access-only credential goes to
`reject_access_only` with the observation from that request. It must never
reach the token endpoint. B2 owns requests, usage and retry decisions. B3 owns
scheduling, credits and app notifications. F2 can call the blocking `switch`,
`forget` and `import_access_only` methods with a checked library. Reimporting the
same unexpired access token for its unique saved access-only seat returns the
existing key without rewriting credentials or clearing a prior rejection. A
different seat with the same token, conflicting ownership or a home holding the
seat still prevents import. The [offline file importer](account-import-coverage.md)
works directly with saved rows and reports `Exists` at the selected file and
entry positions.

## Login, switching and renewal

The browser grant uses S256, the exact `localhost:1455/auth/callback` redirect
and a ten-minute clock. An unavailable socket leaves paste enabled. The device
grant opens no listener. It accepts `user_code` or `usercode` and numeric or
string intervals, waits at least a second, and stops at fifteen minutes even
if a poll is in flight. The first 404 suggests browser login. Poll 403 and 404
remain pending and reset the run of five transport errors. Approval exchanges
one authorization code and verifier with `/deviceauth/callback`.

The identity is the normalized email and full workspace ID. A display suffix
only disambiguates labels. A returning seat keeps its saved name, ID and
preferences when its plan changes. A verified new primary login starts with
`on=false`. A new additional login starts enabled. The account and proxy use
the same final name. A partial legacy row reserves its existing name and ID.
Management can start in the scope of a visible saved account with verified
credentials and add a new seat. The new seat receives its own ID and any explicit
proxy choice. Only the scoped seat can be reauthenticated in that attempt.
A seat already stored, hidden or held in another local login cannot be changed
through a different target ID. An opaque legacy target cannot add a seat.

`Pending` captures the directories, storage modes, local credentials and
removal markers before authorization. `claim_codex` runs the ticket checks
before claiming against cancellation. The host releases the provider and
account locks for local IO and checks both files again before commit. An
existing local seat goes back to its home. A different seat leaves an occupied
primary alone. A refused write cannot create a bookmark. Compensation can undo
only the exact write the attempt observed. A separate proxy failure after a
successful account commit returns `ProxyNotSaved`.

Switching saves the latest outgoing credentials and transfers the incoming
on/off deadline under `logins.json.renew.lock`. It rechecks the target, old
bookmark, directory and storage bytes before replacement. A verified fresh
outgoing credential clears prior refusals for older tokens and preserves the
row's hidden flag. A refusal for the current credential remains in force.
Removing an additional directory records its credential digest in
`codex-homes-removed.json` and preserves its file. Discovery, login, checkout,
renewal and switching ignore that secondary generation. A new sign-in there
has a different digest. Selecting the directory as `CODEX_HOME` uses its
verified primary login regardless of the secondary removal marker.

The same cross-process lock covers refresh. After saving a discovered seat for
the first time, refresh checks the new capture and writable destination again
before requesting a token. A waiter that finds a newer token for the same seat
reuses it. A permanent refusal marks only the rejected
generation in `codex-signin-gone.json` or the saved row. A successful exchange
writes the original storage location and updates the bookmark. A late conflict
returns `Recovery` and retains a private `codex-recovery-*.json` containing the
rotated login. Do not retry with the spent token. An external program can
still race the last read and the write. No lock spans independent applications.

| `cli_auth_credentials_store` | Read and write behavior |
| --- | --- |
| Missing or `file` | Read and atomically replace private `auth.json`. |
| `keyring` | Use `Codex Auth` and `cli\|` plus the first 16 hex digits of the canonical directory's SHA-256. Unknown access stops the write. |
| `auto` | Prefer the item. Only a confirmed missing item allows a new login to try creation and then the verified file after another missing check. Refresh stays at its original location. |
| `ephemeral` | No persistent login can be selected. |
| Invalid config, unknown backend or `secret_auth_storage` with system storage | Preserve uncertain storage. Checkout can use a verified read-only `auto` fallback. Rotation checks the destination is writable before contacting the token endpoint. If the configured keychain cannot be read, a fallback file cannot establish ownership for a write or rotation. |

A confirmed API-key login has no ChatGPT seat. Checkout and independently
saved ChatGPT operations can proceed alongside it. Switching preserves an
occupied primary API-key file. Malformed credentials retain their errors, and
write paths reject unknown ownership.

Forgetting the last primary keyring login removes only its verified item.
In `auto`, an existing fallback must have the same seat, access token and
refresh token before the item can be removed. Recheck the file before and after
removing the item. Protected or changed fallback files are preserved. Clear this
operation's recovery copy after a confirmed no-change failure and retain it if
a store changed or its final state is uncertain.

An `auto` write that replaces a verified file with a keychain item can retire
that file. Sign-in and renewal wait for the bookmark to commit. For a secondary
home, the same renewal update records the verified canonical `home` on the
checked row. This lets a later checkout use the keychain after the file is gone,
including for a bookmark whose previous `home` was missing or stale. Switching
saves the outgoing credential before writing the new item. Cleanup rechecks the
canonical directory, configuration, current item and exact bytes of the file
observed before the write. A rollback still has the original file available.
If a file changes before cleanup, preserve it and report the conflict. A
switch may already have written the new item when this happens. Other files
beside the item remain subject to the usual exit checks. The fake `security`
`secondary_auto` group reopens checkouts after sign-in and renewal, rotates the
item twice, covers removal followed by refused reads, and checks the directory
scan and a concurrent bookmark edit.

A bookmark can still name an empty `auto` home after the account moved. When
switching, signing in or renewing changes that bookmark, the operation checks
the current row and temporarily keeps that one former directory in its local
comparison. The directory must have been discovered through the bookmark and
had a confirmed missing item. The recheck uses the current directory scan and
checks the old directory's storage again. An unchanged local store allows a
refused switch to restore the previous on/off state and deadline. The
`stale_home` tests cover this path and verify fallback preservation when an
outside change adds a directory or item, moves or duplicates the bookmark, or
leaves the bookmark missing or unreadable.

### Diagnosing a failed switch

The `security::diagnostics` tests take a byte snapshot after a refused write
and its compensation. They inject one fault before the next switch. Refusing
`stat` or `find`, or removing the helper, yields `Unavailable`. A successful
`find` with empty or truncated JSON yields `Storage`. All five leave the item,
both bookmarks and the login file intact. A new switch after clearing the
fault succeeds. The fixture reports operation names, timings, exit codes,
I/O errors and byte counts only.

The refused-write fixture observes changes in the serialized `accessOnly`,
`home`, `on`, `paused`, `plan` and `seen` fields. The outgoing credential,
logical switch state and pause deadline are restored. The other row is
unchanged. If the second capture fails after saving the outgoing account,
the switch reports `Conflict`. With one failed read, the third read confirms
ownership and compensation restores `on=false`. When that read also fails,
`on=true` remains on the outgoing row, as can happen in 0.1.20. Both cases
preserve the credentials and allow a new switch once reads work again.

`failed_long_create_preserves_auto_fallback_and_does_not_delete_a_concurrent_item`
exercises [long writes](signin-coverage.md#macos-keychain-writes). After a
refused or timed-out second write, successful placeholder cleanup and a
confirmed missing item allow `auto` to save the new login in `auth.json`.
A changed item or refused cleanup leaves the old file intact and fails the
save. A remaining `{}` can mask the file until the item is repaired.

The first iDroid failure remains unexplained. Empty and truncated reads do
not account for that `Unavailable`. A nonzero exit, failure to start, timeout,
signal or pipe error could account for it. The observer cannot see the cache's
own five-second wait, failure to start its reader thread or failure to create
the runtime. The fixture allows three seconds for `stat` and five for `find`,
so the caller may stop waiting first. No event can also mean that the request
never reached the helper. No retry or timeout change was made.

## Legacy workspace collisions

In 0.1.17 `writeLogins` assigns IDs before the reader adds workspace suffixes.
Two Team rows in `codex_workspaces_test.go` can therefore carry the same ID
on disk. A group with the same normalized name is eligible only when each ID
is missing or equals the old name hash, every seat is known and distinct and
no other row owns that ID. Explicit collisions stay unresolved. Both new IDs
use the entire seat. Labels include a short workspace prefix and the seat ID
so changing file order cannot transfer one workspace's name to another.

Discovery leaves the original bytes alone. Refresh does not migrate sibling
rows. Deleting the penultimate member would make the last row look like the
sole owner of the old name and ID. That deletion writes the survivor's new
`user` and `id` in the same locked file replacement. An ambiguous model,
mode, proxy or cap prevents using the affected account. Old weights do not
follow either seat. Selectors for the old ID cannot select either new ID.
While a generated label survives, the old name stays reserved. Once the
whole group has been removed, the file contains no name history. A future
login can reuse the label and encounter remaining name-based settings.

`workspaces::legacy` covers the original duplicate hash, missing IDs and a
mixed pair, each with active and inactive deletion. It reopens the gateway
and tries the old selector and a late refresh. It also checks equal prefixes,
reordered rows, four ambiguous settings and six invalid groups. For a
separate check with the [offline Go reader](accounts-coverage.md), set
`MOEPIE_ACCOUNT_ORACLE` and run the `codex_signin` target with
`survivor_legacy_readback -- --ignored --test-threads=1`. The reader compares
all known fields in six survivor files to the original rows with the expected
IDs and names. This does not run the old application.

## Offline comparisons

Run `cargo test --offline --locked -j2 -p moepie-unit-tests --test codex_signin -- --test-threads=1` in the isolated runner. The references below are Go tests from
0.1.17 (`53919f2f82`) and #54 (`75456ba9fe`), omitting `Test`. They identify
source comparisons. The Rust tests use synthetic data and loopback responses.
See [shared host coverage](signin-coverage.md) for callback, cancellation,
proxy and locking tests and [account coverage](accounts-coverage.md) for A1.

| Go reference | Rust test or remaining owner |
| --- | --- |
| `CodexSignInGoesOnWithItsPortTaken`, `CodexSignInFromPastedAddress`, `SignInIgnoresAForeignCallback`, `PastedAddressAndCallbackFinishOnce`, `CanceledSignInAddsNoAccount` | `network::grants::browser_pkce_checks_state_exact_redirect_and_exchanges_once` and shared `signin::flows` exercise occupied ports, paste, state, replay and late callbacks. |
| #54 `CodexSignInByDeviceCode`, `CodexDeviceSignInLifetime`, `CodexDeviceSignInCanceled`, `CodexDeviceSignInOff` | `network::grants::device_*` covers both code spellings, first 404, pending 403/404, five consecutive failures, recovery and expiry during a real poll. Shared `signin` covers cancellation and clock limits. |
| #54 `NewAccountKeepsTheProxiesSet`, `SignInGoesThroughItsProxy`, `DeviceSignInGoesThroughItsProxy`, `SaveKeepsAccountIDs` | `workspaces::same_email_team_seats_keep_proxies_preferences_and_siblings_after_relogin` and shared proxy tests check final-name ownership, inherited choices and sibling bytes. `network::grants::managed_codex_login_can_add_a_new_seat_without_reassigning_the_target` exercises `SignIns::start` with a current revision, a different session, a concurrent row edit and protected seats. |
| `CodexSignInSignsInWhenSignedOut`, `CodexHomeEnvSignIn`, `CodexOtherHomeSameAccountListedOnce`, `CodexHeldFolderAccountRemoved`, `CodexHeldInOtherFolderSignedOutThenSignedInAgain` | `first_login_only_commits_after_claim_and_checks_provider_and_local_generation`, `discovery_is_opt_in_and_never_creates_a_provider_on_disk`, `workspaces::other_home_removal_tracks_only_its_generation_and_relogin_writes_that_home`. B2 owns `CodexOtherHomeAccountReadsQuota`. |
| `CodexWorkspacesOfOneEmail`, `CodexWorkspacesSavedAlike`, `CodexTeamWorkspaceBesidePersonal`, `CodexLoginSavedBeforeWorkspaces`, `CodexSignInPlan`, `CodexLogins`, `CodexDuplicateLoginsCollapse` | `workspaces`, discovery and `signing_in_does_not_normalize_an_unrelated_legacy_workspace` check full identity, naming, changed plan, duplicate directories, hidden and incomplete rows. Session attribution in `CodexWorkspaceSessionIdentities` belongs to usage accounting. |
| `CodexKeychainAccountIsCodexs`, `CodexSignedInInKeychain`, `CodexKeychainAskedSeldom`, `CodexKeychainPromptWaitedFor`, `CodexKeychainRetry` | `security::keychain_canonical_name_single_prompt_stat_refusal_and_retry` uses four concurrent readers and a delayed fake executable. |
| `CodexKeychainFallback`, `CodexStoreNotReadIsLeftAlone`, `CodexSignInKnown` | `security::auto_falls_back_only_when_missing_and_keeps_uncertain_files_read_only`, `security::disabled_unreadable_or_conflicting_settings_never_start_security`, `conflicting_provider_and_api_key_do_not_become_chatgpt`. |
| `CodexKeychainRefreshWritesItem`, `CodexKeychainSwitch`, `CodexKeychainSignOut`, `CodexSignOutLastAccount`, `ForgetAccountSignsCodexOut` | `security::keychain_switch_and_rotation_keep_the_item_and_refused_writes_are_recoverable`, `security::keychain_signout_preserves_unconfirmed_fallbacks_without_leaving_recovery_copies`, `security::auto_signout_deletes_the_verified_fallback_and_preserves_a_concurrent_change`, `switching_saves_latest_bytes_and_signing_out_does_not_restore_a_sibling`. |
| `CodexAccessOnlyNeverRefreshed`, `CodexAccessOnlyRunOutLapses`, `CodexAccessOnlyNotSwitchedTo`, `CodexImportAccessOnly` | `access_only_reimport_keeps_id_and_never_switches_or_steals_a_home`, `access_only_reimport_rejects_unconfirmed_saved_owners`, `workspaces::access_only_expiry_is_inclusive_and_never_spends_an_embedded_refresh_token`. See [offline file imports](account-import-coverage.md) for export formats and per-file results. |
| `CodexRefreshNeverUndoesASwitch`, `SavedRefreshOfCodexOwnRenewsCodexOwn`, `CodexRefreshWaitsForAnotherMagpie`, `CodexRefreshOutlivesItsCaller`, `CodexRefreshSaysWhy` | `late_rotation_keeps_the_new_token_private_without_restoring_the_old_login`, `network::separate_processes_spend_a_local_refresh_token_once`, `network::rotate_once_across_waiters_and_keep_current_on_permanent_failure`, shared `signin::renew`. |
| `CodexRefreshGoneRule`, token-endpoint portion of `CodexSignInGoneWhenRefusedForGood` | `network::permanent_refusals_follow_the_endpoint_code_and_current_generation` covers 13 status and body combinations, a refusal marker bound to the old credential and checkout after replacement. B2 owns the usage request that triggers renewal. |
| `CodexUsageRenewsTokenCalledExpired`, `CodexUsageExpiredOnce`, `CodexUsageOther401NotRenewed`, `CodexUsageRevokedRefreshedFirst`, `CodexUsageRevokedSignedOutTillSignedInAgain`, `CodexUsageRevokedAfterRefreshSignedOut`, `CodexUsageOtherFailuresMarkNobody` | B2 classifies usage responses and requests one retry. B1 classifies the token endpoint only. |
| `SpendExpiringCodexResetsSkipsLapsedAccessOnly`, `SpendExpiringCodexResetsRenewsExpiredToken`, `SpendExpiringCodexResets`, `CodexResetsUntilUnread`, `CodexSwitchedWhenUsedUp`, `CodexSwitchedBackWhenItHasRoom` | B3 owns scheduled renewal, quota-based selection and app follow-up. |
| `ChatGPTSignOutGoesThroughItsProxy` | SIWC remote revoke, dispatched by `logins.go` for `ChatGPTAPIID` and implemented in `chatgpt_api.go`. |
