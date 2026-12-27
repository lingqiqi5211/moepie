# Subscription accounts

`moepie_core::accounts::Library` reads and edits the 0.1.17 (`53919f2f82`)
login file. Server assembly registers `StoredSource` for configured account-only
providers with matching storage names. It reads only stored facts. It cannot
infer the current local sign-in, switchability, return target or hard expiry.
Trusted adapters supply those facts later. HTTP account listing belongs to G1.

## Reading a generation

Subscribe to `Store::subscribe()` before the first read. Call
`Store::snapshot(&generation.providers, now)` once for request planning (step 4).
Use the same provider generation and timestamp for every account. Snapshot reads
use memory only. A worker calls `reload(now)` on startup and after external or
source changes. A failed reload reports an error and retains the previous valid
data. Without a valid generation, refuse the read. Never translate errors into
empty pools. Reuse the same `Arc<Snapshot>` until the pinned providers, account
facts or effective deadlines change. `next_change` gives the next transition.

`noAccountDiscovery` in settings or `MAGPIE_NO_ACCOUNTS` (trimmed, ignoring
case, except empty, `0` or `false`) means `Discovery::Disabled`, an empty map
and `DiscoveryOff` on private access or edits. Skip all login IO and sources.
A missing file is an enabled, empty store. A gateway with no previous facts can
publish a valid backup as `Recovered` on startup or when the backup appears.
It marks the affected pools unavailable until it has usable data. If a previously
read primary becomes unreadable, `Stale` keeps only the public login facts.
A recovered frame watches the backup while the primary remains damaged. Changing
or losing that backup retires its private handles, even when a replacement frame
is discarded. Reacquire `saved` and `get` after recovery. Identical bytes can
return in a new generation. A stale primary never switches to a backup.

A `watch::Receiver<()>` signals that readers should take another snapshot.
Changes may coalesce. Publish before signaling, including after a successful
private credential change. Failed edits and unchanged reloads send nothing.
Read the clock outside the store. A deadline takes effect on the next snapshot
even without a file change. The server also refreshes the group index on an
account deadline. Local-only channels stay in automatic groups as idle members
and leave bare model lookup. Direct requests retain disabled-account reasons.
Polling checks the file digest, discovery setting and local publications.
A change to a provider setting becomes visible with its next `ProviderSet`.

Each library caches one snapshot for the last provider `Arc`, until a publication,
a clock rewind or a deadline. Each gateway frame caches one `Subscriptions`
projection keyed by snapshot identity. `Pools` shares the backing map between
requests and copies on mutation. A custom `live::Accounts` host takes precedence
and must include the subscription rows when adding its own readings. The default
path supplies configured caps. Actual usage, budgets and busy state are separate.

| Snapshot entry | Input to `plan::Readings` |
| --- | --- |
| Provider absent | Leave ordinary provider keys to the planner. |
| Registered provider with no accounts | Insert the provider with an empty vector. |
| Accounts all off | Retain the ordered rows with `disabled` set. |
| Accounts all at their cap | Retain enabled rows. Supply caps and separate allowance readings so the planner can explain each hold. |

For G1 and routing, call `moepie_gateway::live::Subscriptions::effective_mode(p, row)`
and `Subscriptions::enabled(p, row)` with the provider from the same generation.
`Account::mode` and `Account::enabled()` reflect the stored preference. Only
Antigravity uses per-login modes for routing. Claude follows its channel's
`switchOnly` flag. Both policies require the matching provider and agent.
Codex keeps routing when `switchOnly` is set. Expiry and quota checks remain
separate. The active login's stored pause takes effect when a spare wakes.

Copy the login ID, agent, user and plan, effective weight, user model restriction
and observed list separately. Convert hard expiry to milliseconds. Pause, lapse
and switch-only mode exclude a login from ordinary routing. `active` tracks the
agent's own sign-in independently. Missing quota evidence is unknown. Obtain it
after reading accounts, with no account or quota lock held. The planner owns
model matching, busy state, cap checks and refusal text.

## Identity and disclosure

