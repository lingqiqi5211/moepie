# Codex upstream socket coverage (0.1.17, 53919f2f82)

Stage 7 only. The caller supplies a prepared account POST, the configured turn URL,
identity, proxy and clock. Stage 3c-4 owns endpoint selection, optional zstd (keep
plain bytes for the socket), the enable switch and wiring. The result carries a
`reqwest::Response` for `hold`, including the original POST response on fallback.

## Function inventory

| Go file and functions | Rust responsibility |
| --- | --- |
| gateway/codex_socket.go `RoundTrip`, `socket`, `turn`, `codexSocketEnded` | `codex/socket.rs` dispatch, upgrade via Outbound, prelude and one fresh whole turn before HTTP |
| `codexMessageTooBig`, `refusedTooBig`, `codexShunned`, `shunCodexSocket` | `pool.rs` per-authority transport hints |
| `codexSocketMessage`, `codexCreate`, `withClientMetadata`, `codexSocketHeaders` | `frames.rs` turn eligibility and wire formatting, `socket.rs` handshake |
| `codexSocketError`, `sseEvent`, `codexSocketBody.frame/Read/Close` | `frames.rs` status and framing, `socket.rs` streaming, terminal events and cancellation |
| `codexLimitHeaders` | `limits.rs` synthesize missing headers |
| gateway/codex_socket_keep.go `close`, `closeNormally`, `codexKeepKey/Take/Put/Drop/Drain`, `codexKeptCount` | `pool.rs` exclusive checkout, bounded expiry, shutdown, socket ownership |
| `codexShape`, `codexSocketItem`, `codexSocketItemBare`, `delta`, `withField`, `codexReplyItem` | `frames.rs` history fingerprints and raw input tail |
| gateway/codex_limits.go `codexHeaderLimits`, `codexEventLimits`, `codexLimitsTap.Read/look`, `heardCodexLimits` | `limits.rs` headers and transparent first-event tap. 3c-4 supplies Codex account context, T2-2 owns account updates |
| provider/codex_http1.go `init`, `codexBackend` | existing `server/outbound.rs` route health and HTTP/1-only builder, reused through `catalog::Outbound` |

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
| ReplyHoldsTheCap | `wire_turn` for measured share, T2-2 and 5d-5 for enforcing it on the next account choice |
| LimitsHeard | `limits_heard` |
| BackendOwnRequestsOverHTTP1 | `wire_turn`, existing `live_outbound/http2.rs` `alpn_silence_reconnect_and_slow_upload` for ALPN, 3c-4 and T2-2 for model, warmup, allowance and reset callers |
