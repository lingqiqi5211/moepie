# Account backend crosswalk (3c-4a, 0.1.17)

This inventory precedes wiring. It describes the independent stage 4 eligibility,
stage 6 preparation, stage 7 transport and stage 8 reply adapters. The runner
owns retries across candidates, reservations, cooldowns, delivery and accounting.
The host supplies credentials, resolved account settings, clock and evidence.

| Legacy functions | Destination and boundary |
| --- | --- |
| codex_backend.go `codexBackend`, `codexAccounts`, `withModel`, `apiKey`, `callKind`, `threadSource` | `codex/routes.rs` dispatch, upgrade gate and model decisions. The next wiring stage uses the existing request decoder, session and model resolver. |
| `sealedTaskError`, `sealedWayOut`, `canSeal`, `sealedReader`, `sealedReaders`, `leadProvider`, `loggedAnswers`, `loggedAnswerers`, `leadFirst` | `codex/seals.rs` evaluates the recorded lead and thread, using protocol `reads_agent`. The host looks up evidence by authenticated scope. Planning applies the predicate to every lane before pins. |
| `compactSigninHeld`, `compactHeldError`, `sealedCompactHeldError`, `compactOn`, `codexSealedFor`, `sealedCompact` | `codex/seals.rs` and `codex/compact.rs` check writer and reader identity. The host supplies current holds and a restricted plan. |
| native_compaction.go `compactionTriggerIn`, `sealedCompactions`, `carriesCompaction`, `compactsNatively`, `nativeCompactionFor`, `plannedCarrier`, `keepsCompaction` | `codex/seals.rs` and protocol compact input. Inspect the group and listed carriers without advancing rotation. |
| `checkpointFor`, `checkpointOf`, `codexPoolCheckpoint`, `checkpointReaders`, `checkpointHeld`, `compactionCarriers`, `keepCandidates`, `compactionWho`, `checkpointError`, `checkpointGone`, `checkpointNotRouted`, `carrierError` | `codex/seals.rs` matches exact writer or account pool, including unlisted writers. No fallback outside caller restrictions. |
| `checkpointsPath`, `checkpointKey`, `wroteCheckpoint`, `saveCheckpoints`, recorder `Header`, `WriteHeader`, `Unwrap`, `Write`, `Flush`, `sealed` | Return checkpoint evidence after a complete response. Persistence belongs to the account host, stream observation to the runner integration. No credential or checkpoint files here. |
| codex_backend.go `codexUpstream`, `codexUpstreamOn`, `codexHeader`, `hopHeader`, `copyHeaders`, `codexRelayedAccount`, provider/codex_request.go sign and session headers, provider/codex_zstd.go `CodexCompressed`, `codexTurnURL` | `codex/upstream.rs` prepares the authenticated request, retains plaintext, uses the listener socket transport and the same HTTP policy. `codex/limits` observes replies. |
| `relayOnCredits`, `codexBusy`, `codexFallsBack`, `codexFallBack`, `handedOnOf`, `fallbacksOnly`, `codexServed`, `codexKeyRefused`, `droppedUnanswered`, `codexUnreached`, `codexFailedEmpty`, `codexWho`, `codexSaidNothing`, `codexStreamCut`, `routeOf` | Runner integration and 5d-6 consume original status, errors and byte counts. Existing plan, hold, outage, retry, record and delivery own these decisions. Login refresh and credits belong to T2. |
| `codexListKey`, `codexBackendList`, `askCodexList`, `codexModels`, `codexMerged`, `modelsEtag`, `codexOwnOnly`, `codexListTag`, codex_catalog.go `codexCatalog`, `codexTiers` | `codex/models.rs` merges the supplied backend list and scoped catalog. Host fetch, cache and revalidation attach during wiring. |
| `codexCompact`, `compactFailed`, `lacksEndpoint`, `summaryEndedShort`, `upstreamFailed`, `summaryTooLarge`, `itemNotFound`, `inputKindRefused`, `compactFailure`, `summary`, `calledTool`, `answeredWith`, `compactReply`, codex_compact_guard.go | `codex/compact.rs` buffers the whole result, classifies retry and local summary decisions. The runner supplies attempts. Protocol compact owns the transcript. |
| codex_relay.go `CodexRelay`, `relayRefuses`, `relayError`, codex_own_v1.go `codexOwnOffMagpie`, `codexOwnModel` | `codex/routes.rs` relay eligibility and native model choice. Listener guards, actual proxying and fallback selection stay with wiring. |
| codeassist.go `codeAssistID`, `codeAssistBody`, `buildCodeAssistSent`, `decode`, `antigravityTurnedAway`, `antigravityForeseen`, `antigravityRound` | `code_assist.rs` supplies the account, variant, wire model, project, authorization and reply adapter. Protocol quirks own envelope and chunk conversion. Outage and runner own refusal history and search loops. |
| vertex.go `buildVertex`, `vertexThinking`, `vertexBudgets`, `vertexEffort`, `withoutSignatures` | `vertex.rs` delegates to protocol quirks and core Vertex transport. Allow one stripped retry for signature refusal. |

For item rewriting, ID normalization, third-party field removal, Google thinking
and socket lifecycle see `codex-coverage.md`, `code-assist-coverage.md` and
`codex-socket-coverage.md`. Image resizing is T2-2. Title, memory, summary model
selection, desktop lists and subagent model changes are T4-1.
