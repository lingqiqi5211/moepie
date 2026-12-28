# Codex upstream socket coverage (0.1.17, 53919f2f82)

Stage 7 only. The caller supplies a prepared account POST, the configured turn URL,
identity, proxy and clock. Stage 3c-4 owns endpoint selection, optional zstd (keep
plain bytes for the socket), the enable switch and wiring. The result carries a
`reqwest::Response` for `hold`, including the original POST response on fallback.

## Function inventory

| Go file and functions | Rust responsibility |
| --- | --- |
| gateway/codex_socket.go `RoundTrip`, `socket`, `turn`, `codexSocketEnded` | `codex/socket.rs` dispatch, upgrade via Outbound, prelude and one fresh whole turn before HTTP |
| `codexMessageTooBig`, `refusedTooBig`, `codexShunned`, `shunCodexSocket` | `pool.rs` origin size hints and proxy-specific handshake refusals |
| `codexSocketMessage`, `codexCreate`, `withClientMetadata`, `codexSocketHeaders` | `frames.rs` turn eligibility and wire formatting, `socket.rs` handshake |
| `codexSocketError`, `sseEvent`, `codexSocketBody.frame/Read/Close` | `frames.rs` status and framing, `socket.rs` streaming, terminal events and cancellation |
| `codexLimitHeaders` | `limits.rs` synthesize missing headers |
| gateway/codex_socket_keep.go `close`, `closeNormally`, `codexKeepKey/Take/Put/Drop/Drain`, `codexKeptCount` | `pool.rs` exclusive checkout, bounded expiry, shutdown, socket ownership |
| `codexShape`, `codexSocketItem`, `codexSocketItemBare`, `delta`, `withField`, `codexReplyItem` | `frames.rs` history fingerprints and raw input tail |
| gateway/codex_limits.go `codexHeaderLimits`, `codexEventLimits`, `codexLimitsTap.Read/look`, `heardCodexLimits` | `limits.rs` headers and transparent first-event tap. The B2 host accepts updates scoped to the checked credential and records each window in send-time order. |
| provider/codex_http1.go `init`, `codexBackend` | existing `server/outbound.rs` route health and HTTP/1-only builder, reused through `catalog::Outbound` |

## Handoff and state

Use one `Transport` per listener with the authorized `Outbound`. `Turn` carries
stable gateway key and account IDs, the exact signed fallback request, the
configured responses URL and the selected proxy. For zstd, retain the matching
plain bytes. Supply an HTTP sender using that same proxy and the normal deadline
and redirect policy. Bound the whole `send` future by the attempt deadline.
`Sent::Socket` counts only the final message bytes. Feed `limits::observe` the
account clock and a synchronous reading sink before `hold`. `shutdown` cancels
pending sends and waits for idle and active socket workers. Drop the send future
or the response to cancel one turn.

The pool holds at most 32 idle wires in return order, keyed by a digest of the
URL, proxy, gateway identity, account, authorization, account header, session,
thread, subagent and parent thread. A prompt cache key can supply the session.
Checkout removes the entry. Idle expiry is ten minutes, absolute reuse lifetime
55 minutes. Disconnect, replacement, eviction and shutdown release the wire.
Up to 256 hints expire independently after ten minutes. A close with code 1009
sets the minimum rejected size for the origin. As in Go, the hint can be missed
if the peer resets a large write before the client reads its close frame. The
current request still falls back to HTTP before the first reply. Handshake
refusals intentionally use the origin plus a digest of the selected proxy, so
one proxy cannot disable upgrades through another. Neither changes cooldowns.

Unlike the global Go pool, each listener owns its connections. `independent_refusals`
and `bounded_origins` cover expiry, renewal and eviction.

`tokio-tungstenite` 0.29 has no permessage-deflate support. The handshake offers
no extensions. Unrequested extensions, unsolicited subprotocols and bad accept
keys fail the upgrade. Untrusted frame headers cannot override transport framing.
Event names containing a line break are omitted. Metadata insertion preserves
large JSON integers. Non-finite usage readings are ignored. The quota tap stops
on a line over 64 KiB, including when it arrives in one chunk. The inbound
WebSocket message bound is the gateway body limit. The handshake and write
budgets are 30 seconds each. A stalled read expires after 300 seconds.

`eight_skipped_frames_commit_the_stream` checks that a close after the eight-frame
prelude cannot issue another request. `changed_history_uses_whole_message_on_same_socket`
checks that a history mismatch can still use its own connection without a previous ID.

## Upgrade and frame regressions

`Outbound::for_upgrade` selects HTTP/1.1 before TLS negotiation on every origin.
`custom_tls_upgrade` completes a turn against a self-signed loopback peer offering
h2 first. `upgrades_keep_the_resolved_proxy_and_separate_http_version` checks
server cache separation. `proxy_only_scopes_handshake_refusals` uses two loopback
proxies to contrast a 403 with a 1009.

`queued_data_before_checkout` sends completion and a stale delta, done or close
in one write. `clean_checkout_after_buffered_timing` verifies immediate reuse
and next-turn headers after eight timing events. `fragmented_utf8_and_active_control_frames`
splits a character around Pong and Ping and checks the returned Pong payload.
`invalid_wire_messages` covers oversized frame lengths, invalid UTF-8 and two
JSON objects in one message, both before and after the first reply.

`unusual_fields_are_transparent` and `error_status_with_non_object_response`
check exact SSE, numeric continuation IDs and the HTTP 429 error body. The
private frame helpers have gateway library tests in `codex_socket/frames.rs`.
`relay_fields` covers token conversions. `create_boundaries` and `json_boundaries`
cover empty, malformed, multibyte and whitespace-prefixed input.

