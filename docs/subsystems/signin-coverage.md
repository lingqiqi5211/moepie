# Sign-in and credential renewal

`moepie_server::signin` hosts interactive sign-in and renewal for adapters
that use `logins.json`. Construct one `SignIns` and one `Renewals` per gateway
runtime. Keep both across provider reloads. Await both `shutdown()` calls
before dropping the runtime. `gateway::Running::with_host` owns these hosts in
`sign_in`. The management routes and request-path calls are still pending.
`Registry::builtins` registers [Codex](codex-signin-coverage.md) when the runtime
has an explicit local account source. Production `accounts add codex` uses the
same registry. `Runtime::open`, `Installation::open` and library CLI entry
points stay isolated. Tests supply a loopback adapter to `accounts::add`.
Bun owns plugin secrets, renewal and `plugin-auth.json` independently.

The Antigravity adapter is registered when the process entry point finds a
local `agy` executable. `accounts add antigravity` and the session-scoped
sign-in host check `agy --version` in a private home and require 1.5.30 or
later. `agy login --no-browser` runs in the same home with file token storage
forced and accepts only a unified grant. Old standalone `logins.json` rows
can supply a virtual provider without writing provider settings. Discovery
still honors the account setting and provider disable state. When the primary
login file temporarily fails to load, an existing virtual provider remains
visible and the account library reports stale or unavailable data. Submit
the code or its complete callback through the existing sign-in host. The callback is checked against the CLI's redirect and state
when supplied as a URL. The worker drains the child and removes its home
before the conditional account commit. A returning unified seat keeps the
older `auth` when the row has usable legacy credentials and updates the
`agyUnified` sidecar. The login write preserves sibling rows as raw JSON,
including their existing IDs, pause fields and unknown fields.

Antigravity homes, Claude account workspaces and Claude reply directories
use `fs_store::create_private_workspace`. On a local Windows volume with
persistent ACLs, creation grants full access to the current user, SYSTEM
and Administrators. Files and subdirectories inherit these grants. The
workspace inherits no grants from a shared parent. Remote and non-ACL
volumes keep their own defaults. Unix requests mode `0700`.

[Windows workspace tests](../../tests/unit-rust/src/private/windows_workspaces.rs)
check the three directories under a shared parent before writing a marker,
then verify cleanup. They also check that the parent retains its permissions
and a second creation at the same reply path fails without changing its file.
`cancel_drains_the_credential_home_before_wait_done` covers cancellation on Unix.

Before querying a local Windows program, `Home::check_version` reads up to
4 KiB. If the PE32 or PE32+ header identifies a GUI executable, sign-in
returns `Unavailable` without starting it. A missing, unreadable or
unrecognized header leaves the normal version check in place. Discovery
looks for `agy.exe` in absolute directories. The check does not inspect a
WSL launcher or resolve batch wrappers. Batch and Electron wrapper handling
belongs with support for those launchers.

[Header tests](../../tests/unit-rust/src/private/agy_version.rs) cover both
subsystems, broken signatures, short files and the 4 KiB boundary. On
Windows, synthetic GUI and console programs in a directory with spaces
confirmed the start markers for both a supplied path and discovery through a
quoted PATH entry. A separate parent and child held loopback connections
until the five-second timeout or cancellation ended both processes.
[Unix process tests](../../tests/unit-rust/tests/proc/version.rs) exercise
those two paths. `a_command_that_ends_leaves_nothing_running` also checks
that a normally exiting command leaves no descendant behind.

Antigravity callers can read eligible unified material with
`accounts::antigravity::Saved::renewable` and obtain its fingerprint with
`Token::observed`. Use `Token::live_at` to check for a nonempty access token
and a parsed expiry strictly after the current time. The renewal adapter
forces expiry to `2000-01-01T00:00:00Z`, runs `agy usage --json` through the
account's route, and reads the unified file back. The CLI must exit cleanly
and supply a live credential for the same seat. A revocation on the primary
`auth` also blocks its unified credential. An independent unified sidecar
with a different refresh token remains eligible if `auth` is a legacy grant.
The 25-second subprocess
limit includes output collection, followed by bounded process termination.
The account writer updates `agyUnified` and any unified `auth` in one
conditional write.

