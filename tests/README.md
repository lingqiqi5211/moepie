# Tests

All tests are here; source directories hold none (R-ARCH-01).

| Directory | Holds | Run |
| --- | --- | --- |
| `unit-rust` | unit tests of the crates | `cargo test -p moepie-unit-tests` |
| `conformance` | black-box contract tests against 0.1.x and 0.2.0; only the crate exists | `cargo test -p moepie-conformance` |
| `guards` | tests of `scripts/guard.ts` | `bun test tests/guards` |
| `fixtures` | captured requests, streams and files | — |

`plugin-host` and `e2e-web` are added with the first code they test.
