# Outer guard and inbound body coverage (T1 7-2)

This is an integration map against 0.1.17 (53919f2f82). The model listener installs the same modules that the socket tests exercise. See [gateway assembly](assembly-coverage.md) for registration and reload order. Test names below omit the Go `Test` prefix.

## Function inventory and ownership

| Go file and functions | Rust destination or later owner |
| --- | --- |
| lan.go `lanGuard`, `callerGuard`, `identifyCaller`, `sharedWith`, `callerKey`, `callerKeys`, `managedKey`, `refusedKey`, `local`, `proxied`, `trustProxy` | `guard.rs`, `guard/caller.rs`, `guard/allow.rs`. Resolve once before routing. Read `Caller` afterwards. Key validation belongs to core/access. |
| `rebound`, `fromBrowser`, `ownHost` | `guard/origin.rs` validates both authorities. |
| `addCallback`, `dropCallback`, `ownCallback` | `each_child_channel_accepts_only_its_own_capability_and_declared_tools` checks the private tool channel. The public gateway grants no callback exemption. Cross-process restart belongs to T5-4. |
| `keyPageOpen`, `oidcExchange`, `imageTokenAsked` | `guard.rs` treats remote GET/HEAD `/me` as anonymous after sharing and peer checks. Only an exact POST `/v1/magpie/keys/oidc` with a lone JWT-shaped Bearer value retains Authorization for 7-5. The issuer verifies that token and calls `Throttle::failed` on remote rejection. No exemption for key page data. Image file tokens belong to T4-5 with the token verifier and store, so the guard does not yet exempt them. |
| `accountOf`, `appendUsage` | 5d-5 completion uses caller identity and the attempted account. |
| cors.go `corsGuard`, `keyedCaller`, `foreignPage`, `localhostSubdomain`, `hostPort`, `corsAllowed`, `corsHeaders` | `guard/origin.rs`. No removed theme exception. |
| allow.go `AllowIPs`, `allowList`, `allowPrefixes`, `peerAddr`, `AllowedFrom`, `allowedIn`, `allowedListFrom`, `KeepsOut`, `allowed`, `notAllowed`, `AllowGuard`, `refuseNotAllowed` | `guard/allow.rs`. The listener supplies the last good settings or unknown, the environment override and connection metadata. Management can use the same predicate. |
| own_addrs.go `ownAddrs` | `guard/allow.rs` caches a bounded set from the listener's interface reader. OS enumeration belongs to 7-4. |
| auththrottle.go `tooManyAuthFails`, `resetAuthThrottle` | `guard/throttle.rs`, one bucket per gateway, reset by constructing a new one. |
| oneport.go `Front`, `ClientPath`, `FromPagePort`, `viaPagePort`, `takePagePort` | `guard.rs`, `guard/caller.rs`. Server installs it before dispatch in 7-4. |
| agentpath.go `AgentURL`, `takeAgentPath`, `pathAgent` | `guard/caller.rs` consumes registered IDs. The Agent URL writer belongs to Agent wiring (Q12). |
| remote_magpie.go `withCaller`, `callerFrom`, `callerOf`, `label`, `boundedSession`, `passOnCaller`, `claudeTTLOf`, `hostName` | `guard/caller.rs` extracts request metadata and provides remote-only headers. `assembly::caller::first_hop_uses_the_host_label_only_for_remote_gateways` verifies the listener-supplied host label, preserved Via, invalid names and vendor isolation, including the Codex and Ollama adapters. For local settings and process checks see the [Claude Code bridge](claude-bridge-coverage.md). |
| wsl.go `wslKeyPath`, `WSLKey`, `WSLKeyMade`, `wslKeyHeld`, `wslToken`, `fromWSL`, `asFromLoopback` | `guard/allow.rs` handles private key setup, matching and the local exception. 7-4 injects local socket address and WSL networks. Preserve the real peer. |
| body_room.go `bodyRoomSize`, `bodyFull.Error`, `take`, `letIn`, `give` | `body/room.rs`, admission and drop. Listener supplies the memory limit. |
| request_bounds.go `requestBody`, `readRequestBody`, `idleBody.Read`, `readBoundedRequestBody`, `readChunked`, `readSized`, `overLimit`, `sizeWord` | `body.rs`, limit and idle errors. Use fixed public messages. |
| body_text.go `textBody`, `jsonBody`, `needsText`, `lowNext`, `fixText` | `body.rs` after decoding. Preserve valid escape spelling, repair lone surrogates in place and budget one replacement per invalid UTF-8 byte. Exclude binary and form media. |
| `decodedBody`, `pooledZstd.Read`, `pooledZstd.Close` | `body/decode.rs`, single-frame bounded decoding, release on drop. |

## Test map