## Differential sample

The offline probe used seed 53919 and 4,096 inputs against the original Go
`sseEvent`, `codexShape`/`delta`, `codexEventLimits`, `codexLimitHeaders` and
`codexHeaderLimits`. All five comparisons matched. SSE and deltas were compared
as bytes, headers as maps, windows as used percentage, duration and reset time.

| Dimension | Samples |
| --- | --- |
| SSE kind | unnamed 799, limits 812, error 804, completed 857, text delta 824 |
| Layout | compact 809, CRLF 827, invalid multiline 831, indented 785, spaces 844 |
| History | unchanged 261, ignored fields 264, keys reordered 286, empty tail 262, model 237, added field 247, removed field 260, tool key order 232, number spelling 247, edited input 251, short input 259, different reply 234, missing reasoning 245, edited reasoning 296, previous ID 261, invalid item 254 |
| Mode and outcome | translated 1,993, native 2,103, delta 1,193, whole 2,903 |
| Quota | limits 3,255, other event 841, meter empty 825, exact `codex` 807, padded `Codex` 858, `codex_other` 800, `gpt-f` 806, preset headers 2,053 (padded 99 in 714, 1.5 in 673, invalid in 666), empty headers 2,043 |
| Credits | has credits 2,048, unlimited 2,730, balance zero 1,398, null 1,360, string 1,338 |
| Usage, primary / secondary | 0 in 674/649, 100 in 659/643, -1 in 639/626, 97.5 in 632/623, 300 minutes in 1,526/1,535, 10,080 minutes in 1,520/1,527 |
| Primary / secondary | reset after 514/506, absolute 513/515, both 527/500, neither 527/519, incomplete 466/529, invalid 499/493, missing 527/533, zero window 523/501 |

The review probe uses the same seed and another 4,096 inputs for event name,
completion ID, status, SSE bytes and `response.create` bytes. Go receives the
trimmed object as it does in its normal dispatch path. The Rust delta replay
prefixes each of the original 4,096 next requests with a space, LF and tab.
Both comparisons matched, including the original 1,193 deltas and 2,903 whole
turn decisions. Invalid create inputs are covered by Rust boundary tests since
Go calls its formatter only with a validated object.

| Review dimension | Samples |
| --- | --- |
| Event type | null 604, missing 581, custom 581, completed 614, error 614, boolean 539, number 563 |
| Response | null 596, string 589, boolean 608, array 617, number 594, object 1,092 |
| ID in completed objects | null 19, empty 23, string 24, integer 15, large integer 18, float 12, boolean 18, object 23, array 17 |
| Status and layout | 429 for 614 errors including 462 non-object responses, 200 for 3,482 others, multiline 2,774, single line 1,322 |
| Create body | empty object 961, spaced empty object 1,047, leading whitespace with stream 1,004, Unicode content 1,084 |

Random inputs did not cover real credentials, network behavior, duplicate JSON
keys, malformed UTF-8, timestamp overflow or compression. Loopback tests exercise
the transport separately, including `hold_reads_complete_and_cut_streams`,
`bad_upgrade`, `capacity`, `cancel_and_shutdown` and `ready_before_terminal_wake`.

## Test inventory

Names below omit `TestCodex`. Tests live in `tests/unit-rust/tests/codex_socket*` unless specified.

| Go test | Rust test or deferred assertion |
| --- | --- |
| TurnGoesOverWebSocket | `wire_turn` |
| SocketRefusedGoesOverHTTP | `handshake_statuses` |
| SocketErrorIsItsStatus | `error_status` for reply, 5d-5 owns rest and account switching |
| SocketClosedEarlyIsCut, SocketTooBigMidReplyIsCut | `cut_after_reply` |
| SocketOnlyForStreamedTurns | `eligibility` |
| SocketTooBigGoesOverHTTP | `size_hint` |
| SocketEndedBeforeReplyGoesOverHTTP | `early_end` |
| KeptSocketSendsTheDelta | `reuse_and_retry`, `history` |
| KeptSocketDeltaAfterTranslatedFinalReasoning, KeptSocketOtherReasoningGoesWhole, KeptDeltaDoesNotIgnoreDifferentReasoning | `history` |
| KeptSocketLostResponseGoesWhole, KeptSocketClosedMeanwhileGoesWhole | `reuse_and_retry`, `silent_close` |
| KeptSocketIsTheAccounts | `identity` |
| KeptSocketLetGo | `expires`, `identity` |
| KeptSocketTakenOnce | `exclusive` |
| KeptSocketOtherReplyGoesWhole | `history` |
| SocketRowCountsWhatTheSocketSent | `reuse_and_retry` for wire bytes, 5d-5 owns ledger handoff |
| ReplyHoldsTheCap | `wire_turn` for WS quota delivery, `assembly::codex_turns::capped_seat_usage_get_recovers_once_and_changes_the_next_route` for HTTP SSE and next selection, `usage_already_over_cap_keeps_the_first_turn_off_that_seat` for the initial GET cap |
| LimitsHeard | `limits_heard`, `quota_header_precedence_and_invalid_values` |
| BackendOwnRequestsOverHTTP1 | `wire_turn` and `live_outbound/http2.rs::alpn_silence_reconnect_and_slow_upload` cover wire behavior and ALPN. B2 checkout carries the same A2 network and selected proxy into generation, model and allowance requests. Warmup and reset callers belong to B3. |
