# Architecture

The shape 0.2.0 is built to. The crates exist; most of what they hold does not yet.

## Crates

```text
moepie-protocol <- moepie-core <- moepie-gateway <- moepie-server <- moepie-cli
                              <- moepie-agent   <-               <- moepie-desktop
```

The Rust workspace forbids `unsafe` code, including in tests and examples.
`scripts/guard.ts` holds the allowed dependencies and fails the build on others.
A dependency is declared when it is first used. `moepie-gateway` and
`moepie-agent` don't know each other: the gateway also runs where there are no
agents, and `moepie-server` is where the two meet. It starts, routes and stops
things, and holds no business rules.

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
