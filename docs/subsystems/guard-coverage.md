# Outer guard and inbound body coverage (T1 7-2)

This is an integration map against 0.1.17 (53919f2f82). The modules are staged. Only the unit test router installs them. The model listener still uses its temporary guard. Test names below omit the Go `Test` prefix.

## Function inventory and ownership

| Go file and functions | Rust destination or later owner |
| --- | --- |
| lan.go `lanGuard`, `callerGuard`, `identifyCaller`, `sharedWith`, `callerKey`, `callerKeys`, `managedKey`, `refusedKey`, `local`, `proxied`, `trustProxy` | `guard.rs`, `guard/caller.rs`, `guard/allow.rs`. Resolve once before routing. Read `Caller` afterwards. Key validation belongs to core/access. |
| `rebound`, `fromBrowser`, `ownHost` | `guard/origin.rs` validates both authorities. |
| `addCallback`, `dropCallback`, `ownCallback` | T2-4 Claude callback registry and handover. No callback exemption before there is an owner. |
| `accountOf`, `appendUsage` | 5d-5 completion uses caller identity and the attempted account. |
| cors.go `corsGuard`, `keyedCaller`, `foreignPage`, `localhostSubdomain`, `hostPort`, `corsAllowed`, `corsHeaders` | `guard/origin.rs`. No removed theme exception. |
| allow.go `AllowIPs`, `allowList`, `allowPrefixes`, `peerAddr`, `AllowedFrom`, `allowedIn`, `allowedListFrom`, `KeepsOut`, `allowed`, `notAllowed`, `AllowGuard`, `refuseNotAllowed` | `guard/allow.rs`. The listener supplies the last good settings or unknown, the environment override and connection metadata. Management can use the same predicate. |
| own_addrs.go `ownAddrs` | `guard/allow.rs` caches a bounded set from the listener's interface reader. OS enumeration belongs to 7-4. |
| auththrottle.go `tooManyAuthFails`, `resetAuthThrottle` | `guard/throttle.rs`, one bucket per gateway, reset by constructing a new one. |
| oneport.go `Front`, `ClientPath`, `FromPagePort`, `viaPagePort`, `takePagePort` | `guard.rs`, `guard/caller.rs`. Server installs it before dispatch in 7-4. |
| agentpath.go `AgentURL`, `takeAgentPath`, `pathAgent` | `guard/caller.rs` consumes registered IDs. The Agent URL writer belongs to Agent wiring (Q12). |
| remote_magpie.go `withCaller`, `callerFrom`, `callerOf`, `label`, `boundedSession`, `passOnCaller`, `claudeTTLOf`, `hostName` | `guard/caller.rs` extracts request metadata and provides remote-only headers. 5d-5 sends them. Listener supplies hostname, T2-4 owns local Claude settings discovery. |
| wsl.go `wslKeyPath`, `WSLKey`, `WSLKeyMade`, `wslKeyHeld`, `wslToken`, `fromWSL`, `asFromLoopback` | `guard/allow.rs` handles private key setup, matching and the local exception. 7-4 injects local socket address and WSL networks. Preserve the real peer. |
| body_room.go `bodyRoomSize`, `bodyFull.Error`, `take`, `letIn`, `give` | `body/room.rs`, admission and drop. Listener supplies the memory limit. |
| request_bounds.go `requestBody`, `readRequestBody`, `idleBody.Read`, `readBoundedRequestBody`, `readChunked`, `readSized`, `overLimit`, `sizeWord` | `body.rs`, limit and idle errors. Use fixed public messages. |
| `decodedBody`, `pooledZstd.Read`, `pooledZstd.Close` | `body/decode.rs`, single-frame bounded decoding, release on drop. |

## Test map

