# Responses continuation and socket coverage

Reference `53919f2f82` (0.1.17), paths relative to `internal/gateway/`.
Socket history and the HTTP cache have different scopes. The check names below
refer to [cache tests](../../tests/unit-rust/src/continuation.rs),
[loopback HTTP](../../tests/unit-rust/tests/continuation.rs),
[real sockets](../../tests/unit-rust/tests/responses_socket.rs) and
[shared socket scenarios](../../tests/conformance/tests/baseline/socket.rs).
Use these short names for the longer tests.

| Short name | Rust test |
| --- | --- |
| Restore | `responses_restore_before_translation_and_retry_only_refused_handles` |
| Scope | `scope_and_storage_are_checked_before_using_the_original_turn` |
| LRU | `history_expires_evicts_and_charges_shared_input_until_its_last_owner` |
| Delta | `only_a_storing_route_with_the_same_key_and_item_count_gets_the_delta` |
| Capture | `capture_orders_done_items_and_rejects_a_failed_or_oversized_reply` |
| Calls | `interrupt_retains_only_delivered_calls_and_their_reasoning` |
| Text | `interrupted_text_is_discarded_and_only_current_instructions_reach_the_provider` |
| Cut | `failed_stream_is_not_a_handle_and_disconnect_cancels_the_next_turn` |
| Drain | `drain_closes_idle_and_finishes_only_the_active_turn` |
| Guards | `guards_message_limits_and_last_two_warmups` |
| Queue | `chat_done_finishes_without_eof_and_queued_turns_stay_in_order` |

| Source | Responsibility | Owner |
| --- | --- | --- |
| `prev_response.go`, `middleware.go`, `gateway.go` | Restore before masking and translation, retain client input and successful output, isolate callers, reject a lost translated handle. | 3a. Native storage capabilities and refusal handling are separate from translated history. |
| `responses_ws.go`, `request_bounds.go` | Client handshake, per-turn POST, frames, two held responses, interruption, drain and message bound. | `socket`, `guard::Replay`, `body::Reader` and the normal request budget. |
| `continuation.go`, `prefill.go` | Protocol ends and cut detection, plus automatic upstream attempts to continue text. | Existing codecs and 3a for the client stream, 3b for vendor modes, 5 for retry policy. |
| `codex_backend.go`, `codex_socket.go`, `codex_socket_keep.go` | ChatGPT account turn over an upstream WebSocket, reuse and HTTP fallback. | 3c. No upstream socket for ordinary HTTP providers. |

The additional boundary checks pin six cases independently of helper calculations.

| Behavior | Rust test |
| --- | --- |
| Charge each handle a fixed 384 bytes and its UTF-8 key length | `history_charges_384_bytes_plus_the_utf8_key_even_for_an_empty_turn` |
| Strip top-level generate even on an actual generation | `generate_true_is_only_a_socket_control` |
| Limit the sum of queued messages and accept exact capacity | `queue_limit_counts_all_frames_and_allows_exactly_the_budget` |
| A delivered call requires a nonempty call_id | `missing_call_id_cannot_commit_an_interrupted_step` |
| Return the current refusal's Retry-After in the error frame | `retry_after_reaches_only_the_refused_socket_turn` |
| Listener shutdown waits until the active turn finishes, without starting queued work | `server_shutdown_waits_for_the_active_socket_before_returning` |

## HTTP and client sockets