Use `login.key` for edits, permissions and credential lookup. Keep a saved `id`.
For a legacy row without one, use the 0.1.17 `loginID` fallback until the next
ordinary edit persists it (first eight SHA-256 bytes in hex over `magpie login\n`, the
agent, `\n` and the trimmed lower-case user). Retain the ID on rename. A source
with independent storage must supply a stable public ID. Reject ambiguous IDs.

G1 can iterate each provider's rows, including disabled rows. Check the caller's
quota grant, account and model scope before disclosing anything. Project only
`provider`, `id`, `pin` from `AccountKey::pin()`, `kind` (`account`), `label`,
`user`, `plan` and effective `on` (false while paused). For model options join
against the authorized provider catalog. G1 adds API keys separately from the
provider store. The public selector `provider/id` differs from the planner's
`provider@lowercase-id`. G1 still needs to handle public selectors at the pin
boundary and check authorization there. Listing a row grants no permission to
use it.

## Trusted adapters

Register one `Source` per public provider and storage agent. The host retains
the concrete adapter and shares a `dyn Source` with the account store. Pass only
that agent's saved records to `logins`. Check returned keys and agent names
against the registration. The adapter merges cached observations, resolves
vendor identity and returns safe `Login` values, including off rows. Keep unseen
or unregistered records private and intact. An adapter must never copy a private
handle, path, token or diagnostic into a public field. Report `own`, `returns`
and `switchable` explicitly. Exclude setup tokens, access-only credentials and
other homes from switching. Use a fixed single-line `Lapse` of at most 120 UTF-8
bytes. Never use the file's or vendor's explanation verbatim.

| Owner | Adapter responsibility |
| --- | --- |
| Codex | Distinguish workspace seats and homes, report hard expiry for access-only logins. |
| Claude | Distinguish organization seats, setup tokens and the active sign-in. |
| Copilot | Resolve renamed logins without changing the stored identity. |
| Antigravity | Interpret unified credentials and validate supported modes. |
| Plugin host | Map the stored agent namespace to the public provider and keep plugin credentials in its own store. Only trusted host code may receive private records. |

After admission the host calls the concrete adapter with the selected
`AccountKey`. An adapter using `logins.json` receives a source-scoped
`SavedLogins` handle. `get` returns the private record. Decode it locally and
pass only the backend's typed credential to the appropriate transport. Perform
login, system credential access and single-flight renewal outside A1 and outside
store locks. Pass the original record to `remove` or in a `Replacement` to
`save`. One batch belongs to one source. Check all rows before one atomic write,
including a switch's outgoing credentials and `LoginState` (on, paused and
stop deadline). A stale record, changed identity or insert collision returns
`Conflict`. Preserve unrelated fields on update. The public `Store` has no
credential getter. Errors carry fixed categories only.

### Rotating a saved credential (A2a)

Serialize rotations for the same login file in the host, as the old
`savedTokenMu` did. After admission and inside that critical section, call
`get(&key)` just before using the credential. Validate
the vendor identity and decide whether renewal is needed. Release all store
locks for network IO. Pass the unmodified checkout to
`renew(&previous, auth, plan, now)` on the same handle. `auth` is the new raw
auth value, without the outer login object. A nonempty plan replaces the old
plan. Success records `renewed`, clears `lapsed` and publishes the new facts.
If another writer edits a healthy primary during rotation, `renew` returns
`Conflict`. A2a may retry **persistence only**, once, with the same returned
`auth`, plan and renewal time. Require `Discovery::Enabled` on both checkouts
and a stable snapshot around each `get`. Pin a fresh frame for the same store,
check out the same provider and stable ID, and verify the agent, vendor identity
and byte-for-byte equality of `current.record.get()` and `previous.record.get()`.
Pass `&current` to the fresh handle's `renew`. Abort on any mismatch, another
conflict, or any recovery or stale state. Never reissue the vendor request,
transfer a result between backups, or fall back to `save`.

The gateway rechecks discovery, the published file source and the whole-file
digest under `logins.json.lock` at checkout and again at commit. Only listed
rows qualify. Commit also checks the original raw record. A missing primary,
a stale frame or a changed backup cannot supply a credential. Only `renew`
may write through a confirmed recovered generation. It archives the damaged
bytes and leaves the good backup intact. Gateway edits, batch updates and
removals cannot repair a damaged primary. Standalone `Library::new` keeps its
existing backup recovery rules.

