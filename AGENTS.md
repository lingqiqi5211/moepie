# Notes for coding agents

This branch is the 0.2.0 rewrite of moepie. 0.1.x lives on `main`, takes bug
fixes only, and is the reference for what 0.2.0 must still do.

## Before you change code

1. Read [code standards](docs/code-standards.md). Rules are cited by id (`R-IO-02`).
2. Read the [subsystem document](docs/subsystems) of what you touch, and
   [architecture](docs/architecture.md) if you add a crate, a process or a dependency.
3. Changing a port, route, file format, environment variable, command or
   release file name? It is probably registered in
   [public compatibility](docs/contracts/public-compat.md).

## Where things go

| Path | Holds |
| --- | --- |
| `crates/moepie-protocol` | protocols, their translation, vendor quirks; no IO |
| `crates/moepie-core` | accounts, routing, limits, ledger, settings; the only file and process layer |
| `crates/moepie-gateway` | model routes, guards, in-process JS middleware |
| `crates/moepie-agent` | wiring of the agents on this machine |
| `crates/moepie-server` | puts them together, management API, serves the web UI |
| `crates/moepie-cli`, `crates/moepie-desktop` | the `moepie` command, the Tauri shell |
| `web` | the only frontend |
| `plugin-host` | Bun process for provider plugins, tools and async hooks |
| `configs` | vendor presets and agent templates, as data |
| `tests` | every test; none in a source directory |
| `native/privacy-filter` | the local masking model's program, released on its own |

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
bun run check
```

## Don't

- Don't commit to `up`; a workflow overwrites it.
- Don't let a test reach the internet or a real `~/.claude`, `~/.codex` or
  `~/.config/moepie`.
- Don't describe something as working in the docs before it is.
- Don't raise a limit in `scripts/guard.ts` to get a change through.