| Go tests | Rust cases or deferred check |
| --- | --- |
| LANGuard, LANModelsWithKeyBesideAnotherToken, NetworkGatewayGuardsEveryRoute | `keys_and_routes`, `loopback_router`, `every_path_and_both_fallbacks_are_inside_the_guard`. Extend the list when 7-5 registers more routes. |
| AgentOf | `agent_and_remote`, `remote_metadata` |
| URLOfWildcard, PublicURLShared, InContainer, SharedKeepsPinnedAddr, LANHostsKeepAPublicAddress, LANHostsLeaveOutAProxysTUN | 7-4 binding and advertised URLs. Sharing policy in `proxy_and_page`. |
| LANModelsAsText | 7-5 discovery format |
| ProxiedLoopbackNeedsTheKey, ProxiedLoopbackRoutes, PagePortMarkIsNeverLocal | `proxy_and_page`, `loopback_router` |
| ReboundPageRefused, ForeignPagesRefused, OpaqueOriginNeedsAKey, LocalhostSubdomainNeedsAKey | `browser_boundary`, `browser_origins`, `malformed`, `loopback_router` |
| CORSOrigins, CORSKeyThroughTheServer, CORSExtensionOrigin | `preflight`, `cors_exact_names`, `browser_origins`, `loopback_router` |
| AllowList, AllowListServed, KeepsOut, AllowListUnreadableSettings | `allowed_peers`, `allow_before_auth` |
| OwnAddrsReadOncePerSecond, OwnAddrsFailedRead, OwnAddrsAsRead | `interface_cache` with injected interface results. OS comparison in 7-4. |
| AuthThrottleBurstThenRefills, AuthThrottleSparesValidAndLocal, AuthThrottleKeepsFirstRefusalHelpful | `throttle_and_redaction`, `throttle_before_lookup`, `empty_burst`, `request_keys_and_negative_hints`. Never include the secret suffix. |
| Review cases for the OIDC exchange and local token | `exchange_only`, `exchange_router`, `missing_file`, `compare_absent`. Absent keys behave as an empty set for request checks. A corrupt file still fails closed. |
| Review cases for proxy, application and guest traffic | `listed_indirect`, `wsl_list_and_via`, `wsl_replay`, `app_authorities`, `encoded_paths`, `text_origins`, `compare_text`. |
| ClientPathCoversHandler, ClientPathOnlyClean | `client_paths`. Check every registered handler in 7-5. |
| RemoteMagpieNativeAPI | `remote_metadata` for inbound metadata. Upstream transport in 5d-5. |
| WSLCallerServedWithSharingOff, WSLViaCallerServed | `wsl_boundary` |
| ServeWSLListensBesideLoopback, WSLViaListenerLetsInWindowsAndWSLOnly, ServeWSLListensAtVia | 7-4 listeners |
| BodyRoomWaitsForARequestToEnd, BodyRoomBiggerThanTheRoomRunsAlone, BodyRoomKeepsOrder, BodyRoomGoneWaiterLeaves, BodyRoomTakesNothingItCantGiveBack | `fifo_and_cancellation`, `expansion` |
| BodyRoomRefusesAfterTheWait, BodyRoomSize, BodyRoomFullAnswers503 | `wait_limit`, `expansion`, `queued_zstd`, `queued_unknown_zstd`, `queued_gzip`, `queued_wires_leave_space`, `only_waiters_leave_headroom`, `expansion_respects_older_waiter` |
| Second review of exemptions and refresh order | `remote_page_never_checks_keys`, `token_only_bypasses_lookup`, `gateway_exchange_is_metered_and_scrubbed`, `pending_filter_rechecks_before_reading`, `cancelled_snapshot_releases_the_waiter`, `exchange_consumes_only_verified_guest_proof_or_a_local_placeholder`, `clock_rollback_bounds_retry`. |
| Second review of body admission | `repair_waits_with_wire_only`, `fragmented_small_body_caps_spare_capacity`, `queued_uploads_leave_decode_space`. |
| TextBody, GoodTextGoesAsSent, BadTextReachesVendorsAsReplacement, BadTextOnSocketAndGemini | `repair_json`, `repair_limits` compare the exact bytes entering every route. End-to-end forwarding belongs to routing, sockets to 3c-4. |
| RequestBodyTooLarge, CodexExpandedBodyBound, RequestBodyUnknownLength, RequestBodyReadError, RejectedBodySocketDoesNotDrain | `bounds`, `frames`, `body_socket`, `interrupted_socket` |
| RequestBodySocketTimeout, RequestBodyDeadlineCleared, RequestBodyProgressRenewsIdleDeadline, RequestBodiesDoNotLimitStreams | `read_deadline`, `empty_chunks_do_not_reset_idle`, `interrupted_socket`, `body_socket` |
| RequestBodyLargeConversations, RequestBodyChunksCopiedOnce, RequestBodyChunkEdges, RequestBodyReadOnceAtItsLength, RequestBodyNotCopiedForItsLastBytes, RequestBodyLengthNotTrusted, RequestBodyReadAtItsLengthServed | `bounds` for byte integrity, sizes and allocation bounds. Go buffer pooling is implementation-specific. |
| EncodedBodiesOnEveryRoute, EncodedEmbeddingsBody, EncodedBodyInflatedPastLimit, UnknownBodyEncodingRefused, ZstdBodyDecoderKept, CodexCompressedTailError | `frames`, `body_socket`. Reject concatenation and trailing bytes. No persistent decoder pool. |
| KeyLimitReservesDecodedBody, AdditionalBodyReadersHaveDeadlines, MCPBodyTooLarge, MediaJSONPastOldBodyLimit, BodyRejectionErrorShapes, CodexBodyReadsPastOldLimit, LargeRequestEndpoints, RequestTailAfterOldLimit | Shared reader in `bounds` and `frames`. Quota integration and protocol envelopes in 7-5, Codex in 3c-4, media and MCP in their route batches. |

