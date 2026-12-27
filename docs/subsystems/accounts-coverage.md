# Subscription accounts

`moepie_core::accounts` defines the A1 interface. This commit supplies the
contract and an example. There is no file store, gateway wiring or HTTP route yet.
The legacy reference is 0.1.17 (`53919f2f82`).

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
A missing file is an enabled, empty store. A damaged file with a usable backup
is `Recovered`. Without any good data the read fails.

A `watch::Receiver<()>` signals that readers should take another snapshot.
Changes may coalesce. Publish before signaling, including after a successful
private credential change. Failed edits and unchanged reloads send nothing.
Read the clock outside the store. A deadline takes effect on the next snapshot
even without a file change. A host caching group membership must also refresh
at the next `off_until` or hard expiry and on provider generation changes.

| Snapshot entry | Input to `plan::Readings` |
| --- | --- |
| Provider absent | Leave ordinary provider keys to the planner. |
| Registered provider with no accounts | Insert the provider with an empty vector. |
| Accounts all off | Retain the ordered rows with `disabled` set. |
| Accounts all at their cap | Retain enabled rows. Supply caps and separate allowance readings so the planner can explain each hold. |

Copy the login ID, agent, user and plan, effective weight, user model restriction
and observed list separately. Convert hard expiry to milliseconds. Pause, lapse
and switch-only mode exclude a login from ordinary routing. `active` tracks the
agent's own sign-in independently. Missing quota evidence is unknown. Obtain it
after reading accounts, with no account or quota lock held. The planner owns
model matching, busy state, cap checks and refusal text.

## Identity and disclosure

Use `login.key` for edits, permissions and credential lookup. Keep a saved `id`.
For a legacy row without one, use the 0.1.17 `loginID` fallback until the next
write persists it (first eight SHA-256 bytes in hex over `magpie login\n`, the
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
stop deadline). A stale record,
changed identity or insert collision returns `Conflict`. Re-read before deciding
whether another renewal is necessary. Preserve unrelated fields on update.
The public `Store` has no credential getter. Errors carry fixed categories only.

## Edits and remaining coverage

`Store::edit` changes one field or a full order of stable IDs. Blocking edits
and private operations run off the async executor. Validate under the owning
file lock and publish only committed changes. Preserve unrelated settings and
unknown JSON, including unknown account types. Keep the legacy wire format.

| 0.1.17 reference | Contract and pending tests |
| --- | --- |
| `logins.go`, `logins_on.go`, `login_off_until.go`, `account_order.go` | `logins.json` owns state, pauses, deadlines and order. Re-read after taking `logins.json.lock`. Test competing writers, damaged input, fallback IDs, deduplication, ordering, timed wake and rollback in A1 implementation. Switching an agent belongs to its adapter. |
| `account_names.go`, `account_models.go`, `account_modes.go`, `account_weight.go`, `account_caps.go` | Use the existing provider store's `accounts` and `billing` maps. Test resets, inherited settings, model lists, account and window caps, and empty, disabled and capped pools in A1 implementation. |
| `account.go`, `account_seats.go`, `account_relist.go` | A1 consumes safe login and cached model facts. Provider credential tests belong with the respective adapters, quota card matching with F1 and network refresh with discovery. |

Use `Access::Private` for atomic writes. Unix files use mode `0600`. Windows
inherits directory permissions, so other local users may have access in a
shared portable folder. Keep a `logins.json` symlink and replace its target.
Keep the previous good file in `.bak` before writing, fall back on startup and
archive unreadable bytes as `.bad-<time>` before replacing them. As an intentional
difference, omit `dimagent` from lists but preserve its records on disk like
other unknown types.

`tests/unit-rust/tests/accounts.rs` demonstrates a disabled login from a host
adapter, a stable public pin across a rename and plan change, and permission
reference resolution with a wrong-provider counterexample. It exercises no
persistence, credential handling or request dispatch.