| Go tests | Rust cases or deferred check |
| --- | --- |
| LANGuard, LANModelsWithKeyBesideAnotherToken, NetworkGatewayGuardsEveryRoute | `keys_and_routes`, `loopback_router`. Route enumeration after 7-5 registration. |
| AgentOf | `agent_and_remote` |
| URLOfWildcard, PublicURLShared, InContainer, SharedKeepsPinnedAddr, LANHostsKeepAPublicAddress, LANHostsLeaveOutAProxysTUN | 7-4 binding and advertised URLs. Sharing policy in `proxy_and_page`. |
| LANModelsAsText | 7-5 discovery format |
| ProxiedLoopbackNeedsTheKey, ProxiedLoopbackRoutes, PagePortMarkIsNeverLocal | `proxy_and_page`, `loopback_router` |
| ReboundPageRefused, ForeignPagesRefused, OpaqueOriginNeedsAKey, LocalhostSubdomainNeedsAKey | `browser_boundary`, `malformed`, `loopback_router` |
| CORSOrigins, CORSKeyThroughTheServer, CORSExtensionOrigin | `preflight`, `browser_boundary`, `loopback_router` |
| AllowList, AllowListServed, KeepsOut, AllowListUnreadableSettings | `allowed_peers`, `allow_before_auth` |
| OwnAddrsReadOncePerSecond, OwnAddrsFailedRead, OwnAddrsAsRead | `interface_cache` with injected interface results. OS comparison in 7-4. |
| AuthThrottleBurstThenRefills, AuthThrottleSparesValidAndLocal, AuthThrottleKeepsFirstRefusalHelpful | `throttle_and_redaction`. Never include the secret suffix. |
| ClientPathCoversHandler, ClientPathOnlyClean | `client_paths`. Check every registered handler in 7-5. |
| RemoteMagpieNativeAPI | `agent_and_remote` for inbound metadata. Upstream transport in 5d-5. |
| WSLCallerServedWithSharingOff, WSLViaCallerServed | `wsl_boundary` |
| ServeWSLListensBesideLoopback, WSLViaListenerLetsInWindowsAndWSLOnly, ServeWSLListensAtVia | 7-4 listeners |
| BodyRoomWaitsForARequestToEnd, BodyRoomBiggerThanTheRoomRunsAlone, BodyRoomKeepsOrder, BodyRoomGoneWaiterLeaves, BodyRoomTakesNothingItCantGiveBack | `fifo_and_cancellation`, `expansion` |
| BodyRoomRefusesAfterTheWait, BodyRoomSize, BodyRoomFullAnswers503 | `wait_limit`, `expansion` |
| RequestBodyTooLarge, CodexExpandedBodyBound, RequestBodyUnknownLength, RequestBodyReadError, RejectedBodySocketDoesNotDrain | `bounds`, `frames`, `body_socket` |
| RequestBodySocketTimeout, RequestBodyDeadlineCleared, RequestBodyProgressRenewsIdleDeadline, RequestBodiesDoNotLimitStreams | `read_deadline`, `body_socket` |
| RequestBodyLargeConversations, RequestBodyChunksCopiedOnce, RequestBodyChunkEdges, RequestBodyReadOnceAtItsLength, RequestBodyNotCopiedForItsLastBytes, RequestBodyLengthNotTrusted, RequestBodyReadAtItsLengthServed | `bounds` for byte integrity, sizes and allocation bounds. Go buffer pooling is implementation-specific. |
| EncodedBodiesOnEveryRoute, EncodedEmbeddingsBody, EncodedBodyInflatedPastLimit, UnknownBodyEncodingRefused, ZstdBodyDecoderKept, CodexCompressedTailError | `frames`, `body_socket`. Reject concatenation and trailing bytes. No persistent decoder pool. |
| KeyLimitReservesDecodedBody, AdditionalBodyReadersHaveDeadlines, MCPBodyTooLarge, MediaJSONPastOldBodyLimit, BodyRejectionErrorShapes, CodexBodyReadsPastOldLimit, LargeRequestEndpoints, RequestTailAfterOldLimit | Shared reader in `bounds` and `frames`. Quota integration and protocol envelopes in 7-5, Codex in 3c-4, media and MCP in their route batches. |