## Wiring and lifetime

`Guard::follow` wraps the complete router, outside the JSON reader and the path and method fallbacks. Supply the real `ConnectInfo<SocketAddr>` and local `Destination` from the socket. Build `Policy` from trusted settings, environment, listener names, addresses and Agent registry. Resetting the policy must not reset the global authentication bucket or the body room. The listener owns both across reloads. Only `Caller` in request extensions carries identity downstream. `managed_credentials` exercises expiry, issuer disabling, browser scope, two simultaneous credentials and a broken key file. Core owns permission intersection and account checks. No quota decisions are made here.

`access::intake` uses `Reader::prepare` on JSON methods. Keep the existing extractor limit at `body::LIMIT`. Other routes call `Reader::read` once and keep the returned `Bytes` alive while using the data. Error adapters can use `Error::detail` and close the connection on rejection. The handler applies its protocol envelope. The 60-second read deadline ends at EOF.

| Listener state | Limit and release |
| --- | --- |
| Failed external authentication | One refill timestamp for all peers. Burst 50, one token per second. At exhaustion, a negative filter holds up to 65,536 fixed-size HMAC tags from the same file read. Discard on next refill check or replacement. It never grants access. No plaintext credentials or peer records. |
| Local interfaces | Up to 256 canonical addresses, refreshed on demand after one second. One background task owns the read even if all callers disconnect. Failure or a one-second timeout clears the set for one second. Late results are discarded. |
| Body admission | FIFO of at most 1,024 completed uploads, 100-second maximum wait. Admit by wire size, expensive decoder window or output growth. Payloads below 1 MiB with small workspaces bypass the queue. The target is the larger of 64 MiB and 1/32 of memory. A single oversized request runs alone. Growth of an admitted body never queues again. |
| Body allocations | One hard limit of three times the larger of target and 512 MiB, plus 16 MiB. Charges include small bodies, queued wire bytes, decoder workspace and both allocations during growth. A failed reservation returns 503 without waiting. On cancellation local buffers and queue positions drop. The last `Bytes` clone releases retained storage. Transport buffers and application copies are outside this budget. |

## Authentication and admission

Remote page headers never establish identity, including for CORS. The exchange exemption requires three nonempty base64url segments, no reserved `sk-magpie-` prefix and no other key field, even an empty one. A custom key with that shape in a lone Bearer header is treated only as a token at this endpoint. All verified guest credentials are consumed before looking up gateway keys. The first nonempty suffix supplies the agent hint. A bare proof leaves a separate Bearer agent available. On a local connection an extra `x-api-key: magpie` placeholder does not prevent exchange. Remote requests still require a lone token. Other exchanges require a gateway key and scrub all key fields. Invalid remote keys use the ordinary failure bucket. The sole remote key lookup in the guard goes through `Guard::check` with screening enabled.

The last permitted attempt and requests without a current filter wait for the filter permit. Recheck the bucket after waiting. At exhaustion, possible matches in a current filter check the live file concurrently. Issued keys require an active issuer and overlapping model permissions in the same snapshot. At most one reader volunteers to refresh the filter on failure (`concurrent_hits_never_wait_for_an_unpolled_success`). The worker returns the permit with its result. Release it after publishing the failure and filter, or on cancellation. A waiting request checks the published filter before it may read. Cap outstanding debt at 50 seconds. A wall clock correction that revives an expired key can still require one refill. In-flight requests that passed before the last-token window can still read concurrently.

Pass clones of one `KeyStore` to the guard and the key writer. A successful edit invalidates negative hints immediately. Independent writers can leave a newly added key unrecognized until the next refill, at most one second. Possible matches always read the live file. Absent hints, an unreadable file or a store larger than the filter limit fall back to live checks. The filter is optional and only suppresses lookups for remote misses. A request with multiple credentials uses one `check_request` snapshot. No local placeholder can bypass a disabled named key or the reserved prefix rule.

