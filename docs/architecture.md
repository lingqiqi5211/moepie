# Architecture

The shape 0.2.0 is built to. The crates exist; most of what they hold does not yet.

## Crates

```text
moepie-protocol <- moepie-core <- moepie-gateway <- moepie-server <- moepie-cli
                              <- moepie-agent   <-               <- moepie-desktop
```

The workspace forbids `unsafe` code, including in tests and examples, with one
Windows-only exception. Only `moepie-core` can depend on `moepie-win-acl`.
That internal crate denies `unsafe` by default and allows it at documented
Win32 calls. It owns the process token, borrows file handles and copies the
security data into checked Rust slices. `moepie-core::fs_store` owns file
opening and the [permission policy](subsystems/cli-coverage.md#windows-file-permissions).
`scripts/guard.ts` holds the allowed dependencies and fails the build on others.
A dependency is declared when it is first used. `moepie-gateway` and
`moepie-agent` don't know each other: the gateway also runs where there are no
agents, and `moepie-server` is where the two meet. It starts, routes and stops
things, and holds no business rules.

## Request flow

This is the target flow for Chat, Messages, Responses, Gemini, Interactions
and persistent connections. Their entry and delivery adapters differ. The
middle stages share the same request and attempt contracts.

| Step | Owner | Responsibility |
| --- | --- | --- |
| 1. Read | Protocol routes and `socket/` | Build `Ask` with the protocol, model, body, streaming mode, purpose and protocol-specific options. |
| 2. Identify | `guard/` and `core/access` | Resolve the origin and key to a `Caller` without inspecting application fields. |
| 3. Snapshot | `live.rs` | Pin one `Generation` for the entire request, including retries. |
| 4. Plan | `plan.rs` and `core/routes` | Build a `Plan` from that snapshot, the request and current state. Only rotation counters advance. |
| 5. Attempt | `serve.rs` | Visit candidates in order. Only this step decides whether to retry, switch or stop. It consumes typed outcomes and contains no vendor or body parsing. |
| 6. Prepare | `prepare.rs` and `protocol/quirks` | Build an upstream request from the candidate and `Ask` without another catalog lookup or state change. |
| 7. Send | `send.rs` and `backend/` | Dispatch through the selected `Backend` and return the transport result. |
| 8. Hold | `hold/` | Inspect the reply prefix and report whether delivery can begin. |
| 9. Deliver | `deliver.rs` and `translate.rs` | Translate and write the reply. Leave cooldowns and accounting to completion. |
| 10. Complete | `completion.rs` | Record usage, cooldown, affinity and trace once per attempt, including a disconnected stream. The bytes already sent are final. |

Token counting is an `Ask` purpose. It follows steps 1–7 and skips holding
and ledger writes. Add future purposes such as compaction and probes to this
flow. Pass protocol options in `Ask` for preparation to read.

### State ownership

- `Generation` holds immutable providers, catalog, groups and prices. Rebuild
  and replace the whole snapshot when configuration changes. In-flight
  requests keep their original generation.
- `Listener` in `state.rs` owns cooldowns, affinity, admission, allowances,
  learned authentication methods, history and persistent connections. Each
  module exposes methods and keeps its locks private. Release locks before
  waiting on network, disk or another lock. Key entries by stable IDs. Keep
  display names, snapshot addresses and raw credentials out of keys. Document
  the bound or eviction policy of every growing table.
- Keep `Ask`, `Caller`, `Plan`, per-attempt counters and timing local to the
  request. Pass time in from the caller. Avoid global mutable state.

## Processes

| Process | Runs | When |
| --- | --- | --- |
| `moepie-server` | gateway, management API, web UI, synchronous JS middleware | always; inside the desktop app, `moepie serve`, the service or Docker |
| Bun plugin host | provider plugins, tool plugins, async hooks | only with such a plugin installed |
| WebView | the web UI | while the window is open |

One process per machine owns the gateway. The desktop app connects to a moepie
that already serves it, and starts its own otherwise.

Synchronous middleware runs in an embedded JavaScript engine rather than in Bun,
so one hook that hangs can be stopped alone and middleware needs no Bun.

## Files and child processes

Both go through `moepie-core`, and `scripts/guard.ts` fails the build on code
that goes around it.

- `fs_store::write_atomic` replaces a file whole. `fs_store::StateFile` keeps one
  JSON value. Writers take turns across processes where file locks work. On
  lockless volumes, including NFS without lockd (`ENOLCK`), only writers in
  the same process take turns. Run a single writer there. Atomic replacement
  still protects file integrity but separate processes can lose updates.
  Contention times out with `Busy`. Errors opening the file and permission
  failures taking the OS lock still stop the update. The process reserves the
  absolute path and, when available, the canonical path. Some SMB shares allow
  opening a file but deny normalized name queries. If both name resolution
  and file locking are unavailable, use one path spelling and a single writer.
  A symlink and its target share the target's lock, backup and recovery files.
  A slow reader cannot
  overwrite a newer cached value. An unreadable JSON value is
  recovered from `<file>.bak` or the last valid value in memory. The next update
  keeps the damaged bytes in `<file>.bad-<time>`. With no good copy, reading and
  writing both fail and the file stays as it is.
- `proc::Command` runs a program in a process group of its own, without a console
  window. When it ends or its handle is dropped, whatever it started ends too.
  A process that must outlive moepie can't be started this way.

## Local and remote

With a remote gateway selected, pages about providers, routing, groups, usage
and the gateway talk to it. Agents, library and sessions always talk to the
`moepie-server` on this machine.
