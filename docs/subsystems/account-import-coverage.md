# Offline account exports

`moepie accounts import <codex|claude> <file>... [--yes]` takes explicitly
selected UTF-8 JSON files. It prompts before opening the files unless `--yes`
is present. `chatgpt` and `cc` are provider aliases. `--access-only` remains
available for Codex. Use `--` before a file name that starts with a hyphen.
The CLI checks options and the file selection before reading discovery
settings or prompting. It rejects directories, non-regular file entries and
directly selected symbolic links. It reports one-based file and entry
positions, so a damaged file does not hide results from another file. Exit 0
means that at least one entry was added, updated or already present. A batch
with only refusals exits 1.

`accounts::import::files` takes the selected text and unreadable-file markers
from an authorized caller. It parses a single object, an array or an object
with an `accounts` array. A batch may contain up to 200 files, 200 report rows
and 4 MiB of input. The result gives `Added`, `Updated`, `Exists` or a fixed
refusal for each position. The report omits source paths, credentials and raw
input. HTTP intake and authorization belong to the management route owner.

| Format inspected at `53919f2f82` | Accepted offline data |
| --- | --- |
| Cockpit Tools | Its flat Codex export and arrays of those records, plus the Codex CLI, CLIProxyAPI and Sub2API variants below. |
| Codex CLI | Explicitly exported `auth.json` shape with the `tokens` object and ChatGPT auth mode. |
| CLIProxyAPI | Flat `codex` or `claude` OAuth export matching the requested provider. |
| Sub2API | Standalone OAuth rows and `sub2api-data` version 1 or unversioned account bundles. `openai` maps to Codex. `anthropic` or `claude` maps to Claude. Proxy definitions and API keys are outside account import. |
| claude-swap | Unencrypted version 1 data with OAuth credentials and profile. An encrypted export or unsupported version receives a file-level refusal. |
| Claude Code | An explicitly exported `claudeAiOauth` object accompanied by the account email. |

The importer opens the selected Moepie account and provider stores. Codex
keeps only the access credential, its identity claims and workspace ID. It
requires an identity that the existing Codex parser can establish from the
export and rejects a known expired access token. The claims describe the
exported seat. The importer makes no live claim of vendor verification. For
Claude, import requires an email and both OAuth tokens. A missing expiry is
stored as due for renewal. Later use through the normal Claude backend may
renew the saved sign-in and affect the source app. Bare refresh tokens and
exports that need an online identity lookup are outside this offline flow.

The importer checks all claims across the selected files before writing.
A repeated Codex access token or Claude refresh token for the same seat
counts as a duplicate. If different seats claim the same access token or
Claude refresh token, every conflicting claim is refused. The same ownership
check applies to saved accounts. Unrelated entries can still be imported.
Seat identity includes the Codex workspace and the Claude organization
where available.

Reimport of a saved credential keeps the account and its status. A different
Codex credential can replace a lapsed access-only row or one with an older
expiry. A new Claude refresh token may replace the previous one even when
the access token is unchanged. The replacement needs a later known expiry
unless the current sign-in is marked as lapsed and the refusal refers to
that credential or carries no version. Hidden rows, held sign-ins,
Codex homes reserved in the saved store and conflicting ownership are
protected. Updates preserve the stable account ID and unrelated settings.
Claude aliases fill an available name without displacing a saved alias or
another account's label.

Provider eligibility and revision are checked under the provider lock. The
account writer reads and commits under the existing login lock and preserves
unrelated rows. A damaged login file requires a readable backup and the
writer keeps the damaged bytes privately before recovery. A batch with only
refusals or unchanged rows does not rewrite logins. A provider or alias save
failure after a login commit appears in `provider_not_saved`. The CLI reports
that partial result separately.

| 0.1.17 coverage | Synthetic 0.2 regression |
| --- | --- |
| `TestImportCodexLogins`, `TestImportCockpitExports` | `codex_exports_report_every_position_and_keep_workspaces_separate`, `conflicting_codex_identity_is_rejected_before_any_write` and `codex_updates_only_an_eligible_saved_access_credential` cover the offline variants, file order, seat boundaries and saved credentials. The old online refresh and first activation are outside import. |
| `TestImportClaudeLogins`, `TestImportSub2APIClaudeAccounts`, `TestImportCswapExport`, `TestImportCswapRefusals`, `TestImportCswapKeepsNewerSignIn` | `claude_exports_keep_aliases_and_only_replace_an_older_saved_sign_in` covers Claude OAuth shapes, stale credentials and aliases. |
| `TestAccountsImport` | `cli_import_requires_consent_and_reports_only_selected_files` checks the management command with synthetic files. |
| Account store and batch safety | `corrupt_store_recovers_only_with_a_private_good_backup`, `reserves_named_providers_and_bounds_the_entire_batch_before_writing`, `a_provider_backup_failure_reports_saved_logins_and_retries_without_rewriting_them`. |

`tests/unit-rust/tests/account_import.rs` covers the CLI, including invalid
options with discovery disabled. Its `account_import/claude.rs` module covers
conflicting claims in both file orders, chains of conflicts, saved owners,
refresh rotation, lapsed credentials, stale refusals and local ownership.
