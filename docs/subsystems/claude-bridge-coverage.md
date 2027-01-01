# Claude Code subscription requests

[Gateway selection](../../crates/moepie-gateway/src/run/claude.rs) routes an
eligible local Claude account to the subscription host. The host borrows a
[verified account](claude-accounts-coverage.md#running-a-child-and-switching-accounts)
for the lifetime of the child process. A local subscription model probe uses
the same gateway and ledger. `provider test --as claude-code` exercises a
keyed Messages relay with Claude Code request characteristics.

## Verification scope

The Windows integration tests used a real ConPTY and a running Ubuntu-26.04
WSL distribution with a stand-in CLI. Both the tool and proxy fixtures reached
the private Windows loopback listener. Separate terminal observations used
Claude Code 2.1.358 on Windows with a synthetic login and a loopback server.
Live subscriptions and discovery across multiple distributions remain untested.

## Request modes

The gateway pins the mode, account, model and proxy for the attempt. The
[settings migration](migration-settings-coverage.md) keeps `claudePrintMode`
and `claudeRunsMost`.

| Mode | Input and completion |
| --- | --- |
| Interactive, the default | Start a pseudo-terminal. Wait for the prompt and, if needed, tool discovery. Paste the turn. Match the workspace, session and user input in the transcript before forwarding a reply. An unavailable terminal ends this attempt without starting Print. |
| Print, selected by `claudePrintMode=true` | Start `claude -p` with stream JSON. Send the initial user record. A written tool call can trigger one corrective turn. Wait for the CLI result and process status before reporting success. |

Interactive requests that require URL images, a structured output format or
explicit preservation of client cache marks fail before the CLI starts.
The host can release verified text before the final result. A disconnect
still cancels the worker and triggers cleanup.

## Tool calls written as text

When tools are available, the bridge can hold a line that looks like a call
and ask the same process to invoke the tool. Only a real invocation reaches
the client as `tool_use`. Earlier text survives, including examples in the
middle of a line. The bridge keeps a repeated written call as text and also
keeps the original text when the corrective input is unavailable. The two
turns contribute to the same usage total. Streamed events and complete JSON
responses share the assistant message used to match the next tool result.

The [seven legacy cases](textcalls-coverage.md#other-routes) map to the
[bridge tests](../../tests/unit-rust/tests/claude/bridge_written.rs).
[Continuation and cleanup tests](../../tests/unit-rust/tests/claude/bridge_revision.rs)
check multi-block replies, input closure, usage and transcript ownership.

### Tool calls that arrive before the transcript

An interactive tool can reach the client before Claude Code writes the
corresponding message. The bridge matches the later transcript by tool ID,
name and arguments. It tracks cumulative counts by upstream message ID.
Each reply includes only the increase since the last tool reply was sent.
A corrective prompt does not settle usage. If Claude Code reports cache
write durations, the bridge keeps five-minute and one-hour counts separate.
A later report that adds no classified writes leaves the next reply's cache
breakdown untouched. A text block can carry counts that a later tool block
omits. If a callback arrives between them, only counters are kept until the
matching tool block confirms the same message ID.

After an early tool call, the bridge waits for the turn boundary before
releasing final text. A late record can still change the input counts in
the first stream event. The [late usage tests](../../tests/unit-rust/tests/claude/bridge_late.rs)
check complete JSON replies, both raw usage events and the SQLite ledger for
each round, including split messages, repeated records, missing counters and
a closed terminal.

## Interactive text and images

The [terminal adapter](../../crates/moepie-gateway/src/claude_bridge/images.rs)
stages inline PNG, JPEG, GIF and WebP data in a private directory for each
turn. It sends the text and file paths as separate bracketed pastes in the
original order. The 256 KiB terminal limit counts the text and pasted paths.
A WSL child receives the corresponding Linux paths. With no tools, the host
supplies `{"mcpServers":{}}` because the tested CLI rejected `{}`.

Claude Code may collapse several lines into one paste tag. On the tested
version, two literal `[Image #9]` strings between images left the attachment
numbers at 2 and 10. When the intervening text collapsed, the numbers were
2 and 4. The adapter counts newly visible copies of each literal and ignores
an old folded tag briefly painted twice during a scroll. It sends Enter once.

The [transcript check](../../crates/moepie-gateway/src/claude_bridge/pasted.rs)
requires the matching session, working directory, message text, attachment
numbers and ordered image blocks. The CLI sometimes compressed images over
512,000 bytes to JPEG or resized a long edge to 2,000 pixels. A changed
image must fit the observed format and dimension rules. The same prompt
must also have a local companion row listing every staged path in order.
An unrecognized transformation fails verification. The live reader and the
continuation check use the same rules.

The reply directory uses the same [private workspace permissions](signin-coverage.md)
as the account tools. `reply_is_private_before_staging_and_refuses_reuse`
checks the empty directory on Windows before staging. A separate Windows
and WSL check verified that the guest could read, append, create and rename
synthetic files, then the host could remove the workspace after guest exit.

A verified input lets the host release the files while retaining the session.
An unconfirmed WSL shutdown keeps unread images with the protected workspace.
The legacy `TestDropLeft` removed old temporary folders by age. This version
has no age-based sweep of other workspaces. An abrupt host exit can leave a
private directory behind.

## Continuations and process limits

- A positive `claudeRunsMost` overrides the host limit. The admission wait is
  bounded by the request deadline and 120 seconds. A worker keeps its slot
  during tool calls, process cleanup and account reconciliation.
- For eligible completed turns, the host retains up to 64 entries for five
  minutes each. A matching caller session, configuration generation, account,
  user, mode, model, settings and ordered history identify a candidate. The
  host rechecks the proxy, account, workspace and transcript before forking a
  new session at the verified turn. Only the new input goes to that session.
- A tool call keeps its worker alive. The gateway matches the caller's
  original result IDs and order before passing a reply to the waiting tool.
  A continuation that also supplies user text needs enough history to start
  again. The replacement waits for the previous worker to finish.

## Windows and WSL

Windows prefers the native executable. Interactive requests run under a
ConPTY helper in the Windows job. The helper keeps the last input writer
until the child exits and drains output after the gateway closes its pipes.
The [terminal regression](../../tests/unit-rust/tests/proc/terminal.rs) checks
that the child can still write 512 KiB before cancellation and that the
helper and descendants exit before the account lease changes hands.

On Unix the gateway sends SIGTERM and allows five seconds for cleanup.
On Windows `stop_claude` terminates the job immediately. Cancellation can
interrupt the CLI while it saves account data or removes a refresh lock.
Keeping the console open until termination cannot guarantee a completed save.

If the configured command is `claude` and
there is no native program, the gateway checks `noWSLAgents` before listing
running distributions. A missing settings file allows discovery. A disabled
or unreadable configuration blocks it.

1. [Discovery](../../crates/moepie-gateway/src/claude_bridge/wsl.rs) skips
   `docker-desktop*`, prefers the running default and rechecks the running
   list before launch. The two system calls can race with distribution exit.
   Only a clean, empty control channel and exit 42 or 43 permit continuing to
   another distribution. A failed transfer or invalid handshake ends the attempt.
2. The [bootstrap](../../crates/moepie-gateway/src/claude_bridge/wsl_bootstrap.sh)
   can request a matching Linux CLI beside the Windows executable. The host
   pins the file and sends its bytes. The guest verifies length, SHA-256,
   architecture and private protocol version in a fresh private directory.
   If staging is unavailable before transfer, the bootstrap checks fixed
   guest installation paths. No package installation is involved.
3. The Linux helper reports its identity before receiving account paths.
   Both sides check the directory mapping. The run uses the saved account
   and a private guest home. Reuse requires the same distribution, UID, boot
   ID, PID namespace, Claude path and helper identity. A staged helper is
   identified by its digest so the temporary path may change each turn.
4. A per-run loopback probe gates the tool channel and loopback proxy. If it
   fails, requests needing either one stop before the guest receives the
   launch record. Text requests without those requirements can continue.
5. [Linux supervision](../../crates/moepie-core/src/proc/wsl_guest.rs) owns
   the descendants. For Print with tools, private protocol v5 allows one
   optional corrective `user` line after the initial record. The line must
   fit in 4,096 bytes including the newline. A final successful result lets
   the host send one zero byte to finish the child's input. The host
   keeps the control pipe open while waiting up to ten seconds for exit.
   Host EOF cancels the run. A Windows process exit alone cannot release the
   account. An armed reservation needs the matching cleanup receipt, even
   after the gateway restarts.

## Test map

| Target | What to check |
| --- | --- |
| [`claude`](../../tests/unit-rust/tests/claude.rs) | Account ownership, cleanup receipts, quota routing and, on Unix, bridge behavior, interactive startup and tools. |
| [`claude_process`](../../tests/unit-rust/tests/claude_process.rs) | Native stand-ins exercise both modes, a tool arriving before its transcript, session resume, account selection after quota exhaustion and client cancellation. Windows interactive tests need Bun. |
| [Image stand-in](../../tests/unit-rust/tests/claude/process_images.rs) | The two-image order and cleanup from 0.1.17 `internal/claudetui.TestShimPastesImages`, including a second turn. The [gateway tests](../../tests/unit-rust/tests/claude/bridge.rs) check the URL rejection. |
| [Terminal pacing](../../tests/unit-rust/src/private/claude_bridge_images.rs) and [transcript](../../tests/unit-rust/src/private/claude_bridge_transcript.rs) | Split redraws, literal and repeated image numbers, private file cleanup, reordered blocks, source paths, exact read boundaries and folded text. [Format cases](../../tests/unit-rust/src/private/claude_bridge_pasted.rs) cover size and geometry checks. |
| `moepie-core` library, `proc::wsl_` | Framing, settings and distribution names. Linux also checks snapshot ownership, child reaping, pipes and socket half-close. |
| `moepie-gateway` library, `claude_bridge::wsl` | Windows checks file pinning, version and architecture, partial input and slow path mapping. |
| [Opt-in Windows tests](../../tests/unit-rust/src/private/claude_bridge_wsl.rs) | A running `Ubuntu-26.04` with an isolated helper and [synthetic CLI](../../tests/unit-rust/fixtures/claude_wsl.py) exercises resume, image paths, tools, a written call corrected through the companion, proxy reachability, cancellation and exit status. The tests choose a fixed distribution and skip installed CLI discovery. |

The opt-in tests require `MOEPIE_TEST_WSL_ROOT` and a matching Linux helper
on both sides for the companion cases. A loopback refusal checks the refusal
path only. These tests use synthetic logins and cannot establish live OAuth
behavior or compatibility with an installed Claude Code version.
