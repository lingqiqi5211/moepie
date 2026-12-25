# Gateway key policy coverage (T1 7-1)

`moepie_core::access` handles step 2. `moepie_gateway::live` defines the
read-only inputs for step 3. Nothing here installs a route or a listener.
`GatewaySettings` and publication belong to 7-3. Pin one generation per
request or socket turn. Use its groups for every policy decision in the plan.

## Caller contract

* Use a blocking worker. Only explicit setup calls `KeyStore::create`.
  `new` takes the path to `gateway-keys.json`. Read the file on each `check`.
  A failed check never grants access. `Refused` includes disabled, expired and
  unbacked grants. `Unreadable` includes missing or malformed files. Neither
  may fall through to a keyless loopback caller. 7-2 owns credential extraction,
  multiple headers, local placeholders, browser-only enforcement and `Caller`.
* `still_valid` checks the connection's original ID and secret. Use `refresh`
  for each new turn. It also re-evaluates the issuer, earliest expiry, browser
  requirement, quotas and scopes. Issuer rotation invalidates its own sessions.
  Children are tied to its stable ID. Disabling further issuance leaves existing
  children subject to the live parent. Only a trusted owner may pass `None` to
  the issuance methods. Issue, list and revoke recheck the acting credential.
* 5d-4 must call `allows_candidate` for every concrete account, including
  fallbacks, held, capped and unlisted candidates. Pass a root only when reached
  through that group. `allows_group` checks model scope. 7-5 must also require
  a serving account allowed by `allows_account`, passing `""` for an anonymous
  provider. Never infer permission from `accounts.is_empty()`. For internal
  side calls that bypass model checks, keep the account check.
* **Intentional restriction.** 0.1.17 `memberAllowed` also checked the leaf
  spelling of a route. A bare `openai/gpt-4` on `openrouter` could then match
  `openai/*`, and `relay/auto/x` could match `auto/x`. Check the serving
  provider's model and aliases, plus only groups traversed on the way to it
  (`a_bare_model_cannot_grant_another_provider_access`,
  `a_model_called_auto_is_not_a_group`). Root grants still require the caller
  to supply that root. Account checks apply to both kinds of grant.
* **Intentional restriction.** In 0.1.17 `foldAccounts` substitutes the parent's
  accounts when the two lists name a provider but have no common ID. This
  would grant the child new accounts. `blocked_providers` denies every account
  of that provider, including anonymous access. Partial overlap keeps only the
  shared IDs. A restriction present on just one side survives unchanged.
* Resolve account labels against current stable IDs before writing. Call
  `replace_account` after an in-place credential change and `move_model` after
  a model rename. Patterns stay literal in storage. Both listed and upstream
  names resolve against the pinned preferences, except on decision-only
  providers (`decision_only_provider_ignores_chat_aliases`). Send both the key and issuer
  IDs and `Limits` to `budget::Limiter` in 5d-5. Access keeps no usage ledger.

## Private file and migration boundary

`internal/access/access.go` persists the value in `save`, returns it for
`copy-key`, and provides it to `LANSecret` and encrypted export. A hash alone
would break those operations. The new file, backup and bad copies use
`fs_store::Access::Private` (0600 on Unix, inherited directory ACL on Windows).
Keep the directory private. `list` exposes masked metadata. It shows a tail only
when at least 12 characters follow the public prefix, so never more than half of
them (`a_short_managed_secret_is_masked_whole`). `Credential` is for explicit
creation, rotation, copy and sharing. Debug output omits secrets
and user-supplied names. `ring` verifies fixed-size HMAC tags across the full
list. No secret or digest is used as a gateway state key.

8b owns loading `caller-keys.json` and the legacy sharing marker. Convert the
old array into `{version: 1, generation, keys: [{secret, key}]}`. Preserve order.

| 0.1.17 field | Version 1 field or conversion |
| --- | --- |
| `secret` | Record `secret`, outside the metadata |
| `id`, `name`, `issuer` | Same names under `key`, empty issuer for a root |
| `off`, `browser`, `issues`, `quotas` | Same names under `key`, absent flags become false |
| `lan`, settings `LANKeyID` | Resolve to a single `key.lan` marker. Honor revocation before import. |
| `expires` | `key.expires`, UTC timestamp or null for no expiry |
| `models`, `accounts` | Ordered `key.models`, `key.accounts`, empty arrays when omitted. Preserve stale account IDs. |
| `limit`, `moreLimits` | Ordered `key.limits`, primary first, including `since` and `cacheReads`. Validate through `Limits`. |
| `masked` | Recompute for display. Never use it as a secret. |

The revision is the SHA-256 of the exact file bytes, including a fresh random
`generation` on each change. Edit and rotation require the observed revision.
Writers take the target's file lock, check the primary again and save through
`providers::store`. Never authenticate from `.bak`, a temp, a previous read
or legacy settings. Invalid bytes stay in place with up to 100 distinct bad
copies. A higher version is refused without making a bad copy. A reader makes
that copy only if it gets the lock at once, then reads the file again. Once the
copy exists, requests take no lock while the file stays damaged. They report the
damage itself even if the copy failed (`a_damaged_file_does_not_queue_its_readers`,
`a_failed_copy_does_not_hide_the_damage`).