The native switch entry is `signin::antigravity::switch_system`. Supply the
home and the observed Desktop state. `signin::antigravity::switch` accepts
an explicit slot backend for isolated callers. `AppliedSwitch::recheck`
accepts current liveness of the displaced process. An older process can write
back updated token bytes. The guard recognizes its credential by slot,
normalized account and refresh token, and keeps the selected credential's
latest observed bytes. If a displaced credential returns along with a
selector change, the guard restores the selected slots and selector
together. An unfamiliar credential or a selector-only change ends the
guard without further writes. `AppliedSwitch::switch_next` carries forward
displaced writers for both slots while the previous guard and selection
still match. This includes repeated selections and a unified slot preserved
for Desktop. The newly selected login is excluded from displaced writers.
A clean rollback leaves the previous generation active. Original
credentials remain in private recovery copies. A legacy-only switch
preserves the independent Desktop session when Desktop is present or its
status is unknown.

F2 can own one `management::account_switch::SwitchHost` per local store and
supply a `ProcessProbe` with the observed Desktop state and each possible
writer's PID and start identity. After local authorization, `switch` makes
one explicit C1 switch. The host polls every 30 seconds while an observed
writer is still alive. A refused or timed-out store recheck backs off for ten
minutes, and an ambiguous write stops observation. `shutdown` waits for the
current operation and stops polling. F2 supplies the native process probe and
route authorization.

The host records timeline events using the actual selected agy login confirmed
by readback, including an external change confirmed when a guard ends. A
Desktop preservation outcome records a change only when agy's active login
changed. A write failure in the timeline is reported through the receipt or
watch status and leaves the confirmed system switch in effect.

