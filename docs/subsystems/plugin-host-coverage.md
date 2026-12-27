# Shared Bun host, private stdio protocol v1

The Rust core owns one active `magpie-bun` (`magpie-bun.exe` on Windows) for
all enabled Bun plugins. With none installed there is no host. Sharing keeps
memory use down and lets config hooks pass JS objects and functions to each
other. Plugins are trusted code with the user's OS access. E1 covers the host
and installation. Provider RPCs belong to E2, tools and async hooks to T4.

## Frames

Each pipe carries UTF-8 JSON objects terminated by LF, at most 32 MiB before
LF. Rust writes [ToHost](../../crates/moepie-core/src/plugins.rs) to stdin.
Bun writes [FromHost](../../plugin-host/src/wire.ts) to stdout. Every frame
requires the string `v: "1"`. `init` must be first. Reject unsupported versions,
unknown fields or tags, missing required values, malformed or incomplete lines
and mismatched replies. Never attempt a downgrade. Rust assigns increasing
positive uint32 IDs. Retire before wraparound. Match the pipe pair, ID and
reply type. When a session ends discard its callbacks and late replies, even
if the new host has reused an ID. Return at most one answer per call.

Rust owns monotonic deadlines including writes. Shorter caller limits win.
One-way controls reuse the target ID. Neither events nor partial replies reset
the clock. [The shared examples](../../tests/plugin-host/wire.ndjson) show a
partial startup, a cancelled call and a renewal that finishes during shutdown.

| Request | Success | Limit and effect |
| --- | --- | --- |
| `init` | `initialized` | 120 s overall. Each import plus factory and each config hook has 20 s. |
| `expire` | none | Immediate. Release the named pending `phase` and `index` of `init` and discard its late result. |
| `setProviderOptions` | `optionsSet` | 2 s. Replace provider switches with the full map and invalidate cached listings. |
| `abort` | none | Immediate best effort. Stop only the named call. Ignore completed IDs. |
| `ping` | `pong` | 5 s from the probe. Only probe after a timeout. |
| `shutdown` | `stopped` | 2 s including exit, up to 15 s total while renewals remain unsaved. EOF on stdin also requests exit. |

## Loading and recovery

`init.params` carries the ordered `plugins` array of exact `spec`, resolved
local `target` and optional second argument `options`, plus the project
`directory`, user `config`, `prefer` map, `providerOptions` switches,
`serial` flag and `heavyMb` RSS limit. Keep `plugins.json`, `plugins/` and
`plugin-auth.json` in their existing formats. Never include a credentials
file in an init frame.

Start imports concurrently. Before entering plugin code flush a `progress`
frame with the init ID, zero-based index, phase (`import` or `config`) and
`done: false`. Send `done: true` on completion or expiry. Run config hooks
in list order on one shared object starting with the user's config over
`{"provider":{}}`. No intermediate JSON conversion or separate batch timer.
Use `prefer` to select among successful claimants of each provider, falling
back to the last in list order. Return one ordered `plugins` entry per input,
with `spec`, `provides`, `ok` and `reason` (null on success). A throw or
asynchronous timeout fails only that entry.

If startup exits, sends bad data or stops responding, reap the process tree
through `moepie-core::proc` and try serial initialization. Only the active
start frame **in the serial pass** can identify a fatal plugin. Skip it for
this generation and start the survivors. Bound diagnosis to one serial pass
and one final launch, all inside the original 120 s. Never blame the last
concurrent starter. Never publish a partial list from a dead session.

During normal operation detach a cancelled ID and discard its late answer.
On a timeout abort the call, then send one fresh probe. A `pong` keeps the host
alive. Never use idle time as evidence of a hang. After a missed probe, broken
pipe, protocol failure or exit, fail outstanding calls without replay and reap
the tree. The next demand starts one shared replacement. Three consecutive
failures without a successful ordinary call suspend restarts until reload or
configuration change. Coalesce simultaneous starts. Gateway exit prevents
restarts and drains active and retiring hosts.

## Events, errors and diagnostics

Events are one-way with no ID or waiting period. They cannot extend a call.

- `renewing.count` is the current number of sign-ins whose rotated credentials
  have not been saved. E2 must increment before renewal and decrement after the
  save. On shutdown stop admission and wait for zero, subject to the total cap.
- `heavy.count` reports held RSS in MiB once. Check every minute after ten
  minutes of uptime. Above the limit run a full GC and report only if still
  above it. Use 512 MiB or half the container limit rounded down in MiB,
  clamped to 128–512 MiB. Retire the old host, let admitted calls finish for
  up to ten minutes and apply the same renewal grace. New calls start a fresh host.
- `load` carries provider, optional account key and model percentages (0–10000,
  -1 clears). Keep provider and account scopes distinct. Readings age out after
  five minutes. Bound each scope at 1000 models and each provider at 200 accounts.

`error` shares the call deadline. Codes are `invalid_state`, `load_failed`,
`config_failed`, `cancelled` and `internal`. Timeout, exit and protocol errors
are local to Rust. Treat all reason text and stderr as private input. Before
logging or display strip controls, suppress request bodies and account data,
redact credentials and local paths with core outage rules, then clip to 2048
UTF-8 bytes. Plugin names may be shown after the same checks. Route console
output to stderr. Drain it line by line, dropping excess bytes after 4 MiB
until the next LF. Never log wire bytes, options or parser exceptions.

## E2 flow control reservation

Reserve `fetch`, `credit`, `head` and `chunk` for E2. A 512 KiB window per
stream shares a 64 MiB budget, with at most 128 streams. Reserve another
64 call slots for RPCs. Count retiring calls too so pending control messages
stay bounded. Charge each frame its payload (up to 64 KiB) plus 2048 bytes
of metadata. Grant credit as bytes drain. Wait at most one minute for a window.
E1 does not send these frames.

## Coverage

[The Bun test](../../tests/plugin-host/wire.test.ts) type-checks the shared
examples. [Rust tests](../../tests/unit-rust/tests/plugin_host.rs) round-trip
them and reject invalid versions, IDs, tags and extra error fields. Runtime
coverage is pending. E2 owns `TestStuckModelListHoldsNoOther` and the fetch
flow tests in `host_flow_test.go`.