Records are keyed by stable ID. Permanent keys live until removal. As in
`IssueKey`, there is no per-issuer count cap. A grant lasts 1 minute to 30 days,
clipped to the issuer's expiry. Issuance and explicit prune remove orphans and
keys expired for at least an hour. Each key holds up to 500 models, 500 accounts
and five limits. Temporary sets live for one file operation or identity check.

## 0.1.17 test map

Names in the first column are Go tests. Unqualified Rust tests live in
`tests/unit-rust/tests/access.rs` and `access/boundaries.rs`. Both `TestMain` functions provide isolation,
covered by `TestSandbox` and the legacy test runner.

| `internal/access` | Rust test or owner |
| --- | --- |
| `TestNamedKeys` | `lifecycle`, `copy_and_mask`, `unreadable_never_uses_old_grants` |
| `TestConcurrentKeyCreationAndCorruptStore` | `parallel_rotation`, `malformed_scope_and_duplicate_identity_fail_closed`, `unreadable_never_uses_old_grants` |
| `TestCallerKeyRotationPreservesIdentityAndState` | `lifecycle`, `copy_and_mask`, `parallel_rotation` |
| `TestOwnKeyValue` | `copy_and_mask` |
| `TestMoveKeyKeepsOrder` | `copy_and_mask`, `a_move_stays_inside_the_list` |
| `TestAuthenticateTellsTheDefaultKey` | `sharing_and_browser` for marked keys. 8b resolves settings-only defaults. |
| `TestScopeBrowser`, `TestLANSecretNotSharedTakesNoLock` | `sharing_and_browser` |
| `TestCurrent` | `lifecycle`, `expiry_and_pruning`, `issuer_changes_immediately`, `unreadable_never_uses_old_grants` |
| `TestCleanAccounts`, `TestHeldModels` | `accounts_imply_provider_models`, `account_lists_are_checked_and_deduplicated`, `other_providers_keep_their_own_scope` |
| `TestModelPatterns`, `TestKeyModelsKept` | `patterns_and_renames`, `named_and_nested_groups` |
| `TestModelPatternsKeptCompiled` | `patterns_and_renames` exercises literal wildcard pieces. There is no compiled expression cache to retain. |
| `TestIssuedKeyExpires`, `TestIssueKeyRefusesBadTTL` | `expiry_and_pruning`, `budgets_reuse_validated_windows` |
| `TestIssuedKeyBoundedByIssuer` | `issuer_changes_immediately`, `children_outlive_issuing_and_the_issuers_secret`, `disjoint_accounts_block_provider`, `partial_overlap_keeps_shared_ids_only`, `other_providers_keep_their_own_scope` |
| `TestIssuedKeyNeverOutlivesIssuer` | `issuer_changes_immediately` |
| `TestIssuedKeyLifeLimit` | `budgets_reuse_validated_windows` |
| `TestRevokeIssued` | `revoke_only_own` |
| `TestLimitWindow`, `TestLimitDaysCycle`, `TestLimitHoursCycle` | `budget_limits::local_midnight_monday_month_end_and_fixed_cycles_have_distinct_boundaries`, `budget_limits::ten_days_and_five_hours_keep_the_same_instants_across_three_zones_and_dst` |
| `TestLimitValid`, `TestLimitCalendarReset` | `budget_limits::rounded_limits_agree_on_read_and_edit_and_tiny_edits_cannot_remove_a_cap`, `budget_limits::calendar_reset_ignores_anchors_outside_the_current_window` |
| `TestLimitSetAndReset`, `TestLimitHoursSetAndReset`, `TestSeveralLimits` | `budgets_reuse_validated_windows`, `budget_limits::edits_preserve_cycles_reject_duplicate_windows_and_reset_one_or_all` |
| `TestLegacyLANKeyMigrationIsIdempotentAndRevocable`, `TestLegacyLANKeyMigrationPreservesNamedKeys`, `TestLegacyLANKeyMigrationRetryAndFailure`, `TestNamedLANKeyKeepsItsName` | 8b imports legacy settings, preserving names and markers. |
| `TestLANRotationKeepsOlderMagpieWorking`, `TestDefaultKeyRevocationSurvivesDowngrade`, `TestReadOnlyMigrationDoesNotRetryCompletedKeyWrite`, `TestReadOnlyDefaultKeyMutationExplainsLegacyMirror`, `TestRemovedDefaultKeyStaysRemovedOnReshare` | 8b owns downgrade and mirror compatibility. Access never writes the old settings file. |
| `TestLegacyLANFallbackBeforeMigration`, `TestLegacyLANFallbackDoesNotBypassRevocation`, `TestLegacyLANFallbackWithReadOnlyDirectory`, `TestLegacyLANFallbackRefusesCorruptStore` | 8b owns legacy input and failure handling. Authentication has no pre-import fallback. |

