# Gateway contract tests

The runner launches a real CLI and a loopback HTTP upstream. It exercises
HTTP, SSE and WebSocket clients without linking the crates under test. Run
from the workspace root. `cargo fetch --locked` prepares a fresh checkout for
the runner's offline CLI build. The runner builds a native CLI with `--release`
when debug assertions are off. It does not forward a command-line `--target` to
the nested build. Use `--nocapture` to see each passing scenario.

```sh
# Workspace CLI, including the local-only checks
cargo test --locked -p moepie-conformance --test gateway -- --nocapture

# Reference CLI built from main at 53919f2f82, version 0.1.17
MOEPIE_BASELINE=/absolute/path/to/moepie-cli cargo test --locked -p moepie-conformance --test gateway -- --nocapture
```

On Windows, set `MOEPIE_BASELINE` to the full path of the reference `.exe` for
the second command only. Use a trusted **CLI** binary for the host OS. The
runner checks its version and PID on the chosen ephemeral port. A clean home,
empty program search path, fake key and local provider prevent dependence on
installed agents or live accounts. Proxy settings alone cannot block all
network access. Keep every test upstream on loopback.

The reference runs from a private copy without portable data beside it. It reads
`$XDG_CONFIG_HOME/moepie/providers.json`. The new CLI gets a separate file via
`serve --config`. `Target::launch` creates a fresh home and writes the catalog
and any test caller keys before each start. Starting again resets budgets,
route selection and learned headers. Only scenarios that test state across
requests share that state. Unexpected upstream requests fail the suite. The
runner stops the CLI's process group or Windows job and waits for exit before
removing its home. Two `healthcheck` probes bracket the first process. A
separate runner test checks that 256 KiB of diagnostics cannot block exit.

## What the test counts

`gateway_contract` is **one** Rust integration test. The reference runs 485
scenarios (404 shared and 81 reference only). The workspace CLI and gateway fixture run the same
404 and 393 local checks, plus one SIGTERM check on Unix. Each scenario is
recorded once after its assertions.
Readiness polls, retries, individual stream frames and assertions do not count
as additional scenarios. Paths in the tables refer to `internal/gateway/` at
the pinned revision unless noted.