| Test file and Go test | Assertion | Rust check or owner |
| --- | --- | --- |
| `prev_response_test.go` · `TestPreviousResponseGivenWholeToChat` | Three requests accumulate text and answers, never the old instructions. | Restore checks three consecutive Chat turns and the full conversation on a protocol switch. |
| `TestPreviousResponseNotFound` | Missing, other-key, anonymous and store-off lookups fail before dispatch. The original key succeeds. | Shared `missing Responses history never reaches Chat`, Scope and Restore. Authenticated caller IDs belong to batch 7. |
| `TestUnknownPreviousResponseRelayedAsSent` | An unknown provider handle passes to native Responses. | `native preference and raw fields /responses` |
| `TestPreviousResponseKeptUpstreamSentNewInputOnly` | A storing upstream gets its ID plus only new input, including after a large image. On refusal the retry includes the whole exchange. | Delta and Restore check the suffix, a 256 KiB image, provider and key changes and lost-ID recovery. |
| `TestPreviousResponseMasked` | With masking on, restored text passes the same filter as fresh input. | Scope and Restore check original input before translation. The actual filter belongs to T5-1. |
| `TestPrevStoreBounded` | Evict by bytes and age, skip a turn larger than half the budget. | LRU and Capture. The Rust budget also charges metadata and references. |
| `TestKeptTurnOwnsItsInput` | Overwriting request storage cannot change saved items. Only input and output bytes count. | Scope and LRU. Item data is copied, shared segments are charged once and instructions are absent. |
| `responses_ws_test.go` · `TestResponsesSocketContinues` | Both aliases, ordered events, three turns, no transport keys upstream, current instructions only. | Shared `WS alias usable after refusal`, Calls and Text. |
| `TestResponsesSocketPlainGET` | Both GETs without upgrade return 405 and Allow POST. | Shared plain GET checks |
| `TestResponsesSocketUnknownPrevious` | Unknown or foreign socket handle fails locally, socket stays usable. | Shared `WS previous from absent` and `WS previous from another socket`, Guards. |
| `TestResponsesSocketWarmup` | Two local frames, no dispatch, first real request includes warmup input. | Shared `WS local warmup` and `WS warmup continuation via upstream SSE`, Guards. |
| `TestResponsesSocketUpstreamError` | HTTP refusal becomes a status and message frame, next turn succeeds. | Shared `WS upstream HTTP error frame` and `WS alias usable after refusal`. |
| `TestResponsesSocketInterrupt` | Reject wrong ID, accept active ID, emit interrupted end, cancel upstream and allow another turn. | Calls and Text. |
| `TestResponsesSocketCutReplyFails` | Emit failure and refuse reuse of the cut reply. | Cut. |
| `TestResponsesSocketGuards` | Reject foreign origins and browser rebinding, allow private DNS for agents, replace caller credentials, recheck disabled keys and limits per turn. | Shared `WS reject`, `custom_socket_host_only_needs_trust_for_browser_requests` and [live socket tests](../../tests/unit-rust/tests/responses_socket/live.rs). |
| `TestResponsesSocketDrains` | Drain idle connections with 1001 and refuse new upgrades with 503 while draining. | Drain also checks an active response. |
| `TestCodexSocketServed` | Account path converts two turns to POST with account headers, metadata, catalog tag and limit events. | 3c |
| `TestCodexSocketOtherPaths` | Other Codex backend upgrades return 426 without dispatch. | 3c |
| `TestHeldTurnOwnsItsInput` | Retain prior, fresh and output items independently of the frame buffer. | Calls and Text inspect the replay after the original frames have been dropped. |
| `TestResponsesSocketChatDoneTurn` | Chat sentinel finishes the turn while HTTP stays open, with text and usage, then a second turn succeeds. | Queue. |
| `TestInterruptedSocketOnlyKeepsDeliveredCalls` | Failed writes do not count. Keep delivered calls and preceding reasoning only. | Calls checks a completed call, pending call, discarded text and trailing reasoning. Cut checks disconnect. |
| `responses_ws_interrupt_resume_test.go` · `TestResponsesSocketInterruptedResponseContinues` | With and without prior history, reject wrong and foreign IDs, cancel, discard text, continue twice without duplication. | Calls and Text for Responses, 3c for the backend alias. |
| `TestResponsesSocketInterruptedResponseKeepsCompletedToolCalls` | Pair a delivered custom call with its result and retain reasoning, including interruption while a completed backend stream stays open. | Calls for active turns, 3c for the account path. |
| `responses_ws_mem_test.go` · `TestSocketTurnBodiesFreed` | Release all twelve expanded bodies after disconnect, including a 256 KiB first item. | Cut checks release of the upstream. The external `socket_memory.py` probe samples process memory across repeated batches of eight simultaneous twelve-turn sessions. |

## Admission on an upgraded connection

`Replay` keeps one copy of the original handshake evidence per connection until the socket closes. The gateway passes only scrubbed headers to the model handlers. Each `response.create` takes a new policy snapshot when dequeued and checks the original peer, destination, WSL proof and gateway credentials. The fresh caller retains the initial agent, trail and session. A rejected turn sends an error frame and leaves the connection open, as in `responses_ws.go` lines 35–40 and 928–957. Remote authentication failures use the listener's existing bucket. `live` tests exercise revocation, expiry, scope and account edits, the usage ledger, proxy-independent guest proof, sharing, allow lists and queued turns over loopback with injected addresses.

`Input::write_socket` emits the expanded POST into the same bounded buffer used for HTTP. The size includes prior turns (`responses_ws.go` lines 514–527 and `request_bounds.go` lines 47–64). `Reader::socket` repairs escaped surrogates and holds the charge through streaming. The two retained histories and the bounded incoming frame queue stay separate. `live` checks admission, cancellation, release on disconnect and the 413 frame. Warmups also pass through the guard and reader even though 0.1.17 returned early for `generate: false`. Deleting a previously recognized custom key also rejects the next local turn to prevent an anonymous fallback.

## Stream completion and automatic retries

`continuation_test.go` tests server-initiated retries independently of a
client sending a new turn. The HTTP stream tests are in the [protocol map](protocol-coverage.md).