| `internal/steady` | Rust test or owner |
| --- | --- |
| `TestStatWaitsOutAReplace`, `TestRenameOverAFileHeldOpen`, `TestReadAFileHeldOpen` | `parallel_rotation`, `fs_store::a_reader_never_sees_a_file_missing_or_in_part` exercise the shared replace and retry path. `fs_store::atomic::tests::a_name_is_found_while_the_file_is_replaced` checks the lookup of a file's full path meanwhile. |
| `TestStatOfAFileWithNoFolderWaitsNothing`, `TestNoFolderIsPathNotFound` | `fs_store::a_missing_file_is_nothing_and_an_unreadable_one_is_an_error`, `unreadable_never_uses_old_grants` |
| `TestWriteFileSyncsBeforeRename` | `interrupted_replace` checks the crash image and failed backup. `fs_store::a_writer_killed_midway_leaves_a_whole_file` interrupts a sandbox writer. |

`linked_path_shares_revision_and_private_backup` also checks Unix symlinks,
dangling targets and permissions. `future_versions_are_untouched` covers an
unrecognized future payload.

| `internal/gateway` | Decision test and remaining integration |
| --- | --- |
| `TestGatewayKeyModelsHoldAKey`, `TestGatewayKeyModelsMatchTheServingProvider` | `patterns_and_renames`, `accounts_imply_provider_models`. 5d-4 resolves the serving provider. |
| `TestGatewayKeyModelsNameAGroup` | `named_and_nested_groups`, `a_provider_called_auto_keeps_its_own_ids`, `a_found_group_is_one_group_by_either_name`, `a_model_called_auto_is_not_a_group`. 5d-4 filters the expanded plan. |
| `TestKeyListShowsWhatItDid`, `TestKeyListSeesChangesNextRequest`, `TestGatewayKeyAccountsListModels`, `TestGatewayKeyAccountsOnlyHoldTheModels` | `accounts_imply_provider_models`, `issuer_changes_immediately`. 7-5 filters lists with the serving account inventory. |
| `TestGatewayKeyAccountsHoldAKey`, `TestGatewayKeyAccountsOfANamedProvider` | `named_and_nested_groups`, `other_providers_keep_their_own_scope`. 5d-4 handles held and fallback candidates. |
| `TestGatewayKeyModelsHoldCountTokensAndSystemOne`, `TestGatewayKeyAccountsCountTokens`, `TestGatewayKeyAccountsHoldASideCall`, `TestGatewayKeyAccountsSystemOne`, `TestGatewayKeyAccountsSystemOneOnAKey` | 5d-4/5d-5 control request purpose and counting. A side call must retain `allows_account`. |
| `TestGatewayKeyModelsHoldTheImageAndVideoLists`, `TestGatewayKeyAccountsHoldTheImageAndVideoLists`, `TestGatewayKeyAccountsDrawOnAllowedAccounts`, `TestGatewayKeyAccountsVideoOnAnAllowedKey`, `TestGatewayKeyAccountsDrawOnAnAllowedKey` | 7-5 list integration and the media routes when present. Core has no media handlers. |
| `TestIssuedKeyExpiresOnEveryRoute`, `TestKeysEndpointWhoMayIssue`, `TestIssuedKeysSpendTheirIssuersLimit` | `expiry_and_pruning`, `revoke_only_own`, `budget::issuer_rejection_rolls_back_child_and_cost_holds_settle_atomically`. 7-2, 7-5 and 5d-5 respectively own HTTP enforcement, issuance and settlement. |

## Reproduce the differential

In an isolated copy of 0.1.17, copy `tests/unit-rust/tests/access/oracle_test.go`
into `internal/gateway/`. Build with `go test -c -o old.test ./internal/gateway`.
Run `./old.test -test.run '^TestAccessOracle$' -access-seed 71 -access-out cases.jsonl`
with a fresh output path. From the Rust workspace run
`cargo run --locked -p moepie-unit-tests --example access_compare < cases.jsonl`.
The seed is an integer. Each seed generates 500 synthetic files and three
credentials per file. Only the fixture adapter translates the schema. Both
implementations read actual files at the same timestamp. Compare authentication,
connection validity, issuer, limits present, flags, effective models, direct and
nested member decisions, group visibility and account decisions. The comparator
requires an explicit denial for every disjoint provider.

| Seed | Authentication decisions | Candidate checks | Stricter disjoint-account denials |
| --- | ---: | ---: | ---: |
| 71 | 1,500 | 7,092 | 6 |
| 721 | 1,500 | 7,392 | 16 |
| 20261225 | 1,500 | 7,428 | 16 |

Authentication agreed throughout. All 38 changed account decisions came from
the intentional restriction above.