| Shared checks | Variants | Reference |
| --- | ---: | --- |
| Z.ai error envelope and unrelated host control | 2 | `zhipu_envelope_test.go`, `internal/provider/zhipu_envelope_test.go` |
| Zhipu Coding Plan retry and reuse | 2 | `glm_coding_key_test.go` |
| A relay rejects dual credentials and the next call reuses the learned header | 2 | `authheader_test.go` (`TestOneAuthHeaderRelay`) |
| Healthy and stopped process | 2 | `internal/cli/` |
| Identity, catalog, single model and missing routes | 10 | `gateway_test.go` (`TestModelsList`, `TestErrorsAndUnknownModel`) |
| Invalid payloads, origins, host, forwarding headers and guard order | 27 | `cors_test.go`, `lan_rebind_test.go`, `lan_proxy_test.go`, `lan_test.go` |
| Chat requests, credentials, opaque arguments and model names | 6 | `gateway_test.go` (`TestPassthroughRewritesModel`, `TestChatPassthroughSendsDeveloperAsSystem`) |
| Waiting for headers (four protocols, streaming and buffered), queuing, delayed 500 with and without fallback, immediate 429 | 12 | `fallback.go`, `queue_keepalive_test.go`, `quiet_keepalive_test.go` |
| Streaming Chat, first event before completion and final bytes | 1 | `gateway.go` passthrough |
| CLI JSON with absent, form or plain text media type | 3 | Captured 0.1.17 requests on both Chat paths |
| Late model and JSON without a media type | 2 | `gateway.go` and captured replies |
| Context overflow code, message, parameter and retry time | 1 | `gateway.go` upstream error handling |
| Both Responses paths, plain GET and missing model | 4 | `gateway_test.go` and `responses_ws_test.go` |
| Responses WebSocket origins, warmup, per-connection history, errors and alias | 9 | `responses_ws_test.go` |
| Chat and Responses in both directions, including native JSON and SSE | 8 | `translate_stream_test.go`, `gateway_test.go` |
| Chat PNG to Chat and Responses | 2 | `translate_stream_test.go` and captured outbound JSON |
| Interleaved Chat tool calls to Responses, JSON and SSE | 2 | `translate_stream_test.go` |
| Live first delta, clean EOF, failed read and cancellation across four paths, plus two translated terminals while HTTP stays open | 14 | `passthrough_severed_test.go`, `translate_severed_test.go`, `continuation_test.go` |
| Complete native Chat line at reset, bare last records and same-block errors | 9 | `passthrough_severed_test.go`, `sse.go`, `stream_failure_response_test.go` |
| Missing or misleading media type, unknown frames and buffered Chat EOF | 9 | `gateway.go`, `notapi_test.go`, `continuation.go` |
| Initial quota, credit and context errors | 6 | `overflow_stream_test.go`, `fallback.go` |
| Explicit null input, missing history, empty arguments and native `ultra` on both paths | 5 | `responses.go`, `prev_response_test.go`, `chat.go`, `codex_ultra_test.go` |
| Five empty `error` values in native Chat and Responses, both JSON and midstream SSE | 20 | `gateway.go` passthrough |
| Messages paths and local count | 4 | `gateway.go`, `count_tokens_test.go` |
| Messages matrix in JSON and SSE, PNG, parallel calls, opaque thinking and cache | 15 | `anthropic.go`, `translate_stream_test.go` and pinned replies |
| Endpoint preference and Claude cache TTL | 10 | `messages_first_test.go`, `anthropic_hour_marks_test.go` |
| Remote count, unsupported endpoints, validation, repair and disconnect | 38 | `count_tokens_test.go`, `tool_blocks_paired_test.go` |
| Reversible Chat call IDs over two turns | 2 | `anthropic_call_ids_test.go` |
| Thread rejection, whole history and a later system turn | 7 | `message_threads_test.go`, `responses_system_turn_test.go` |
| Signed and redacted replay, model switches and thinking after calls | 6 | `reasoning_state_anthropic_test.go`, `responses_hidden_thinking_test.go` |
| Messages turn boundaries, inline instructions, split exchanges and reminders | 8 | `anthropic.go`, `responses.go`, `split_calls_test.go` |
| Optional Messages fields and tool references to Chat and Responses | 16 | `anthropic.go` and pinned outbound requests |
| Prefixed Claude names in endpoint selection, native thinking and cache duration | 9 | `provider.claudeModel`, `anthropicModel` |
| JSON object instructions, Chat stops and interrupted Chat calls to Messages | 7 | `format_test.go`, `chat.go`, `anthropic.go` |
| Fragmented text call | 1 | `textcalls.go` |
| Written calls in JSON and SSE across four protocols, GLM custom calls and escaped plain-text JSON | 35 | `textcalls_glm_test.go`, `textcalls_invoke_test.go`, `textcalls_whole_test.go` |
| Stateless Interactions, including typed validation, three OpenCode captures, Chat and failures | 21 | `interactions_test.go`, `gemini_call_names_test.go` |
| Gemini model list, two missing models and local count | 4 | `gateway_test.go` |
| Gemini matrix in JSON and SSE, inline PNG and interleaved calls | 17 | `gemini_upstream_test.go`, `translate_stream_test.go` and captured replies |
| Gemini UTF-8 estimates, discovery, path, provider key and endpoint preference | 7 | `gemini_image_config_test.go`, `gemini_upstream_test.go` |
| Six signed Gemini calls over two turns and a native cut | 7 | `reasoning_state_gemini_test.go`, `gemini_relay_cut_test.go` |
| Inline and stored Gemini IDs from four clients sent to Chat, Responses and Messages | 24 | `gateway.go`, `gemini_signature.go` |
| Gemini invalid bodies, required tools, JPEG result, generation options and parallel calls | 8 | `gateway_test.go`, `required_tools_test.go`, `gemini_function_parts_test.go`, `gemini_gen_config_test.go`, `gemini_pending_call_test.go` |

