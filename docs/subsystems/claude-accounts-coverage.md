# Claude Code account coverage

Source names refer to `internal/provider` in 0.1.17 (`53919f2f82`).
The Rust account code lives under `moepie-core/src/accounts/claude`.
The gateway host lives in `moepie-server/src/signin/claude.rs` and `claude/host.rs`.

## Discovery and sign-in

`Runtime::claude_accounts()` returns the local account handle when configured.
Discovery reads the home login outside the account writer lock. `View::logins`
projects saved rows without calling the CLI or opening files. An existing
provider definition takes precedence over virtual discovery. A missing provider
can be added through the local CLI. Its definition stays pending until the
sign-in attempt claims the save. Discovery tracks the credential last confirmed
in the home directory. On sign-out it lapses that saved credential if it still
matches. Discovery publishes the current seat and releases previous `held`
flags in one save. It checks the discovery setting before touching Claude's
directory. If the directory is absent, discovery checks for a login in the
configured credential backend and for pending logout or proxy cleanup before
creating it. A legacy row can gain an account UUID when the credential, email
and organization all match.

`Registry::builtins` registers Claude for sign-in only. Claude Code owns OAuth
and token rotation. `Challenge::External` connects its child process to the
[sign-in host](signin-coverage.md). The host snapshots the original login before
launch. The child gets a private configuration directory. The browser helper
accepts one URL in that directory. It never opens the URL. A pasted address
must match the redirect and state of the current attempt. Only the code and
state go to the child's standard input. Keep both out of diagnostics. A printed
challenge needs an explicit state. The short printed URL used by Claude Code
2.1.341 and later cannot start the paste flow by itself. Continue waiting for
a verified browser or printed link for the usual 30 seconds. If only the short
link appears before timeout or process exit, suggest `claude auth login` on
that machine. The short link is never displayed or sent to the child. A user
can sign in directly in Claude Code for discovery when discovery is enabled.

An interrupted launch can lose its caller before a login ID exists. The
worker holds the host shutdown receiver until it has waited for the process
group, closed the proxy and attempted to clear the isolated credentials and
directory. A status check already in progress keeps its 15-second bound.
The `stalled_cli` tests cover shutdown during launch, a dropped caller and
the short-link timeout. A fake keychain helper checks that the CLI has
exited before the host clears the service for that directory.

After a successful commit, activation checks the original snapshot again.
If the user changed it, the saved account remains connected and the host
reports the activation warning. A setup token is eligible only for replies.

## Running a child and switching accounts

The [subscription bridge](claude-bridge-coverage.md) owns model requests,
tool continuations and process cleanup. A native request follows the steps
below. A WSL request reserves the saved account directory with
`Claude::prepare_guest_reply`, even for the active seat.

1. Call `Claude::prepare_run` with the account key and `Purpose::Reply`,
   `Purpose::WarmUp` or `Purpose::Usage`. Keep the returned `Run` alive until
   the child and its descendants stop. A matching active seat uses the home
   login. Other seats use `claude-accounts` directories keyed by saved name.
2. Apply `Run::apply` to the command. Use the verified `Run::user()` to choose
   the account route. `ChildProxy::resolve` takes the checked route, target
   and loopback capability. Apply it to the child and call `close` on exit.
   A SOCKS bridge requires reachable loopback and lasts only for the child.
3. Pass reply limits to `Run::observe_limits` as fractions. Call `Run::finish`
   even on failure to read back rotated credentials. Set `rejected` only for
   a confirmed loss of sign-in. A changed owner or credential can invalidate
   the result.

`Claude::switch` closes admission to the home and destination directories,
signals `handovers()` for the destination and waits for both sets of run marks.
Moepie stores these locks in `.moepie-claude-locks` inside each Claude config
directory. Processes with separate account stores still coordinate when they
share a Claude config directory. Each drain keeps its 90-second limit. A run
whose directory or mark was replaced cannot save credentials through that path.
Handover checks the isolated login, then takes the home refresh lock, the lock
beside the resolved directory and the profile lock in order. The first save
records the outgoing login and releases previous `held` flags. The next save
marks the destination as `held` after installation. Switching to the current
seat installs its saved credential when the home copy is older. If the second
save fails, the caller receives the error. Handover still reconciles the new
seat's proxy and clears the staged credential if its directory and snapshot
remain valid. Discovery can confirm the installed login on the next pass.
`Claude::forget` must finish the switch before removing the active seat.
Forgetting a seat removes its credentials
and `oauthAccount` from the isolated directory and preserves unrelated settings.
Before publishing the home profile, the handover reads the credential back and
checks the value, storage backend and ownership of the locks. If a concurrent
edit blocks the profile write, it restores the previous credential only while
the installed value is still current on the same backend and it still owns the
locks.

The `accounts add claude` command uses the sign-in host. F2 owns the common
switch and remove commands and can call the typed methods on `Claude`.

`proxy.rs` tracks the three managed keys in `claude-proxy-env.json`. A saved
account proxy map and a current account are required. Only explicit HTTP(S)
settings from that account or its subscription qualify. User edits, including
lowercase keys, take precedence. Temporary bridge addresses stay in the child.

## Usage