`Cli::wsl` describes an isolated mapping for a trusted launcher. Native WSL
registration still needs guest discovery and guest process-tree termination.
Windows Credential Manager writes raw UTF-8 JSON once per changed slot to
`gemini:antigravity` or `gemini:antigravity-unified` with Local persistence.
Its native worker keeps the operation gate until the dispatched call ends.
macOS restores the original go-keyring item bytes, unwrapping the hex printed
by `security -w` when needed. Before changing either slot, preflight the
forward write and rollback through the [shared writer](#macos-keychain-writes).
Compare the current bytes immediately before writing. If a slot was absent,
create without replacement. A competing creation stops the switch.
Linux selects the `login` collection by path or the `default` alias when
`login` is absent. It uses `service=gemini` and `username=<slot>` with raw
UTF-8 JSON. The session D-Bus probe allows two seconds and each Secret
Service operation allows 15 seconds. WSL uses the legacy file slots. Elsewhere,
an unset or empty bus address probes the default session socket. File fallback
requires an absent session bus or an absent and non-activatable Secret Service.
A locked, refused or timed-out service stops the switch. Secret Service has no
atomic create-if-absent or compare-and-set. The backend compares the item just
before writing and creates without replacement. A simultaneous creation can
leave duplicates, which cause readback to stop for recovery without deleting
either item. File-backed creation publishes only into a vacant path. A write
with an unknown outcome stops the switch and retains the recovery copies.
Native credential semantics still need verification in isolated platform
sessions.

## macOS keychain writes

Codex, Claude and Antigravity share `secrets/write.rs`. The complete escaped
command, including its newline, can use at most 4,095 bytes on `security -i`
stdin. Check stderr even on exit zero. Empty values, control bytes and longer
commands take the script path. `/usr/bin/osascript` receives the 0.1.20
`keychain_long.js` script and its input on stdin to update an item in place.
Only a missing or unparseable status before the deadline permits the old
argument fallback. That fallback exposes the value to process inspection.
An explicit status blocks fallback even if the runner exits unsuccessfully.
The isolated CI keychain disables fallback. Fixtures require an explicit runner.

For a new long value, `security` creates `{}` without `-U`, then the script
updates the value. Codex and Claude allow a competing creator. After a
non-timeout creation error they try the update once more, independent of the
error language. If the item is still missing, return the creation error.
Antigravity requires a successful creation when the slot was absent.

One deadline covers writing, including any fallback. The production limit
is 10 seconds for Codex and Antigravity and 15 seconds for Claude. After a
failed second write, allow up to two additional seconds for cleanup. Remove
only a placeholder this call created and read back unchanged. A refused
cleanup can leave the placeholder in place. The writer still returns the
write failure. This cleanup and the handling of explicit statuses on nonzero
exit differ from 0.1.20. Readback and removal are separate operations.

The Unix `signin_security::write` tests use synthetic processes for both
commands. They check the byte boundary, late stderr, explicit statuses,
concurrent changes, deadlines, cleanup and diagnostic redaction.
`claude::accounts::long_keychain_switch_uses_the_explicit_script_and_preserves_the_profile`
checks the home and staged entries separately. See [Codex switch recovery](codex-signin-coverage.md#diagnosing-a-failed-switch).
The hosted `github_temporary_keychain` test checks two non-ASCII long values,
access-list markers, the other account, the default keychain and search list.
Local fixtures do not verify the system script or the native access list.
Code inspection confirms that `isolated` blocks argument fallback and that
`system()` and `system_security()` select `/usr/bin/osascript`. The hosted
check compares the inherited search list and default before and after the
run. It also checks that the sandbox settings have no temporary entry after
deletion. A missing default is permitted.

## Calling the hosts

Pass a trusted session and the authorized `AccountKey` in `Scope`. Management
uses `start(scope, revision, input)` with an existing ID. The management router
must validate a strong parent-provider `If-Match` for `loginAccount` and
`submitAccountCallback` before calling the host. Reject missing, wildcard and
weak tags as invalid, and return 412 on mismatch. `submit` consumes the
callback and has no HTTP header context. Cancellation needs no revision.
Only local CLI `add` uses an empty ID and takes the revision after reload.
Use the same scope and returned login ID for `status`, `submit`, `cancel`,
`wait_done` and `warning`. Cancel before changing method or proxy. A terminal
interrupt waits only for that attempt. The host reserves the scope before
calling `begin`. Shutdown interrupts pending starts and drains reservations
and saves. The limit of 256 includes starts in progress.
A new start removes finished entries 15 minutes after their original deadline.

Implement `Adapter::begin`, `exchange` and `identify` using the supplied
`Network`. It uses the pinned outbound clients, checks certificates, rejects
redirects and allows 30 seconds and 1 MiB per response. The adapter owns PKCE,
vendor messages, device polling responses and workspace identity. Return only
safe challenges to the initiating session. Keep raw callback addresses,
tokens, polling secrets, proxy URLs and vendor errors out of diagnostics.
`Adapter::seat` decodes the stable identity from a saved row without IO.
`Connection` carries that identity, a proposed name and private fields. The
store supplies the local ID and uses `Source::agent()` for the record.

By default, distinct seats with the same name conflict. To support multiple
workspaces with the same base name, `Adapter::naming` can return a pure function
of the current source's `(seat, user, hidden)` rows, incoming seat and proposed
name. It runs under both writer locks after the source snapshot check. Do no
IO and take no locks. Preserve the saved name of a returning seat. Resolve a
new collision before the host checks the final name and applies the proxy.
Both files use that name. CLI reauthentication can restore a hidden seat.
An explicit management target must be visible. A successful sign-in removes
`hidden`, `refused` and `lapsed` from that row.

Browser sign-in lasts ten minutes. For a dynamic port call `Loopback::reserve()`
inside `begin`, build the redirect with `127.0.0.1` and `listener.port()`,
then move the listener into `Challenge::Bound`. For a fixed port return
`Challenge::Browser`. A busy or reserved port leaves paste available.
Cancellation closes the listener before returning. Up to eight HTTP connections
can wait for three seconds each. A valid GET claims the one-shot sender, then
releases the code after the response completes, fails or times out.
The callback must match the exact redirect and state, including the original
host spelling. Paste checks the 16 KiB limit before trimming outer whitespace
and never fetches the address. With no listener, terminal EOF cancels the
attempt. Invalid or oversized lines allow another try.
Device mode opens no port, polls at least a second apart, adds five seconds
on `SlowDown` and honors the shorter of the supplied lifetime and 15 minutes.

`Ticket` checks the provider revision and the source's saved rows, including
hidden siblings. A changed source requires a restart. An explicit proxy edit
passes the provider save checks before either file changes. Lock the provider
first, then check the rows and claim the commit atomically against cancellation
inside the login writer. A late cancel cannot reverse a winning commit. Failed
login writes publish nothing. If the account commits and the proxy write then
fails, return `connected` with the saved ID. Read `Warning::ProxyNotSaved`
separately. `AccountLogin.failure` is reserved for `failed`.

Adapters can use `prepare_activation(root, target)` to capture a local login
before the challenge. The host runs `Activation::activate` on a blocking thread
only after `Ticket::commit` succeeds and releases both writer locks. The adapter
must recheck the captured login before activating the saved key. Activation
failure leaves the account connected and returns `NotActivated`, or
`ProxyNotSavedAndNotActivated` if the proxy also failed. See
`codex_signin::activation` for cancellation, storage failure, an external
change and both warnings together. Codex uses its own conditional write before
bookmark commit and compensates that write on conflict.

### Choosing a proxy

Use `moepie_core::logins::proxy::Route::choose(provider, Some(user), None)`
with a verified final workspace name for ordinary requests and renewal. Pass
`route.choice()` to outbound clients. Omitted choices inherit workspace,
provider, then global settings and leave the provider file alone. An explicit
account ID must resolve on this provider before copying its setting. Display
only `route.label()`.

| Explicit choice | Saved under the trimmed lower-case final name |
| --- | --- |
| Provider | Remove this name from both maps. |
| Direct or custom | Store `direct` or the checked URL in `accounts.accountProxies`. |
| Global | Store `global` in the private v2 `accounts.accountProxySources` map. The next request uses the current global proxy. |

An edit clears the other map's entry for that name. Preserve siblings and
unknown fields. Reject ambiguous normalized keys, conflicting stored choices
and invalid values when resolving a route. The old map alone cannot express
an explicit global choice when a provider proxy exists.

### Rotating credentials

After admission call `Renewals::renew` with the stable key and `Observed`
from the credential in use. `Refresh::inspect` checks the seat, eligibility
and current credential locally. It must reject revoked, held and access-only
credentials. `Refresh::refresh` returns raw auth, optional plan and the new
credential for that seat. Use the same credential bytes for observations in
both paths. Never log an observation or a checkout.

Up to 128 distinct `(AccountKey, Observed)` pairs can wait. Concurrent
callers share success or failure. Completion removes the entry. Losing a
waiter leaves the worker running. Acquire `logins.json.renew.lock` with a
60-second limit, reload and check out again. Reuse a newer credential for the
same seat. Only this coordination lock spans the network exchange (45 seconds
maximum) and persistence. Missing OS locking or a timeout stops renewal.

Call `SavedLogins::renew` with the original row. On conflict, retry the write
once only if both checkouts have `Discovery::Enabled`, the same runtime,
provider, ID, agent, seat and byte-identical raw row. Resolve the proxy only
when starting a network exchange. A confirmed backup can rotate only in its
own generation. Never repeat the exchange or use `save`
as a fallback. See [account storage](accounts-coverage.md).

## Antigravity coverage against 0.1.x

| Older cases | Coverage or owner |
| --- | --- |
| `TestAgyUnifiedPayloadIsAgysShape`, `TestAgyParseIDTokenFallback`, `TestAgyDecodeAndFileStore` | `antigravity` checks unchanged payloads, expiry conversion, ID-token email fallback and keyring encodings. |
| `TestAgySignInDelegatesToAgyCLI`, `TestAgyUnifiedSignInBesideTheOneFromBefore` | `antigravity::host` drives a delegated sign-in and checks scope, account identity, proxy, account reuse, cleanup and persistence after reopening. |
| `TestAgyRefreshUnifiedCLI` | The host tests cover single-flight renewal, live readback, revocation on the primary grant, an independent sidecar and a late renewal racing an external edit. |
| `TestAgySwitchWritesTheUnifiedSignInItKeeps`, `TestAgySwitchWithoutUnifiedNoAppTakesTheFlag`, `TestAgySwitchWithoutUnifiedLeavesTheAppItsSignIn`, `TestAgyFailedSwitchPutsBackBothEntriesAndTheFlag` | `antigravity::switch` covers the two slots, Desktop preservation, selection, backup and byte-exact rollback. |
| `TestAntigravityLiveSwitchAndAntiOverwriteGuard`, `TestAgyGuardPutsBackBothEntriesAndTheFlag`, `TestAgyGuardLeavesTheAppsUnifiedSignIn` | The switch tests supply process liveness and exercise refreshed displaced credentials, successive switches, current-account renewal, selector-only edits, external grants and preservation of the previous guard after clean rollback. |
| `TestSwitchAgyLoginAndGuardRecordActiveTimeline`, `TestAgyGuardStatZeroPromptBackoffAndCancel` | `antigravity/host_switch.rs` exercises explicit switch readback, a displaced writer clearing the selector, repeated selection, a retained Desktop login, external timeline records, PID reuse, denied-write backoff and timeline write failure. The native process probe belongs to F2. |
| `TestAgyMacKeychainRead`, macOS interactive write boundary | `antigravity::switch::mac` checks hex readback, byte-exact scripted rollback and preflight refusal when a required runner is absent. `signin_security::write` checks both sides of the stdin limit and competing creators. |
| Legacy Linux file selection and standalone discovery recovery | `antigravity_linux` tests address and WSL marker selection without opening a bus. `transient_damage_keeps_virtual_provider_until_an_empty_primary_is_confirmed` covers failures with and without a valid empty backup. |
| `TestAgyProcKind`, `TestAgyGuardStatZeroPromptBackoffAndCancel` | Live process detection, native diagnostics and scheduled guard calls belong to host integration. |
| `TestAgySignInFallsBackToLegacyWithoutAgyCLI`, `TestAgySignInChainsLegacyThenAgyCLIWhenAsked`, `TestAgySignInChainedMismatchFails` | New sign-in is unified-only and refuses a CLI through 1.5.29. The adapter checks a targeted sign-in's account identity. Legacy rows still support discovery and switching. |
| `TestAgyUnifiedOnlyAccountSignsRequests`, `TestAgyUnifiedModelsAndQuotaFromAicode`, `TestAgyUsageQuota`, `TestAgyUsageSpentWeek`, `TestAgyUsageAfterReimport`, `TestAgyUsageFailure`, `TestAntigravityPerAccountSwitchModeAndProxyMode`, `TestAntigravityAutoSwitchWhenSpent` | Request and quota integration own routing, parsing and switch policy. |

## Offline coverage

Run `cargo test --locked --offline -p moepie-unit-tests --test antigravity` for
the Antigravity fixtures. The WSL case uses a shell stand-in for the launcher.

Run `cargo test --locked --offline -p moepie-unit-tests --test signin --test signin_security`.
Also run `cargo test --locked --offline -p moepie-server -p moepie-cli --lib -- signin::callback::transport management::accounts::terminal`.
On GitHub-hosted macOS only, run `cargo test --locked --offline -p moepie-unit-tests --test signin_security -- --ignored --exact github_temporary_keychain --test-threads=1` and check for one passing test.
`signin_security` uses a fake executable on Unix. Its ignored
`github_temporary_keychain` requires a GitHub-hosted Mac and names a new
temporary keychain explicitly. The Linux address tests can be selected with
`cargo test --locked --offline -p moepie-core --lib antigravity::keyring::linux`.
The two ignored `moepie-core` tests run only on GitHub-hosted machines.
`github_temporary_wincred` uses a random target prefix and checks the raw
Credential Manager item and its local persistence. `github_temporary_secret_service`
uses a temporary home, a private D-Bus session and an unlocked GNOME login
keyring. A second session checks the item in the login collection and verifies
its bytes. Both fallback files must stay absent.
Both tests check byte-exact replacement, a stale expected value and deletion.

The following references use 0.1.17 and the device and proxy changes in
`75456ba9fe`. Go names omit `Test`. Rust names are under `signin` unless marked.

| Reference | Check or remaining owner |
| --- | --- |
| `CodexSignInGoesOnWithItsPortTaken`, `CallbackBlockedTellsReservedFromBusy` | `flows::busy_port_paste_is_exact_scoped_single_use_and_never_fetched` uses an occupied random port. `reserved_1455_does_not_require_a_socket` injects permission denial. |
| `CodexSignInFromPastedAddress`, `PastedAddressAndCallbackFinishOnce`, `LoopbackSignInsTakePastedAddress`, `SignInIgnoresAForeignCallback` | The busy-port case checks exact state, scope, replay, duplicate parameters and no fetch. `browser_listener_validates_host_and_state_then_closes` uses real loopback HTTP. |
| `CanceledSignInAddsNoAccount`, `CanceledDeviceSignInAddsNoAccount`, `CodexDeviceSignInCanceled` | `cancel_switch_to_device_and_drop_late_callback`, `cancel_before_device_approval_and_restart_with_new_state`, `approval_rechecks_both_files_and_cancellation_while_waiting_for_login_lock`. |
| `CodexSignInByDeviceCode`, `CodexDeviceSignInLifetime`, `DevicePollKeepsItsFloor` | `browser_and_device_keep_their_distinct_deadlines`, `device_expiration_and_callback_refusal_clear_challenges` and `cli::headless_add_uses_device_or_stdin_and_redacts_bad_input`. B1 owns actual Codex messages and `CodexDeviceSignInOff`. |
| `SignInGoesThroughItsProxy`, `DeviceSignInGoesThroughItsProxy`, `NewAccountKeepsTheProxiesSet` | `proxy_records_all_stages_for_both_workspaces`, `save::global_follows_reload_and_changes_only_final_seat`, `choices_omit_inherit_copy_and_reject_ambiguous_data`, `renew::renewal_uses_the_verified_workspace_proxy_after_reload` and `both_hosts_keep_certificate_checks_beside_an_opted_out_provider`. |
| `SaveKeepsAccountIDs`, `ClaudeTeamSeatBesidePersonal`, `CodexTeamWorkspaceBesidePersonal` | `save::other_workspace_added_by_final_name`, `claims_and_conflicts_precede_every_write`, `refuses_ambiguous_targets_and_untrusted_fields_before_claim`. B1 and D1 resolve vendor-specific seats. |
| Conditional writes and terminal state | `invalid_provider_edit_is_rejected_before_claim`, `failed_login_never_publishes_and_failed_proxy_returns_warning`, `proxy_disk_failure_stays_connected_and_returns_private_warning`, `cli::interrupt_during_paste_cancels_without_saving`. |
| `CodexRefreshWaitsForAnotherMagpie`, `ChatGPTAPIRefreshWaitsForAnotherMagpie` | `renew::killed_owner_releases_lock_and_two_processes_spend_once`, `bounded_lock_and_identity_check_precede_network`, `twenty_callers_share_success_and_failure_and_shutdown_drains`. |
| `renewSaved`, `RevokedCodexRefreshedFirst` | `unrelated_write_retries_persistence_only_and_caller_can_leave`, `conflicts_cannot_retarget_or_repair_a_replaced_backup`, `shutdown_drains_a_blocked_persistence_even_after_the_waiter_leaves`. B1/B2 classify vendor failures and decide when to refresh. |
| `SecurityKeychainAnswers`, `SecurityKeychainExits`, `KeychainText` | `signin_security::fake_security_attributes_json_and_write_commands`, `fake_security_exits_and_deadlines_are_distinct_and_redacted` check hex JSON, arguments, timestamps, cancellation, locked, missing, timeout and redaction. B1 owns Codex key names, prompting policy and fallback. |

### Workspace and callback regressions

| Previous behavior or contract | Regression coverage |
| --- | --- |
| `logins.go` (`codexName`), `codex_workspaces_test.go` (`CodexWorkspacesOfOneEmail`) and `75456ba9fe` (`addLoginNamed`) | `review::second_seat_and_repeat_use_the_same_final_workspace_for_proxy_and_login` and `cli_restores_a_hidden_disambiguated_name_even_when_base_is_free` exercise the optional resolver. B1 owns Codex suffix rules. |
| `signin.go` restores removed logins and `logins.go` omits empty history fields | `review::only_verified_cli_relogin_restores_hidden_seat_without_touching_sibling`, `fresh_login_omits_empty_history_fields`, `storage_agent_can_differ_from_provider`. |
| `signin.go` holds the bound socket through authorization and serves callbacks concurrently | `review` covers restart, reservation, mismatched ports, idle preconnects and pasted whitespace. Server `transport` covers short writes, transient accepts and the connection limit. |
| Management revision and lifecycle | `review` checks unchanged provider files, CLI reload, explicit stale revisions, overlapping starts and shutdown during `begin`. CLI `terminal` checks bounded line reads and `cli` covers EOF, interrupts and late input. |
| A1 renewal retry | `renew::write_retry_survives_a_new_proxy_conflict_but_next_exchange_rejects_it` checks one exchange and byte preservation of the edited sibling. |

### Adapter and integration tests still due

| Reference | Owner and reason |
| --- | --- |
| `ImportBoxFinishesThePastedSignIn`, `ImportBoxFinishesAPastedClaudeCode`, `ImportTellsAddressesFromAccounts` | The [offline importer](account-import-coverage.md) accepts selected account export files. This host accepts the callback for the named attempt. |
| `SignInRevokedWords`, `RevokedSideLoginMarkedTillSignedInAgain`, `RevokedSignInLeavesOthersMarks`, `UpsertLoginKeepsRevokedMarkForTheSameSignIn` | Vendor adapters own refusal classification, imported credential comparison and lapse reporting. The host checks changed rows and clears prior marks on verified sign-in. |
| `CodexSignInSignsInWhenSignedOut`, `CodexLoginSavedBeforeWorkspaces` | See [Codex login and storage](codex-signin-coverage.md). |
| `ChatGPTSignOutGoesThroughItsProxy` | The SIWC account adapter owns the remote revoke. The 0.1.17 caller dispatches `ChatGPTAPIID` in `logins.go` to `chatgpt_api.go`. Codex removes the verified local login. |
| `ClaudeSignInAddsAnAccount`, `ClaudeSignInByPaste`, `ClaudeSignInByPastedAddress`, `ClaudeSavedAccountDir`, `ClaudeSignInOverStaleCredentials`, `ClaudeSignInGoesThroughItsProxy`, `ClaudeSignInBridgesASOCKSProxy` | D1 owns Claude's code format, local state and proxy bridge. D2 covers `ClaudeSignInThroughMiseWrapper` and `ClaudeSignInWrapperThatNeverStarts` with real child processes. |
| `CopilotSignInPollKeepsFailing`, `CopilotSignInPollHiccup`, `CopilotSignInUserHangs` | D3 classifies vendor responses and selects polling behavior. |
| `PluginSignInGoesThroughItsProxy`, `DevinCLIGoesThroughItsProxy` | E2 and the plugin adapters own external CLI behavior and plugin storage. |
| `SignInDoneOnceTheAccountIsBack`, `SignInCanceledWhileTheAccountComesBack` | B1, D1 and E2 must confirm rediscovery of removed Codex, Claude and plugin accounts. The host publishes each successful local write before reporting `connected`. |
| `LoginUsageEachAccount`, `LoginUsageMixedCache`, `LoginUsageSharedWithUsagePage`, `LoginUsageReadOnceAtATime`, `LoginUsageViaWaitsForReadingsThroughTheOld`, `UsageClaudeViaWaitsForRunsThroughTheOld`, `CodexUsedUpKnownAsksTheVendorNothing`, `CodexSignInAgainReadsUsageAfresh` | F1 and vendor readers own usage sampling, invalidation and sharing. Usage reads and token rotations have separate lifetimes. |
