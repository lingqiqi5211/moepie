# Contributing

## Branches

| Branch | Takes |
| --- | --- |
| `next` | 0.2.0 work |
| `main` | bug and stability fixes for 0.1.x, no new features |

A fix on `main` is also recorded in [port-from-main](docs/port-from-main.md).

## Set up

- Rust through [rustup](https://rustup.rs); `rust-toolchain.toml` picks the version.
- [Bun](https://bun.sh), the version in `package.json`.
- Windows also needs the Visual Studio C++ build tools.

```sh
bun install
cargo test --workspace
bun run check
bun run --filter './web' dev   # the web UI with hot reload
```

## Pull requests

- One goal per commit, subject `area: what a user or caller sees`.
- Fixing a bug? Show the test failing without the fix.
- Say what you ran and what you did not, including platforms.
- Update the documents your change makes wrong in the same commit.

These need the maintainer's look before anyone runs the code: changes to
`.github/` or a release script, a new network address or upload, new reads or
writes of credentials, a new dependency, and binaries or encoded blobs.

## Translations

moepie ships in English, Simplified Chinese, Traditional Chinese, Japanese and
German. New text comes with all five; see [i18n](docs/i18n.md).