A gateway renewal replaces just the checked top-level JSON value. It preserves
the bytes and order of every other record, including unassigned IDs and expired
stops. A provider with invalid or duplicate IDs or an empty username remains
unavailable. Its rows cannot supply credentials or block another provider's
confirmed rotation. Ordinary login edits still require every pool to validate.

## Storage and test coverage

`Store::edit` changes one field or a full order of stable IDs. Blocking edits
and private operations run off the async executor. Validate under the owning
file lock and publish only committed changes. Preserve unrelated settings and
unknown JSON, including unknown account types. Keep the legacy wire format.

Provider preferences resolve the account first, release the login locks and
wait for the provider file. Under the provider revision lock, reacquire the
login locks, verify discovery and recheck the provider, ID, agent and user.
Hold those locks through the provider write. `contention` checks concurrent
login edits, identity replacement, discovery changes and same-size file changes
with the original modification time.

Login writes take `logins.json.lock` at the logical file name, read again,
check all replacements, project the result and publish after atomic replacement.
This uses `fs_store::FileLock`, including its process-local fallback on volumes
without locking. `StateFile::update` backs up the new generation and cannot abort
conditionally, so login writes reuse its archival helper and `write_atomic`
separately. A missing primary never revives a deliberately removed login. Both
the primary and backup must be unreadable as JSON for malformed input to block
recovery. IO errors are fatal. Unknown fields and unregistered rows survive.
A source must resolve vendor-specific duplicates before returning public rows.
Ambiguous IDs fail closed. A1 does not discard credentials based on a name match.

Use `Access::Private` for atomic writes. Unix files use mode `0600`. Windows
inherits directory permissions, so other local users may have access in a
shared portable folder. Keep a `logins.json` symlink and replace its target.
Keep the previous good file in `.bak` before writing, fall back on startup and
archive unreadable bytes as `.bad-<time>` before replacing them. As an intentional
difference, omit `dimagent` from lists but preserve its records on disk like
other unknown types. The separate upgrade preflight can still reject linked
files because rollback can replace them. A1 does not change migration policy.

### Reference tests

Names below omit Go's `Test` prefix. Rust names belong to the `accounts` target.
The `assembly` test `saved_login_model_limit_reaches_the_default_gateway_without_an_account_host`
checks that an account model restriction reaches a real loopback gateway.