| Go test | Assertion | Rust check or owner |
| --- | --- | --- |
| `TestStreamCutMidReplyContinues` | Send Kimi partial text on retry, one thought and one start/end pair. | 3b and 5 |
| `TestStreamCutContinuationEchoDropped` | Drop a repeated prefix and finish once. | 5 |
| `TestStreamCutAfterToolCallEndsAsBefore` | A started call prevents retry, report connection loss. | 5 |
| `TestStreamCutContinuesOnlySoLong` | Stop after two retries and retain partial text. | 5 |
| `TestStreamCutMidThinkingContinues` | Reuse Kimi reasoning without repeating it to the client. | 3b and 5 |
| `TestStreamCutMidThinkingContinuesOnAnthropic` | Retry thought-only output without an empty assistant prefill. | 5 |
| `TestStreamErrorMidReplyContinuesAtOnce` | Stop reading a held error and retry immediately. | 5 |
| `TestContinuationUnecho` | Handle split echoes and divergent prefixes. | 5 |
| `TestStreamCutOnPlainChatEndsAsBefore` | Keep text and report a cut on plain Chat without re-asking. | Shared `exercise_stream` disconnect |
| `TestStreamCutContinuesWithDeepSeekPrefix` | Retry on the beta path with prefix mode. | 3b and 5 |
| `TestStreamCutContinuesOnAnthropic` | Send assistant prefill and join the remaining text. | 5 |
| `TestStreamCutTrimsPrefillWhitespace` | Trim only the upstream prefill, preserve the client's newline. | 5 |
| `TestStreamCutPrefillRefusedEndsAsBefore` | Stop after refusal with the partial text and error. | 5 |
| `TestStreamCutUsageSumsTries` | Sum 7 and 11 prompt tokens and retain 4 completion tokens. | 5 and 6 |
| `TestChatPrefill` | Match vendor and local relay hosts and models. | 3b |
| `TestPrefillHow` | Pick modes by protocol and host, none on Responses or generic Chat. | 3b |
| `TestBuildChatResumePrefillMarks` | Emit prefix or partial plus reasoning only on matching targets. | 3b |
| `TestChatDoneEndsTranslatedReply` | Finish on the sentinel with usage while upstream remains open. | Shared `exercise_stream` complete and Queue for socket usage |
| `TestAnthropicStopEndsTranslatedReply` | Finish on message stop without waiting for EOF. | `messages::endings` |
| `TestResponsesCompletedEndsTranslatedReply` | Finish on completion without waiting for EOF. | Shared `exercise_stream` complete |

## Account transport deferred to 3c

| Test file and Go test | Assertion |
| --- | --- |
| `codex_socket_test.go` · `TestCodexTurnGoesOverWebSocket` | Send a streamed ChatGPT turn and return events and headers. |
| `TestCodexSocketRefusedGoesOverHTTP` | Fall back and remember the refused upgrade. |
| `TestCodexSocketErrorIsItsStatus` | Map 429 and try another account. |
| `TestCodexSocketClosedEarlyIsCut` | Fail a partial reply. |
| `TestCodexSocketOnlyForStreamedTurns` | Keep non-streaming requests on HTTP. |
| `TestCodexSocketTooBigGoesOverHTTP` | Remember 1009 size and use HTTP. |
| `TestCodexSocketEndedBeforeReplyGoesOverHTTP` | Retry even after metadata alone. |
| `TestCodexSocketTooBigMidReplyIsCut` | Never retry 1009 after output. |
| `codex_socket_keep_test.go` · `TestCodexKeptSocketSendsTheDelta` | Send only the suffix of a matching history. |
| `TestCodexKeptSocketDeltaAfterTranslatedFinalReasoning` | Allow omitted final reasoning on translation. |
| `TestCodexKeptSocketOtherReasoningGoesWhole` | Send the whole edited conversation. |
| `TestCodexKeptDeltaDoesNotIgnoreDifferentReasoning` | Different reasoning breaks the prefix match. |
| `TestCodexKeptSocketLostResponseGoesWhole` | Retry a lost ID with full history. |
| `TestCodexKeptSocketClosedMeanwhileGoesWhole` | Reconnect and restore after an idle close. |
| `TestCodexKeptSocketIsTheAccounts` | Separate sockets and IDs by account. |
| `TestCodexKeptSocketLetGo` | Release unscoped and idle connections. |
| `TestCodexKeptSocketTakenOnce` | Concurrent turns cannot borrow one socket twice. |
| `TestCodexKeptSocketOtherReplyGoesWhole` | Detect replaced output. |
| `TestCodexSocketRowCountsWhatTheSocketSent` | Count actual delta bytes and record the transport. |
