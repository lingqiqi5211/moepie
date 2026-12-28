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
sign-in attempt claims the save.

`Registry::builtins` registers Claude for sign-in only. Claude Code owns OAuth
and token rotation. `Challenge::External` connects its child process to the
[sign-in host](signin-coverage.md). The host snapshots the original login before
launch. The child gets a private configuration directory. The browser helper
accepts one URL in that directory. It never opens the URL. A pasted address
must match the redirect and state of the current attempt. Only the code and
state go to the child's standard input. Keep both out of diagnostics.

After a successful commit, activation checks the original snapshot again.
If the user changed it, the saved account remains connected and the host
reports the activation warning. A setup token is eligible only for replies.

## Running a child and switching accounts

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

`Claude::switch` blocks new runs for the destination, signals `handovers()`
and waits up to 90 seconds for running children. It checks the isolated login,
then takes the home refresh lock, the lock beside the resolved directory and
the profile lock in order. It saves the outgoing login before installing the
destination. `Claude::forget` must switch away before removing the active seat.
If that fails, it leaves the seat in place. Before publishing the home
profile, the handover reads the credential back and checks the value, storage
backend and ownership of the locks. If a concurrent edit blocks the profile
write, it restores the previous credential only while the installed value is
still current on the same backend and it still owns the locks.

The `accounts add claude` command uses the sign-in host. F2 owns the common
switch and remove commands and can call the typed methods on `Claude`.

`proxy.rs` tracks the three managed keys in `claude-proxy-env.json`. A saved
account proxy map and a current account are required. Only explicit HTTP(S)
settings from that account or its subscription qualify. User edits, including
lowercase keys, take precedence. Temporary bridge addresses stay in the child.

## Usage

`moepie_server::signin::claude::read_usage(runtime, key, zone)` performs one
`claude -p /usage` read. The caller owns scheduling and history. Keep
`Reading::sampled` when reusing a reading. `Claude::kept` checks the saved
identity. `Claude::invalidate` clears the entry and supersedes in-flight reads.
A newer observation can supersede a CLI read even on a fixed clock. A denied
read clears the cached value. Use `Reading::elapsed` to age the windows before
converting them with `Reading::allowance`.

## Test map

The `claude` target in `tests/unit-rust/tests` uses synthetic accounts.
The table maps test intent. Unix-only tests use local scripts for Claude Code
and `security`. Real CLI wrappers, system credential stores, forwarding,
warm-up scheduling and the shared history service require separate checks.

| Go cases or source | Rust tests under `claude/` |
| --- | --- |
| `ClaudeSeatAndPersonalOfOneEmailAreTwo`, `ClaudeSwitchSavesTheFreshCredential` | `accounts` checks one personal seat, two organizations and rotations on both sides of a switch. |
| `ClaudeConfigDirKeychainItem`, `ClaudeLoginKeychainWriteFailureKeepsLoginsFile` | The target root checks NFC service names. `accounts` checks missing, denied, hex and failed writes through fake `security`, and checks the post-write readback, conditional rollback, sign-out, read denial and lock replacement. |
| `ClaudeSignInByPaste`, `ClaudeSignInByPastedAddress`, `ClaudeSignInGoesThroughItsProxy` | `login` covers the browser handoff, printed codes, callback rejection, cancellation before claim and reauthentication. In the reauthentication test, the canceled route sees one loopback request for login. The next route sees two, for login and status. `accounts` checks destination and state. |
| `ClaudeSignInBridgesASOCKSProxy` | `proxy` exercises the child bridge against a loopback SOCKS peer. |
| `ClaudeSwitchWaitsForAnotherMagpiesRun` | `concurrent` coordinates two processes through pipes and checks the installed credential. |
| `ClaudeSwitchWaitsForClaudeCodesRefresh`, `ClaudeSwitchStaleAndHeldLocks` | `refresh` checks lock order, backup bytes, timeout, retry and stale takeover. `locking` replaces a lock during a keychain read. `tests/unit-rust/src/private/claude_locks.rs` checks lease identity and release. |
| `ClaudeSwitchOnlyServesNothingAndStillSwitches`, `logins.go` removal paths | `runtime` checks switch-only mode and explicit definitions. `removal` checks fallback order, failed switches and rediscovery. |
| `ClaudeSwitchTakesTheAccountsProxy`, `ClaudeAccountProxyEditedByTheUserStays`, `ClaudeAccountProxyLeavesABrokenSettings` | `proxy_env` checks ownership, JSONC preservation, logout and failure. |
| `ParseClaudeUsage`, `ClaudeResetTime*`, `ClaudeUsageOfAnotherAccountNotKept`, `ClaudeUsageGoesThroughTheSignedInAccountsProxy` | `usage` checks dates, time zones, scopes and overages. `readings` checks delayed results, denial, original sample time and isolated execution. The usage child sends one request through the selected account proxy. The other account and provider route receives zero. |
