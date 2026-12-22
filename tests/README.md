# Tests

All tests are here; source directories hold none (R-ARCH-01).

| Directory | Holds | Run |
| --- | --- | --- |
| `unit-rust` | unit tests of the crates | `cargo test -p moepie-unit-tests` |
| `conformance` | black-box contract tests against 0.1.x and 0.2.0; only the crate exists | `cargo test -p moepie-conformance` |
| `guards` | tests of `scripts/guard.ts` | `bun test tests/guards` |
| `fixtures` | captured requests, streams and files | — |

`plugin-host` and `e2e-web` are added with the first code they test.

A Rust test that touches files or starts programs does it in a `TestSandbox`: a
temporary home, with none of the user's environment and proxies that lead
nowhere. Code under test takes its paths and its `Clock` as arguments. The proxies
stop only programs that follow them, so a test must not name an outside address.