[Waiting checks](tests/baseline/wait.rs) run concurrently against separate
loopback upstreams. Chat, Responses and Messages streams must deliver headers
and a comment before the upstream responds. The test holds the upstream for
at least eight seconds and until the second comment arrives, allowing for
the reference's one-second polling interval. Gemini streams and buffered
requests must stay silent down to the first HTTP byte. The workspace uses
its CLI for ten cases. For queueing and fallback, the existing gateway test
process supplies `maxConcurrency` and `fallback`, which `serve --config`
cannot read. It uses the normal router and exits when the runner closes stdin.

[Written tools](tests/translation/written.rs) adds two workspace checks for
a large Chat JSON body and a Responses failure after a partial marker.

[Interactions](tests/translation/gemini/interactions.rs) adds five workspace
checks for cancellation, reset, EOF and failures after partial output in buffered mode. Recordings in
`fixtures/interactions` come from the pinned Go tests (OpenCode 2.4.4).
The signature bytes, identifiers and dates were replaced with fixture values.

The [Gemini suite](tests/translation/gemini/) adds 104 workspace checks.
One checks a reset after a complete native `finishReason`.
Four check Chat bytes around signed, plain, truncated and missing IDs.
Four exercise missing, changed, shortened or unwritable signatures on disk.
Twenty-one check the first live delta followed by completion, cancellation or
reset in seven directions. Thirty-two cover clean truncation, a bare sentinel
and direct or nested errors. Forty distinguish empty output, thinking,
usage, blocked prompts and limits. Two check unmodified native bytes and
credential filtering. See the [Gemini map](../../docs/subsystems/gemini-coverage.md).

The [Messages suite](tests/translation/messages/) adds 192 workspace checks.
Eight cover wire fidelity, headers, endpoint discovery and guards. Twenty-eight
exercise parallel and custom tools, interrupted Responses calls, interleaved
text, raw input and orphan results, including real results after an orphan.
Another 68 exercise stream boundaries and interruption, and 88 distinguish counted,
empty, limited and refused answers. See the [Messages map](../../docs/subsystems/messages-coverage.md).

Of the other 90 workspace checks, the [translation suite](tests/translation/mod.rs)
covers 50. Two reset the Responses connection after the completed data
line and before its blank line. Both clients must get a failure without a
completion marker. [Two checks](tests/translation/custom.rs) mix nested and flat
Chat custom calls in JSON and SSE. [Twenty checks](tests/translation/empty_error.rs)
accept the same placeholders during translation, including the first event.
Two native streams complete on their terminal while the
upstream remains open. The reference can wait for EOF on those paths.
[Eighteen checks](tests/translation/errors.rs) cover incomplete buffered
replies, whole JSON supplied in place of SSE, credential filtering and the
message length limit. These include a 90 KB Chat error in both JSON and SSE.
Six check endpoint preference, discovery, browser
guards and rejection of a nonportable image handle.
See the [Go test map](../../docs/subsystems/protocol-coverage.md).

The other 40 checks cover unavailable management paths,
malformed or repeated origins, media type checks on browser and CLI requests,
invalid form data, retry times, credential masking, ordinary error messages,
cancellation and invalid configuration. They express the limits of the current
listener. Do not treat them as requirements on the old binary. On Unix the
runner also sends SIGTERM while an upstream event stream is open, waits for a
successful exit and checks that the upstream connection closed.

