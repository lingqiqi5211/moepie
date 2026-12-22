# Tests

All tests are here; source directories hold none (R-ARCH-01).

| Directory | Holds | Run |
| --- | --- | --- |
| `unit-rust` | unit tests of the crates | `cargo test -p moepie-unit-tests` |
| [`conformance`](conformance/README.md) | HTTP and SSE against both CLIs, plus WebSocket, routing and web cookie checks on 0.1.17 | `cargo test -p moepie-conformance` |
| `support` | temporary homes and isolated environments shared by both Rust test crates | exercised by both suites |
| `guards` | tests of `scripts/guard.ts` | `bun test tests/guards` |
| `fixtures` | captured requests, streams and files | — |

`cargo test --locked -p moepie-unit-tests --test openapi` checks the published
OpenAPI file against the Rust contracts, including unmounted operations.
`bun run contracts:check` verifies the generated TypeScript. See the
[generator instructions](../docs/integrating.md#generate-and-check-the-contracts).

`plugin-host` and `e2e-web` are added with the first code they test.

A Rust test that touches files or starts programs does it in a `TestSandbox`: a
temporary home, with none of the user's environment and proxies that lead
nowhere. Code under test takes its paths and its `Clock` as arguments. The proxies
stop only programs that follow them, so a test must not name an outside address.

On WSL, use a Linux filesystem for the sandbox, for example `TMPDIR=/tmp`.
A Windows mount without Unix metadata can report mode `0777` even for a
private file. That also forces a rewrite during the unchanged-file test.