F1 calls `moepie_server::signin::claude::read_usage(runtime, key, zone)` for one
`claude -p /usage` read. F1 owns scheduling and history. Keep
`Reading::sampled` when reusing a reading. `Claude::kept` checks the saved
identity. `Claude::invalidate` clears the entry and supersedes in-flight reads.
A newer observation can supersede a CLI read even on a fixed clock. When a run
verifies a legacy owner change in its isolated directory, a usage result is
stored with the saved owner. Before saving an updated credential or UUID,
Claude checks the identity against the resulting profile and plan. If the
credential omits the subscription type, the saved plan still applies. A team or
enterprise identity with an account UUID requires an organization UUID. A
rejected update leaves the current login and backup intact. Reply limits follow
the owner only while their observation is still current. A denied read clears
the cached value. Use `Reading::elapsed` to age windows for presentation. `Reading::allowance(now)` provides numeric windows for gateway
routing and filters the textual `Extra usage` window, as in `routing.go`.

The gateway pairs each visible Claude login with its account and organization
when it builds the subscription snapshot. For each turn it reads the latest
matching sample from memory, including when ChatGPT supplies the other account
readings. This lookup does not launch the CLI or open the login file. A token
rotation can keep a reading for the same verified owner. Replacing the account
or organization in the same slot cannot transfer the old reading. Hidden or
lapsed logins, disabled discovery and stale snapshots contribute no Claude
samples. A validated backup may supply the owner at cold start.

F2 can use `Reading::switch_used_past(share, now)` and
`Reading::switch_room_left(share, now, cap)` on the original F1 reading. These
match the account-wide conditions of `usedPast` and `roomLeft` in
`codex_switch.go`. They skip model-specific and expired windows. Both count
`Extra usage` as 100% while its reset is pending or unknown. `switch_room_left`
returns percentage points below `share` or a lower positive cap for that
window. The F2 caller owns eligibility, sampling freshness and the switch
policy.

## Test map

The `claude` target in `tests/unit-rust/tests` uses synthetic accounts.
The two `claude_process` quota tests run the gateway with stand-in processes.
The first request pins account A. The child reports 91% use against an 80% cap,
through a print event or an interactive error transcript. An unpinned request
then uses B. Both children identify the credential they opened over loopback.
With both accounts capped, the third request returns 429 without starting a
child. The tests reopen the ledger and check attempts, accounts and tokens.
`legacy::handover_legacy_readback` uses the offline Go reader from
`tests/unit-rust/tests/accounts/oracle.go` via `MOEPIE_ACCOUNT_ORACLE`.
It checks the staged backup and final login file after switching from a
refreshed personal account to one of two organizations sharing its email.
The table maps test intent. Unix-only tests use local scripts for Claude Code
and `security`. Real CLI wrappers, system credential stores, forwarding,
warm-up scheduling and the shared history service require separate checks.

| Go cases or source | Rust tests under `claude/` |
| --- | --- |
| `ClaudeSeatAndPersonalOfOneEmailAreTwo`, `ClaudeSwitchSavesTheFreshCredential` | `accounts` checks one personal seat, two organizations and rotations on both sides of a switch. |
| `ClaudeConfigDirKeychainItem`, `ClaudeLoginKeychainWriteFailureKeepsLoginsFile` | The target root checks NFC service names. `accounts` checks missing, denied, hex and failed writes through fake `security`, and checks the post-write readback, conditional rollback, sign-out, read denial and lock replacement. |
| `ClaudeSignInByPaste`, `ClaudeSignInByPastedAddress`, `ClaudeSignInGoesThroughItsProxy` | `login` covers the browser handoff, printed codes, callback rejection, cancellation before claim and reauthentication. In the reauthentication test, the canceled route sees one loopback request for login. The next route sees two, for login and status. `accounts` checks destination and state. |
| `ClaudeSignInBridgesASOCKSProxy` | `proxy` exercises the child bridge against a loopback SOCKS peer. |
| `ClaudeSwitchWaitsForAnotherMagpiesRun` | `concurrent` checks switch and removal during an active run, coordinates two processes with separate stores through pipes and checks directory replacement during a run. |
| `ClaudeSwitchWaitsForClaudeCodesRefresh`, `ClaudeSwitchStaleAndHeldLocks` | `refresh` checks lock order, backup bytes, timeout, retry, stale takeover and a conflict after the new seat was installed. `locking` replaces a CLI lock during a keychain read. `tests/unit-rust/src/private/claude_locks.rs` checks lease identity, parent rename and linked directories. |
| `ClaudeSwitchOnlyServesNothingAndStillSwitches`, `logins.go` removal paths | `runtime` checks switch-only mode, explicit definitions, startup with discovery disabled or no home, and reads with a read-only config parent on Unix. `removal` checks fallback order, failed switches and rediscovery. |
| `ClaudeSwitchTakesTheAccountsProxy`, `ClaudeAccountProxyEditedByTheUserStays`, `ClaudeAccountProxyLeavesABrokenSettings` | `proxy_env` checks ownership, JSONC preservation, logout and failure. |
| `routedAllowance`, `usedPast`, `roomLeft` | `readings` checks 10% and 40% ordinary windows, a 100% window, expiry, and a lone overage notice against both calling paths. |
| Claude limits during routing | `routing` sends loopback Messages requests with and without the ChatGPT account host. It checks the Sonnet and shared caps, reset times and identity changes. Snapshot tests cover token rotation, replacement, hidden and lapsed rows, invalidation, disabled discovery and backup recovery. |
| `ParseClaudeUsage`, `ClaudeResetTime*`, `ClaudeUsageOfAnotherAccountNotKept`, `ClaudeUsageGoesThroughTheSignedInAccountsProxy` | `usage` checks dates, time zones, scopes and overages. `readings` checks delayed results, denial, original sample time, isolated execution and byte-for-byte preservation of both files when a legacy UUID upgrade or known account's subscription refresh is invalid. The usage child sends one request through the selected account proxy. The other account and provider route receives zero. |