[`chat-cases.json`](../fixtures/gateway-0.1.17/chat-cases.json) holds the
request, expected upstream bytes and mock reply. The runner borrows each JSON
value directly from the file. Reformatting it can change the test input.
`unchanged` expects the original upstream reply. `chat.json` and `chat.sse`
are raw client replies captured from the reference with the local upstream.
Keep the final blank line of the SSE stream and the lack of a trailing newline
in `chat.json`. The streaming check withholds the last event until the first
has arrived. A proxy that buffers the entire reply fails this check.

## Reference-only behavior

The [reference suite](tests/baseline/mod.rs) exercises routes still to port.
Promote a group to the shared run when its implementation lands. Preserve the
reference expectations and extend the target setup when a new configuration
format is needed.

| Additional checks | Variants | Reference |
| --- | ---: | --- |
| Catalogs, quota and usage views, session routing, `/me` | 20 | `gateway.go`, `ollama_test.go`, `caller_usage_test.go` |
| Method, body and protocol errors | 15 | `gateway_test.go`, `count_tokens_test.go` |
| Antigravity region refusal vs quota exhaustion, fallback and next selection | 2 | `region_fallback_test.go`, `agy_quota_test.go` |
| Codex 272K catalog, effort updates for two protocols, native and summarized compaction | 5 | `codex_catalog.go`, `codex_effort_change_test.go`, `native_compaction.go` |
| Ollama chat and generation, JSON and streaming | 4 | `ollama_chat_test.go` |
| Held and restricted keys, charging, budgets and provider RPM | 15 | `key_limit_test.go`, `key_limits_test.go`, `rpm_test.go` |
| Fallback for ten HTTP statuses and a follow-up during cooldown | 11 | `fallback_test.go` |
| Web cookie exchange, provider list and three login actions before and after sign-in | 9 | `internal/gui/web_test.go`, `internal/gui/web.go` |

[Vendor checks](tests/baseline/vendors.rs) use synthetic keys. Both versions check the Z.ai error envelope and an unrelated host control. A loopback
HTTP proxy receives the two GLM host names as absolute URIs for host matching.
It never forwards traffic and rejects CONNECT, including balance probes.
The workspace Coding Plan cases launch the gateway test executable with the
same router, a loopback proxy and an HTTP transport substitution. The normal
CLI still requires HTTPS outside loopback and ignores proxy environment variables.
The Codex catalog check uses an explicit context limit. The Antigravity checks
use local providers that reproduce the region and quota replies.

The pinned CLI cannot redirect the account endpoints for a native Codex turn
or Code Assist history. In a separate 0.1.17 checkout, these Go tests use the
original transport fixtures and parsers for those paths. They are separate
from the black-box count. Run them with a sandboxed home and cached modules.

```sh
CGO_ENABLED=0 GOPROXY=off go test -mod=readonly -count=1 -timeout 120s ./internal/gateway \
  -run '^Test(AntigravityPseudoCallOutOfHistory|AntigravityRegionRefusalAsksTheNextOnANewConnection|AgyCLIQuotaNoticeRestsUntilItsResetAndFallsOver|AgyQuotaNoticeResetIsRead|CodexNativeTurnTakesCodexWindow|NativeCompactionPassesTheTrigger|GLMCodingPlanKeyAtPayAsYouGo)$'
```

[Protocol fixtures](../fixtures/gateway-0.1.17/protocols/) pair synthetic
`up-*` replies with raw `client-*` bytes captured from 0.1.17 for stable native
responses. `tests/baseline/protocols.rs` checks the path, credentials and
translated request at the upstream boundary. It checks the client text,
reported model, event order and completion marker separately. Translated
responses can contain dynamic IDs. Non-streaming Gemini also uses an upstream
stream, so that case checks the assembled JSON instead of a byte snapshot.
Keep the fixtures' exact line endings.

The WebSocket tests use real upgrades on both `/v1/responses` and `/responses`
with a local HTTP/SSE provider. The web cases exchange a synthetic key and
check that disabled accounts reject writes. They do not switch a live login.
See [public compatibility](../../docs/contracts/public-compat.md) for the
external clients and [management](../../docs/contracts/management.md) for the
planned versioned routes.