`Reader::wrap` accepts simple browser media types only after the guard installed `Caller`. The guarded persistent path also accepts `text/json` and empty content type or encoding. For a Responses socket, measure the expanded POST through the streaming writer before admission. A warmup checks access and the byte limit without requesting a lease. A generation turn allocates the exact size once admitted and holds the charge until completion or disconnect. It trusts no forwarded address. Large zstd histories enter the FIFO before decoder allocation. On contention at the decoded threshold the reader drops all decoder storage and partial output before waiting, then replays once from charged wire bytes. Size plain JSON before admission. A decoded body that would cross the threshold during repair drops its output before queuing and replays once. Waiting uploads leave 7 MiB of headroom for a small wire body, default zstd workspace and overlapping output allocations. For reduced test budgets reserve half the ceiling, clamped to 1–7 MiB. Active readers and larger windows still share the hard ceiling.

## Differential replay

Set `MOEPIE_BASELINE` to a 0.1.17 executable and run `cargo test --locked -p moepie-unit-tests --test guard -- differential::compare --ignored --nocapture --test-threads=1`. `GUARD_SEED` defaults to 72. Each executable copy gets its own temporary home, fixture key, empty provider list and ephemeral loopback port. Verify the version and PID before comparison. Eight fresh pairs of listeners keep each burst below the throttle threshold.

The 1,280 cases cover five authorities and five credential combinations (256 each), ten origins (128 each), four paths, methods and proxy states (320 each), and empty or restrictive allow lists (640 each). Compare status, all `Access-Control-*` fields, `Vary` and `Retry-After`. For a remote page where the old CORS decision depended on a valid credential, also compare against the old response without credentials. A successful fake route responds 200, a missing path or unsupported method 404. A listed preflight can return 204. `compare_text` sends a deliberately incomplete JSON body as text/plain to test ten origins with and without a valid key. A 400 from JSON parsing means the request reached the handler. `compare_absent` checks the local placeholder with the fixture key file removed.

`wsl_replay` uses injected TCP endpoints and a generated guest credential. The same 72 cases were checked against the old `fromWSL`, `asFromLoopback`, `local`, `peerAddr` and `allowedIn` functions with synthetic interfaces. Six endpoint pairs, three credentials, sharing and the allow list yield 18 admitted, 9 unauthorized and 45 forbidden. No real LAN connection is needed.

## Compression choice

`zstd` 0.13.3 provides both a single-frame streaming reader with a decoder window limit and the level-3 writer needed for Codex in 3c-4. Disable the default legacy and dictionary-builder features. The Rust wrapper is MIT-licensed and upstream Zstandard offers BSD-3-Clause. The local registry index also lists a September 2026 release of the wrapper (0.14). A pure Rust alternative such as `ruzstd` (MIT) avoids the native compilation step. Its release history and equivalent encoder and window controls could not be verified from this offline cache. The selected binding builds libzstd via `cc`, so a C toolchain is needed on both Windows and Linux. Both platforms already compile native dependencies. No isolated timing comparison with an alternative was performed.

`zstd_header_budget` covers single-segment sizes, window descriptors, truncation and the 512 MiB ceiling. `frames` and `zstd_stream` exercise the locked binding, including streams with unknown content size, every truncated prefix, a trailing byte and concatenated frames.

## Intentional restrictions

- Reject ambiguous or missing authorities, invalid or repeated origins, repeated credentials of one kind, repeated query keys and any query key on the key page or its data endpoint. Separate supported credential fields still work together. Never echo a rejected key suffix.
- Deny unspecified and multicast peers. A verified WSL guest qualifies as local before consulting the list, including mapped via addresses. Forwarding and page-port marks disable the guest exception. Under a restrictive list a loopback proxy still needs a key even with proxy trust enabled. Empty forwarding marks and the entire `X-Forwarded-` family count. A page-port mark never inherits proxy trust.
- `client_path` checks one decoded path layer. Of 19 legacy path inputs, retain seven extra refusals for residual double escaping, backslash, question mark, number sign, NUL, DEL and invalid UTF-8. Valid escaped colons and slashes work. Decoded traversal and duplicate separators remain forbidden.
- A browser cannot use a `.localhost` subdomain as the gateway name, including the legacy Docker alias. Ignore the removed theme exception. Only a live callback registry can supply the future callback exception. HTTP/2 authority handling belongs to the 7-4 listener.
- Reject ambiguous lengths, stacked encodings, repeated encoding fields, additional members, nested compressed payloads, incomplete data and trailing bytes. Unlike the Go scheduling target, the allocation ceiling also covers unadmitted uploads. `zstd_header_budget` checks window sizing before allocation.