| Legacy behavior or tests | Rust coverage or owner |
| --- | --- |
| `renewSaved`, `readLogins`, `lastgood.Keep` | `renewal::cold_backup_can_persist_a_rotation`, `renewal::late_backup_requires_publication_before_rotation`, `renewal::stale_public_rows_never_release_older_credentials` and the other `renewal` cases cover checkout and conditional persistence. The adapter owns the upstream exchange. |
| `renewSaved` with mixed providers | `mixed` checks healthy and recovered files, blocked providers, standalone preparation and retrying persistence after an unrelated edit. |
| `LoginIDStable`, `SideLoginsNotCollapsed` | `disabled_login_keeps_its_public_pin_across_a_rename`, `unknown_records_and_private_fields_survive_a_rename`, `random_legacy_readback`. Side credentials stay separate on disk. |
| `LoginsOtherMagpie`, `LoginsKeepAnotherMagpiesWrite`, `LoginsReadAfreshUnderLock`, `LoginsKeptWhileAnotherMagpieWrites` | `two_processes_reread_the_locked_generation` starts two writers, verifies both edits and the intermediate backup. `batches_are_conditional_scoped_and_publish_only_after_commit` and `batch_rejects_two_inserts_for_the_same_user_even_with_different_ids` cover in-process conflicts. |
| `UnreadLoginsWriteErrorsKeepCredentials`, `UnreadLoginsFieldTypesKeptBeforeWrite`, `ReadableLoginsNotKeptAside`, `UnreadLoginsNotWrittenOver` | `startup_backup_damage_and_intentional_removal_are_distinct`, `failed_backup_prevents_primary_replacement_and_notification`, `missing_and_truncated_files_have_different_revisions`, `relative_file_link_survives_and_companions_keep_legacy_names`. |
| `ReadOnlyRunLeavesLogins`, `RememberLoginsNotDueTakesNoLock`, `AccountDiscoveryOffParsedOnce` | `discovery_off_never_opens_logins_or_creates_a_lock`, `snapshot_reuse_stops_at_deadlines_edits_and_provider_changes`. Settings are checked off the request path. Remembering an external sign-in belongs to its adapter. |
| `AccountListsCopyNoLoginsUnchanged`, `LoginsListedOnceARequest`, `LoginsMissedTogetherListedOnce`, `OwnPausedListedOnceARequest` | `snapshot_reuse_stops_at_deadlines_edits_and_provider_changes`, `runtime_distinguishes_missing_disabled_and_capped_pools`, `runtime_rebuilds_membership_after_local_insert`. Reads share both snapshots and routing pools. |
| `TimedOffComesBack`, `TimedOffTurnedByHand`, `TimedOffUnreadTimeIsOn`, `TimedPauseOfOwn`, `TimedOffSideLogin`, `SubscriptionsOnAtOnce` | `manual_edits_cancel_the_deadline_and_expired_stops_enable_immediately`, `snapshot_reuse_stops_at_deadlines_edits_and_provider_changes`, `active_pause_and_known_room_are_evaluated_without_holding_the_store_lock`, `random_legacy_readback`. Agent-specific activation belongs to the adapters. |
| `InUseOf`, `InUseOfFollowsGatewayWhenSpent`, `LoginRoom` | `active_pause_and_known_room_are_evaluated_without_holding_the_store_lock`. F1 supplies room and covers `LoginUsage*`, `SubscriptionUsageEachAccount`, `SeatKeptThroughAFailedRead` and `SeatNamesTheAccountsCard`. |
| `AccountOrderValidation`, `AccountOrderSideLoginsAllRoutingModes`, `SetAccountWeight`, `SetWindowCap`, `AccountNameOfAPluginAccount`, `PluginAccountModels` | `ordering_and_provider_preferences_round_trip_without_mutating_old_generations`, `random_legacy_readback`. E2 owns plugin names, storage mapping and `AccountOrderPluginAccounts`. API key ordering (`AccountOrderKeysAllRoutingModes`) uses the provider store. |
| `CapHeld`, `CapReached`, `WindowCapHeld`, `WithCappedMarksPerModelWindows` | `runtime_distinguishes_missing_disabled_and_capped_pools` covers planning with supplied usage. F1 owns usage windows and display. F2 owns `ParseCap`. B2/B3 own `CapNeverSpendsACodexReset` and `CodexSwitchedAtCap`. |
| `CodexLogins`, `ClaudeLogins`, `CodexDuplicateLoginsCollapse`, `RemovedAccountIsNotRemembered`, `AccountOrderCodexSurvivesRememberAndSwitch`, `AccountOrderRankSurvivesDedupe`, `AccountWeightMovesWithRename` | B1/D1 determine identity, merge workspace or organization seats and switch the local sign-in. D3 moves per-user preferences on Copilot rename. A1 preserves IDs on record edits and rejects stale replacements. |
| `AntigravityAccountModesAndSwitchOnly`, `AntigravityACPModeRequiresPluginAndResolvesThreeWay`, `AccountListFollowsTheVendor`, `KeepAccountsListedAsks`, `account_test.go` | A1 normalizes mode and accepts cached model facts. C1/C2 check ACP availability. B2, C2, D1, D3 and E2 own vendor relisting and request credentials. A2 owns keychain handling. |

### Offline rollback check

Build `tests/unit-rust/tests/accounts/oracle.go` with Go 1.24 or newer and set
`MOEPIE_ACCOUNT_ORACLE` to the executable's absolute path. Run
`cargo test --offline --locked -p moepie-unit-tests --test accounts -- --include-ignored --nocapture`.
`MOEPIE_ACCOUNT_SEED` defaults to 53919. The reader compares all exported
`savedLogin` fields after the expected ID, order and deadline changes. Rust also
checks a field the old decoder ignores. An additional fixed sample covers null
scalars, map values, model array items and window caps with the same Go reader.
`compat` also checks type errors, empty keys, Unicode IDs and channel routing.
`channels` exercises bare, grouped and qualified requests against a competing
key provider. The tests use generated files only.
