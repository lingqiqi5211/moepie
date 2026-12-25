# Code standards

They apply to maintainers, contributors and agents alike. Most come from
incidents in 0.1.x. **[guard]** marks what `scripts/guard.ts` enforces today;
the rest is held by tests and review.

## Architecture

- **R-ARCH-01** Tests live in `tests/`, never in a source directory. A test that
  must see private items is a module there, linked from the source file with
  `#[cfg(test)] #[path = "…"] mod tests;`. **[guard]**
- **R-ARCH-02** A Rust file aims for 500 lines and stops at 800; a component file
  stops at 300. At the limit, split. The only way past is a
  `guard:allow-long <issue URL>` comment naming the issue that will. **[guard]**
- **R-ARCH-03** Crates depend one way (see [architecture](architecture.md)). The
  gateway never depends on the agents or the desktop. **[guard]**
- **R-ARCH-04** The desktop is a shell. No Tauri command reads or writes business
  data; everything goes through the HTTP API every other client uses.
- **R-ARCH-05** Bit flags, error codes and event names are defined in one place each.
- **R-ARCH-06** Vendor presets and simple agents are data in `configs/`, not branches in code.
- **R-ARCH-07** Aim for 60 lines per Rust function. Clippy enforces at most 100
  code lines, five parameters and one boolean parameter. The unit and conformance
  test crates are exempt. **[clippy]**

- **R-ARCH-07** Give each decision one implementation. The target owners are
  `moepie-protocol` for `Protocol` and `Vendor`, its `vendor` module for host
  recognition and `sse` for reading an event. Keep vendor header and body
  changes in `protocol/quirks`, presets in `configs/` and failure attribution
  in `core/outage`. Reuse a narrow interface when another stage needs the
  same decision. A new vendor should require only recognition, quirks and
  any presets. Review the boundary before adding a vendor branch to the flow.
- **R-ARCH-08** Aim for 60 lines of code per function and stop at 100, excluding
  comments and blank lines. Use at most five parameters and one boolean.
  Group related inputs in a struct or express distinct choices with an enum.
  Split by responsibility and name the operation each function performs.
  Reserve `#[expect(clippy::too_many_lines, reason = "…")]` for existing
  exceptions such as data tables. Remove it when splitting the function and
  add no new exemptions.
