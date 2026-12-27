# Plugin host stdio contract, version 1

This is the E1 contract and its test vectors. The process supervisor and Bun
handlers are pending. The wire is private to the Rust core and its bundled
host. Community plugins keep their JavaScript entry points. Installation,
updates and Bun selection happen in the core, outside this protocol. Provider
calls and streaming belong to E2. Tools and asynchronous hooks belong to T4.

## Transport and identity

Use one `magpie-bun` child (`magpie-bun.exe` on Windows) per enabled plugin
that needs Bun. A dedicated pipe pair lets Rust stop a synchronous loop or a
crashed plugin without stopping a sibling. It costs a process per plugin and
does not sandbox the plugin's access to the OS. Start no child for an empty list.

Rust writes `ToHost` to stdin. Bun writes `FromHost` to stdout. Each frame is one
UTF-8 JSON object followed by LF, at most 32 MiB before LF in either direction.
Escape embedded newlines. Bound the reader before buffering a whole line.
A blank line, invalid UTF-8 or JSON, partial final line, oversize frame, unknown
field or tag, or missing required field is a protocol failure. Validate input at
runtime on both sides. TypeScript declarations alone cannot check input bytes.

Every frame carries the exact string `v: "1"`. `init` and `initialized` confirm
the version before any further calls. A missing or different version ends the
session without downgrade. Change both peers together for a wire change.
Rust assigns increasing integer IDs from 1 through 4294967295. Replace the
session before wraparound. Match a reply by pipe pair, ID and expected type.
Serialize ordinary calls per child. On interruption detach the pending call
before issuing `shutdown`. Each call gets one success or `error` unless the
session ends first. `abort` refers to an existing ID and gets no reply of its own.

```jsonl
{"v":"1","id":1,"method":"init","params":{"spec":"demo","target":"/plugins/demo","directory":"/data","providerOptions":{}}}
{"v":"1","id":1,"type":"initialized","provides":["demo"],"hasConfig":false}
```

## Messages and time limits

Rust owns the monotonic deadlines, including pipe writes and reading the full
reply. A shorter caller deadline wins. A reply, event or partial write never
extends a deadline. Only `abort` and shutdown may interrupt a pending call.

| Rust method | Bun success type | Limit | Meaning |
| --- | --- | --- | --- |
| `init` | `initialized` | 20 s from starting this child | Import the resolved target and invoke its plugin functions once. Return the declared provider IDs in `provides` and whether there is a config hook in `hasConfig`. |
| `configure` | `configured` | 20 s per plugin, 40 s for the ordered pass | Run config hooks on a copy of `config`. Return the complete updated JSON object in `config`. |
| `setProviderOptions` | `optionsSet` | 2 s | Replace all provider switches with `options` and invalidate cached listings. Acknowledge after the new values are visible. |
| `abort` | none | 250 ms for cleanup | Signal cancellation of the named call, including work waiting to start. Ignore an already settled ID. |
| `shutdown` | `stopped` | 2 s total through exit | Stop accepting work, cancel pending work, acknowledge and exit. Closing stdin also requests exit. |

`error` shares the original deadline. The only unsolicited frame is `load`.
It has no ID, reply or waiting period. It must never block control replies.

1. Start imports independently. `params.spec` identifies the exact installed
   entry. `target` is its resolved local path and `directory` is the project
   directory. Pass `params.options` through as the plugin's second argument
   (absent or null means unset). `providerOptions` maps provider IDs to maps
   of switch names and booleans. Changes use the full map on running hosts.
2. Skip a failed or expired import for this generation. Discard anything it
   returns later. Process successful imports in `plugins.json` order, regardless
   of completion order. Start with the user's config over `{"provider":{}}`.
   Call `configure` once for each `hasConfig` child, including plugins that
   lose a provider choice. Give each the remaining batch time capped at 20 s.
   Commit only a successful result. On a hook error keep the prior object and
   continue. A timeout retires that child and discards its changes. Skip
   unstarted hooks once the 40 s budget is spent. Rust keeps the final object
   for provider discovery in E2. No child can rely on sharing JS object identity
   or executable values with a different process.
3. Rust uses `prefer` to select the serving spec among healthy claimants of
   each provider ID, falling back to the last claimant in list order. Derive
   conflicts from that selection. Never use arrival order. Keep `plugins.json`,
   `plugins/` and `plugin-auth.json` in their existing formats. No credentials
   file is part of `init`.
4. `load` reports model utilization from `magpie.load`, independent of `init`.
   `provider` is required. Missing or null `account` means provider-wide.
   Otherwise accept only that provider's account key. `loads` maps up to 1,000
   model IDs to percentages in [0, 10000] or -1 to clear. Keep omitted readings
   until they age past five minutes. Keep at most 1,000 models per scope and
   200 account scopes per provider. Accept readings only for providers served
   by this child. Discard events from stale sessions or failed initialization.

## Failure, cancellation and replacement

`error.code` is a closed set. Use `load_failed` for import or factory failure,
`config_failed` for a rejected config hook, `invalid_state` for a valid method
in the wrong phase, `cancelled` for cancellation and `internal` for other host
failures. Keep timeout, child exit and protocol failure local to Rust. Never
send an exception string, stack, raw line or request in an error. Only
`config_failed` leaves the current child usable after a failed call.

On cancellation or timeout, settle the caller once and detach the ID immediately.
Send `abort` best effort, even during `init`. Discard a racing result, including
`cancelled`, and retire this child within the cleanup limit. A blocked writer
cannot delay termination. For shutdown, the two-second limit includes cleanup.
An unexpected exit, broken pipe, malformed frame, duplicate reply or unmatched
ID fails only this session. Preserve an answer already delivered. Close the
pipes, end the child tree through `moepie-core::proc` and reap it. On gateway
exit do this for every session, including retiring ones.

Never replay a failed call or restart in a loop. A failed startup waits for
explicit reload or a changed installation/configuration. After a running child
fails, the next demand may start one replacement. Coalesce concurrent starts.
If that start fails, apply the failed-start rule. Use fresh pipes, repeat
initialization with current settings and reject all traffic from the retired
session. Disable, removal and gateway shutdown suppress restarts. A shutdown
that interrupts another call discards any late reply for the detached ID.

Reserve stdout for frames. Redirect plugin console output away from stdout.
Drain and discard stderr, including child process output, without collecting
unbounded lines. Log only locally assigned session and call numbers, known
method, fixed outcome code and elapsed time. Never log specs, paths, options,
config, account IDs, credentials, bodies, plugin text or parser diagnostics.

## Coverage

[The shared examples](../../tests/plugin-host/wire.ndjson) show one session
through shutdown and a second cancelled during startup. The [Bun test](../../tests/plugin-host/wire.test.ts)
checks the examples against [TypeScript](../../plugin-host/src/wire.ts).
[The Rust tests](../../tests/unit-rust/tests/plugin_host.rs) round-trip the same
frames through [Serde types](../../crates/moepie-core/src/plugins.rs) and reject
bad versions, IDs, tags and unexpected error fields.

Runtime coverage is pending. E1 must exercise `TestStuckPluginLoadHoldsNoOther`,
`TestHostReadRejectsAnUnboundedLine`, `TestHostWriterFailureWakesWaiters`,
`TestHostShutdownPreservesDeliveredAnswer` and the readings in `load_test.go`
from 0.1.17, plus process, installation and upgrade cases. E2 owns
`TestStuckModelListHoldsNoOther` and the fetch flow tests in `host_flow_test.go`.