- **R-ARCH-09** Avoid speculative parameters, single-use layers and traits
  with one implementation. Tests may substitute external dependencies such
  as accounts, prices and clocks. See [request flow](architecture.md#request-flow)
  for stage boundaries and state ownership.

## Protocols and vendors

- **R-PROTO-01** A vendor quirk lives in `moepie-protocol/src/quirks/<vendor>.rs`
  and says what it matches. Test that it works for that vendor and leaves another
  vendor's bytes unchanged.
- **R-PROTO-02** If the official client works and moepie doesn't, compare the two
  requests byte by byte before adding a retry or fallback.
- **R-PROTO-03** Tell apart a failure of the account, the model, the request and
  the network. Only the first two may rest an account or a model.
- **R-PROTO-04** Nothing moepie adds to an upstream prompt, tool or header names
  moepie or magpie, and internal headers are stripped. Tests compare what was
  added; a user's own text may contain either word.
- **R-PROTO-05** Values written for another app (types, seconds or milliseconds,
  redirect hosts) come from its source or a capture, never from the field's name.
- **R-PROTO-06** Fix the class: check all four protocols and the sibling agents
  for the same fault.
- **R-PROTO-07** Match vendor hosts in `moepie-protocol/src/vendor.rs`. Keep preset
  data in `configs/`. The guard checks host and URL literals in source files and
  lists exceptions by file and value for default addresses, fixed headers and
  security checks. **[guard]**

## Security and privacy

- **R-SEC-01** Authentication, allowlists, CORS and key limits sit in one outer
  layer that every route passes through.
- **R-SEC-02** Check both `Origin` and `Host`. Refuse `Origin: null`,
  `*.localhost` and rebound hosts.
- **R-SEC-03** An access rule that can't be read never becomes "no rule". Keep the
  last valid one in memory; with none, refuse.
- **R-SEC-04** Masking exempts protocol fields by their path, never by key name,
  and never tool arguments.
- **R-SEC-05** URLs given by users or models are fetched through the one client
  that blocks private networks. Remote browsers can't start actions meant for
  this machine.
- **R-SEC-06** The web UI trades `?k=` for an `HttpOnly; SameSite=Lax` cookie. Only
  the manifest and home-screen icons are served without it. `/me` takes its key
  in a header only.

## Files, credentials and concurrency

- **R-IO-01** Failing to read or parse is "unknown", not "empty". Keep the last
  valid value, say so, and never write the empty one back.
- **R-IO-02** Every persistent write goes through `moepie-core::fs_store`:
  temporary file, sync, rename. **[guard]**
- **R-IO-03** Never replace a user's setting with a default. Touch only the fields
  moepie manages, and remember what was there.
- **R-IO-04** Match accounts by their stable id, never by display name or email.
- **R-IO-05** Don't hold a lock across network, disk, dialogs or channel waits.
  Refreshing a token is single-flight.
- **R-IO-06** Arguments are parsed before anything runs. `--help`, unknown flags
  and previews change nothing.
- **R-IO-07** Processes start through `moepie-core::proc`, which hides console
  windows and ends the whole tree. **[guard]**

## Performance

- **R-PERF-01** On the request path, put a cheap test before any parsing, and never
  scan the whole body of a reply that succeeded.
- **R-PERF-02** Speed is measured to the last byte of the reply, not to the write
  of the ledger.
- **R-PERF-03** Lists carry no request or reply bodies; one is fetched by id.
- **R-PERF-04** Closing the window to the tray destroys its WebView.

## Interface

- **R-UI-01** Colors come from the shared tokens. State is a dot or a badge, not a
  colored edge.
- **R-UI-02** System title bar, scrollbars and standard components.
- **R-UI-03** Pages work at 1280×800 and 390×844. Long lists are virtual.
- **R-UI-04** All text goes through i18n in all five languages; layouts fit the
  longest. Test empty, failed and missing-price states.
- **R-UI-05** API types are generated from the OpenAPI document, never written by hand.
- **R-UI-06** Everything works by keyboard, focus is visible, icon buttons have
  names, and reduced motion is respected.

## Tests

- **R-TEST-01** A bug fix's test fails without the fix. A test that can't fail is not one.
- **R-TEST-02** Tests use local fake servers and a sandboxed home, never the
  internet or the user's own files.
- **R-TEST-03** What a test starts is stopped, and waited for, before it returns.
- **R-TEST-04** Wait for a condition, not for a time. Dates use an injected clock.
- **R-TEST-05** A red branch is the first thing to fix. Don't skip the test.
- **R-TEST-06** Vendor protocols, sign-in, keychains, WSL and packaging are also
  tried for real. Write down what was and what wasn't.

## Working together

- **R-OPS-01** One goal per commit.
- **R-OPS-02** One worktree per task, outside the repository, removed after the merge.
- **R-OPS-03** Try backup and rollback before an irreversible change ships. A
  release needs green CI on its exact commit and every platform's files.
- **R-OPS-04** A mistake made twice goes into [lessons](LESSONS.md), three times
  into this file with a check.
- **R-OPS-05** Every fix on `main` is recorded in [port-from-main](port-from-main.md).

## Compatibility

- **R-COMPAT-01** What others rely on is registered in
  [public compatibility](contracts/public-compat.md). Removing or changing an
  entry is announced one minor version ahead.
- **R-COMPAT-02** Upgrading stops 0.1.x, keeps a full copy of the data directory
  and restores it on failure. Going back also carries the newest sign-ins, since
  the copy's refresh tokens may be spent.
- **R-COMPAT-03** Say which platforms a feature supports. Every released target is
  built and started in CI.
- **R-COMPAT-04** Privacy defaults never loosen silently. 0.2.0 sends no usage
  statistics, and anything new that leaves the machine starts off.
