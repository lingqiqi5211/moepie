# Account backend crosswalk (3c-4a and 3c-4b, 0.1.17)

The backend entry point dispatches requests at stage 1. The remaining adapters
cover stage 4 eligibility, stage 6 preparation, stage 7 transport and stage 8
reply handling. The runner
owns retries across candidates, reservations, cooldowns, delivery and accounting.
The host supplies credentials, resolved account settings, clock and evidence.

| Legacy functions | Destination and boundary |
| --- | --- |
| codex_backend.go `codexBackend`, `codexAccounts`, `withModel`, `apiKey`, `callKind`, `threadSource` | `codex/routes.rs` dispatch, upgrade gate and model decisions. `codex/backend.rs` uses the shared body reader, socket upgrade and Responses handler. The caller extension supplies the authenticated identity. |
| `sealedTaskError`, `sealedWayOut`, `canSeal`, `sealedReader`, `sealedReaders`, `leadProvider`, `loggedAnswers`, `loggedAnswerers`, `leadFirst` | `codex/seals.rs` evaluates the recorded lead and thread, using protocol `reads_agent`. The host looks up evidence by authenticated scope. Planning applies the predicate to every lane before pins. |
| `compactSigninHeld`, `compactHeldError`, `sealedCompactHeldError`, `compactOn`, `codexSealedFor`, `sealedCompact` | `codex/seals.rs` and `codex/compact.rs` check writer and reader identity. The host supplies current holds and a restricted plan. |
| native_compaction.go `compactionTriggerIn`, `sealedCompactions`, `carriesCompaction`, `compactsNatively`, `nativeCompactionFor`, `plannedCarrier`, `keepsCompaction` | `codex/seals.rs` and protocol compact input. Inspect the group and listed carriers without advancing rotation. |
| `checkpointFor`, `checkpointOf`, `codexPoolCheckpoint`, `checkpointReaders`, `checkpointHeld`, `compactionCarriers`, `keepCandidates`, `compactionWho`, `checkpointError`, `checkpointGone`, `checkpointNotRouted`, `carrierError` | `codex/seals.rs` checks the newest checkpoint with a known writer. Restrict to that writer or its Codex pool, including unlisted writers. Unknown checkpoints alone impose no reader or native-compaction requirement. Triggers still need a carrier. |
| `checkpointsPath`, `checkpointKey`, `wroteCheckpoint`, `saveCheckpoints`, recorder `Header`, `WriteHeader`, `Unwrap`, `Write`, `Flush`, `sealed` | Return checkpoint evidence after a complete response. Persistence belongs to the account host, stream observation to the runner integration. No credential or checkpoint files here. |
| codex_backend.go `codexUpstream`, `codexUpstreamOn`, `codexHeader`, `hopHeader`, `copyHeaders`, `codexRelayedAccount`, provider/codex_request.go sign and session headers, provider/codex_zstd.go `CodexCompressed`, `codexTurnURL` | `codex/upstream.rs` prepares the authenticated request, retains plaintext, uses the listener socket transport and the same HTTP policy. `codex/limits` observes replies. |
| `relayOnCredits`, `codexBusy`, `codexFallsBack`, `codexFallBack`, `handedOnOf`, `fallbacksOnly`, `codexServed`, `codexKeyRefused`, `droppedUnanswered`, `codexUnreached`, `codexFailedEmpty`, `codexWho`, `codexSaidNothing`, `codexStreamCut`, `routeOf` | Runner integration and 5d-6 consume original status, errors and byte counts. Existing plan, hold, outage, retry, record and delivery own these decisions. Login refresh and credits belong to T2. |
| `codexListKey`, `codexBackendList`, `askCodexList`, `codexModels`, `codexMerged`, `modelsEtag`, `codexOwnOnly`, `codexListTag`, codex_catalog.go `codexCatalog`, `codexTiers` | `codex/models.rs` merges the supplied backend list and scoped catalog. `codex/listing.rs` projects the permitted catalog. `Accounts::catalog` supplies the caller's cached list, tiers and ordering. The host owns cache expiry. |
| `codexCompact`, `compactFailed`, `lacksEndpoint`, `summaryEndedShort`, `upstreamFailed`, `summaryTooLarge`, `itemNotFound`, `inputKindRefused`, `compactFailure`, `summary`, `calledTool`, `answeredWith`, `compactReply`, codex_compact_guard.go | `codex/compact.rs` buffers the whole result, classifies retry and local summary decisions. The runner supplies attempts. Protocol compact owns the transcript. |
| codex_relay.go `CodexRelay`, `relayRefuses`, `relayError`, codex_own_v1.go `codexOwnOffMagpie`, `codexOwnModel` | `codex/routes.rs` relay eligibility and native model choice. Listener guards, actual proxying and fallback selection stay with wiring. |
| codeassist.go `codeAssistID`, `codeAssistBody`, `buildCodeAssistSent`, `decode`, `antigravityTurnedAway`, `antigravityForeseen`, `antigravityRound` | `code_assist.rs` supplies the account, variant, wire model, project, authorization and reply adapter. Protocol quirks own envelope and chunk conversion. Outage and runner own refusal history and search loops. |
| vertex.go `buildVertex`, `vertexThinking`, `vertexBudgets`, `vertexEffort`, `withoutSignatures` | `vertex.rs` delegates to protocol quirks and core Vertex transport. Allow one stripped retry for signature refusal. |

For item rewriting, ID normalization, third-party field removal, Google thinking
and socket lifecycle see `codex-coverage.md`, `code-assist-coverage.md` and
`codex-socket-coverage.md`. Title, memory, summary model selection, desktop
lists and subagent model changes are T4-1.

## B2 production Codex and legacy cases

`Running::with_host` installs the server's Codex account adapter when no host
was injected. The gateway admits the caller and selects a seat from a pinned
frame. The adapter checks the authoritative account again using B1, chooses
the A2 network route and carries the observed credential into dispatch and
quota sampling. Generation, including converted requests, uses the existing
runner. Quota GETs and model lookups have their own time and body limits and
create no turn records.

| Legacy cases | B2 coverage or follow-up |
| --- | --- |
| `CodexOwnModelOneAccountRelayed`, `CodexOwnModelRecordedAsCodexAccount`, `CodexServedNamesTheAccountThatSigned`, `CallerUsageCodexOwnModel`, `CodexAccountTextTurnGoesZstd`, `CodexSignSessionHeaders` | `assembly::codex_turns::production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger` covers a restricted key, two workspaces, the signed and compressed loopback request, usage and ledger attribution. Existing `codex_backend::account_headers_and_body` checks additional session and client headers. |
| `CodexAPIKeyRecordedAsOpenAI`, `KeyProviderTurnStaysPlain` | `ordinary_openai_key_never_uses_subscription_signing_or_account` covers distinct credentials, no subscription traffic and one correctly attributed row. |
| `CodexExpired401RefreshesLogin`, `CodexOther401DoesntRefresh`, `CodexAccessOnlyNeverRefreshed`, `CodexAccessOnlyRunOutLapses` | `expired_generation_renews_for_a_later_turn_without_resending`, `unrelated_unauthorized_does_not_renew_or_mark_sign_in_rejected`, `explicit_expiry_lapses_only_the_access_token_without_oauth`. Refresh affects a later generation. B1 owns access-only imports, discovery and switching. |
| `CodexUsageRenewsTokenCalledExpired`, `CodexUsageExpiredOnce`, `CodexUsageOther401NotRenewed`, `CodexUsageRevokedRefreshedFirst`, `CodexUsageRevokedAfterRefreshSignedOut`, `CodexUsageOtherFailuresMarkNobody` | `capped_seat_usage_get_recovers_once_and_changes_the_next_route`, `revoked_usage_rechecks_once_and_excludes_the_rejected_credential`, `unrelated_usage_errors_keep_the_account_usable_without_oauth`. A rejected quota GET can recover and re-read once. The test for two revoked replies checks that generation uses the second seat. |
| `AllowancesCountFromTheReading`, `NoteCodexLimitsHoldsTheCap`, `CodexReplyHoldsTheCap`, `CodexLimitsHeard` | The cap loopbacks cover an initial 91% GET and a 76% GET followed by an 80% SSE event. Server quota tests cover directory and credential replacement, late samples and reset ordering. Existing socket tests cover header and event precedence and forwarding. F1 owns history, normalization across providers and scheduled polling. B3 owns credits, auto reset and proactive warmup. |
| `CodexModelListSharedWhenSlow`, `CodexModelListStaleAnsweredAtOnce`, `CodexModelListBackendAlwaysSlow`, `CodexModelListRefusedSignInPassed`, `CodexModelListBackendSlow`, `CodexModelListBuildsProvidersOnce`, `CodexModelListRevokedSignIn` | `codex::model_cache::tests` and `run::codex_list::direct_models_reuses_only_the_same_authorized_wire_list` cover one in-flight fetch per key, independent cancellation, stale fallback, valid empty, denial, key/query/header isolation, reload and bounded retention. Only the authorized direct wire reply is cached. Rebuild visible rows from the current frame for each request. |
| `CodexCatalogForAGatewayKey`, `CodexCatalogFitsCodexsLimit`, `CodexCatalogKeepsTheKeysUsedModelsFirst`, `CodexModelListKeepsOwnModelsInTheAppsHundred` | `assembly::codex_catalog` checks separate gateway authentication, first-100 promotion from the current key's Codex history, and the 1 MiB envelope, including the filtered count and a late small row after an oversized row. Existing `models::first_hundred` covers own model promotion. |
| `CodexModelsOfTheAccount`, `CodexPoolModels`, `CodexModelListNotNarrowedWhileOff`, `CodexReviewPassesAnAccountsModelList` | `model_instructions_follow_the_checked_seat_and_empty_replaces_stale` covers seat templates, credential replacement and empty lists. The existing `models::picks_and_order` and `run::account::restricted_account_stays_invisible` cover visible models. The explicit directory-plus-plugin projection is an integration check with E2. CLI version probing and watching anonymous CLI cache files remain outside this path. |
| `CodexImageSizeAsCodex`, `CodexScreenshotSizedAsCodex`, `CodexImagesSizedInEveryPlace`, `CodexImagesThatFitGoAsTheyCame`, `CodexImagesOnlyForChatGPT` | `codex::images::tests` covers resize dimensions for each detail tier, scoped placement, pass-through data, PNG, first-frame GIF and JPEG quality 85. The fit call is inside ChatGPT signing and precedes the existing zstd preparation. |
| `CodexAHeaderAloneCantHoldPastTheBudget`, `CodexFourHeadersInOneRequestCantHoldTheHeap`, `CodexAHeaderBehindExifIsCounted`, `CodexFittingHoldsTheBudget`, `CodexFittingLeavesATurnThatFitsAsItWas`, `CodexFittedImagesPastTheBudget` | Tiny synthetic image headers and paused semaphore tests cover dimension/depth reservation, the 320 MiB single-image and 512 MiB aggregate limits, and cancellation. The Rust guard tests avoid allocating attacker-declared dimensions. |
| `CodexScreenshotsAreNotFittedAgainEachTurn`, `CodexFittedImagesLetGoWhenIdle`, `CodexRealScreenshotsFitBytesTheyHold`, `ComputerUseTurnTiming`, `CopilotLongTurnTiming` | The decoded size guard and bounded result cache have unit coverage for image fitting; screenshot corpus, idle eviction and latency comparisons remain unmeasured. |
| `CodexStreamCutToldTheClient`, `CanceledRouteUsageKeepsAttemptedModel` | `disconnect_after_output_never_replays_and_reopens_one_ledger_attempt` checks a downstream disconnect after a streamed delta and exactly one persisted 499. Existing `codex_socket::wire` covers upstream cuts and continuations. |

The model template fetch stays within the checked seat and uses the bundled
generic prompt as an offline fallback. The legacy prompt and CLI model files
carry no verifiable seat ownership. The direct backend GET cache is separate
from seat templates. It uses an in-memory digest over caller, credentials,
seat, raw query, forwarded headers, destination and pinned network. It keeps
up to 32 entries and 32 MiB of response data with four in-flight fetches. A
successful empty list replaces stale data, a denial clears it, and a transient
failure may retain the last list within the same authorized scope.

### B2 review regressions

| Review | Loopback or codec assertions |
| --- | --- |
| R1, quota and routing | Proactive renewal and 401 recovery both apply the returned 91% reading before the first generation POST. A 10% cap on the other seat still applies, including when its next GET fails and its last reading is valid. Paused GETs and refreshes exercise proxy changes and replacement workspaces under a reused account ID. The projected pool keeps the admitted membership and order and checks credential and provider scope before carrying forward a sample. |
| R2, screenshots | `resizes_full_size_png_and_baseline_jpeg_with_the_scratch_budget` encodes two 2560×1440 fixtures, decodes and fits both through `Images::fit`, and checks their formats and 2048×1152 output. Both passed with the original limits. The locked `image` 0.25.10 `ImageReader::decode()` reserves output bytes against `Limits::max_alloc`. B2 uses `into_decoder()` and reserves the output separately in `Work::budget`. |
| R3, revoked turn credentials | A generation 401 followed by permanent OAuth refusal retires the saved seat. The second turn reaches the alternate seat with one ledger attempt. A temporary OAuth failure permits a later refresh. An OAuth 502 with `refresh_token_expired` preserves the current credential. |
| R4, visible catalogs | Both catalog URLs supply the bundled instructions for an API-key-only gateway. The seat-template test warms the private cache and checks that both catalogs emit only the generic prompt. The directory suite retains the 1 MiB size limit, the omitted-row count, and the later small row. |
| R5, local home rejection | Permanent OAuth refusal and a second rejected usage GET publish the local rejection immediately. The following turn reaches the alternate seat with one attempt. A delayed OAuth refusal after replacement leaves the new credential usable. Separate quota loopbacks replace either the access token or the refresh token while the second GET is pending. Each checks that the home stays unmarked and a pinned turn still uses that seat with one ledger attempt. |

### Slow quota recovery

A turn waits up to four seconds for initial quota reads. The listener owns up
to four background reads. Each has a 20-second network budget that includes
renewal and one recheck. During proactive renewal or recovery from a 401, the
cache reserves the renewable credentials for that account and workspace until
publication finishes. A manual access-only replacement has a separate reader.
When renewals overlap, the cache chooses one reader for each exact credential
under the same lock. A pending renewal remembers which credentials the other
readers checked, even if a reader finishes before that renewal returns. Once
the quota GET begins it reserves only the credential under test. The gateway
records a second rejection even if the requesting turn has already finished.
Shutdown stops new reads and waits for existing reads before stopping the
sign-in workers.

`slow_quota_renewal_survives_routing_and_finishes_before_shutdown` pauses OAuth
past the routing wait and holds the second GET until shutdown starts. Both
ledger rows belong to the alternate seat with one attempt each. Shutdown must
return with the rejected home disabled and its rejection marker on disk.
`a_slow_first_read_after_proactive_renewal_keeps_the_seat_out_of_routing`
checks the same routing rule while the first GET is pending after proactive
renewal. These slow cases use the production clock. Five on-time cases pause
the Tokio clock while exercising real loopback I/O under a wall-clock watchdog.
`quota_recheck_keeps_one_get_when_another_seat_changes` changes another
login mid-read. The cache tests check coalescing by account and credential,
publication before checkout returns, three overlapping renewals, manual
replacement and shutdown with two active reads. The four on-time cap tests
check the 91% sample immediately after the first response, before shutdown
waits for outstanding reads.

## Account adapter regressions and integration

| Review | Test and contract |
| --- | --- |
| 1 | `seals::checkpoints`, `latest_known_writer` cover missing writers, newer unknown seals, conflicting writers and older triggers. The lookup stops at the first known writer in reverse order. |
| 2, 5 | `seals::message_only_changes_the_sealed_part`, `message_before_checkpoint_and_trigger`, `readable_task_reports_route_constraint` and `different_message_and_checkpoint_readers` cover `readable` and `withoutSealedMessages`. Before pins, pass all permitted lanes (ready, held, capped and unlisted) to `Requirements::prepare(body, routes, answers, lookup)`. Use `readable` to decide whether to extend affinity evidence from scoped usage. Pass the final answers to both `prepare` and the returned requirements' `eligible`. Use the returned body. A reader keeps the original bytes even when checkpoint or carrier constraints prevent dispatch. Only when no reader exists may ordinary MESSAGE parts be replaced. |
| Duplicate fields | `seals::duplicate_message_fields_are_rejected`, `message_substitution_is_atomic` cover duplicate keys, escapes, aliases and mixed tasks. Substitution rejects repeated `input` or agent `content` instead of collapsing them as Go did. That avoids copying a hidden seal and preserves unrelated bytes on every successful edit. |
| 3 | `replacing_login_drops_only_account_state` checks same-login passthrough and re-signing. Deliberately stricter than `codexUpstreamOn`, re-signing drops login-bound credentials, attestation and turn state using the shared Codex header policy. |
| 4 | `compact::last_checkpoint_across_both_sources` checks the last native checkpoint across item and completion events. Summary output keeps the legacy `compactReply` preference for done items. |
| 6, 9 | `models::denial_keeps_only_content_type`, `vendor_compaction_threshold` check denial headers and vendor metadata. Pass `Window::Configured` for an explicit global threshold and `Window::Default` otherwise. A model override wins. |
| 7, 8 | `compact::plain_error_body`, `short_plain_reply_falls_back_locally`, `empty_error_shapes`, `whole_unfinished_is_not_a_cut_stream` cover API error text and distinguish a missing summary from a truncated stream. Redaction takes priority over suffix matching. Long or markup-like 502 text can lose the truncation marker and skip local fallback. |
| 10, 11 | `relay_rejects_ambiguous_paths` and `google::vertex_paths` check encoded separators, control characters and address errors. The relay deliberately rejects ambiguous paths before signing. `relay_preserves_wire_paths`, `relay_rejects_rewritten_paths` and `routing::rewritten_paths_cannot_relay` check that dispatch and forwarding reject paths changed by URL parsing, including dot segments and trailing spaces. Escapes in query values remain valid. |
| 12 | `compact::native_limit` checks `collect(response, mode)` at the cap and one byte over. Native and own compact replies allow 64 MiB, summaries 32 MiB. The adapter rejects oversize replies before delivery, unlike the old native observer which stopped recording and kept forwarding. |

The visible catalog builder owns duplicate labels (`provider.codexApart`). It
needs all listed rows to choose the provider or full ID for `Apart`. T4-1 owns
rendering that suffix in the Codex picker only (`shownName`), the DeepSeek
`multi_agent_version` default of `v2` when unset, and `agentsEffort` for Ultra
models whose own entry supplies a supported effort. None of these client
features is applied by the single-row adapter.

## Legacy tests

The paths below omit the gateway directory and the suffix `_test.go`. Names
omit the prefix `Test`. A Rust test names the corresponding local assertion,
not an end-to-end run. Unless a different suite is named it lives in
`codex_backend`. `routing::paths` checks GET upgrades, 426, ordinary methods,
search, compact and the exact path boundary. `declare_only_native_post` checks
search declaration isolation, including lite requests. `compact::oldest_eviction_only_for_insert`
checks the bounded error history. Model list fetches drop conditional validators
(`backend_list_always_requests_full_metadata`). The gateway takes the current
snapshot, including resolved tiers, per-key usage order and picks, as input.

### Account integration review

`run::account::review` exercises the following paths with loopback listeners.
Restricted requests use keys issued to the listener guard.

| Finding | Assertions |
| --- | --- |
| 2 | `socket_seat_follows_local_login_only` forwards the seat only with the client's login. `codex_socket` `lifecycle::identity` separates idle sockets by `chatgpt-account-id`. |
| 3 | `unlisted_checkpoint_writer_only` and `unlisted_pool_writer_only` move just the writer out of the skipped rows. `listed_pool_reader_first` and `deferred_reader_still_has_priority` keep ready, capped and held readers ahead of that last resort. |
| 4 | `legacy_compact_never_uses_fallback` keeps the requested provider. `legacy_compact_ids` checks the item prefix, allowed characters and call ID length after re-signing. |
| 5 | `restricted_key_lists_match` checks the same API key and model grants on both lists. `expired_login_hidden` and `original_login_name_visible` cover login expiry and upstream names. |
| 6 | `metadata_parent`, `header_parent` and `ruled_parent` find a lead by parent thread in the caller's scope, including groups with opening rules. |
| 7 | `proxy_on_all_relays` checks the Codex provider proxy on direct turns, model fetches and other requests. The host has no per-login proxy field or dynamic system proxy refresh yet. |
| 13 | `native_disabled_and_hidden` filters disabled slugs on live and cached lists. A hidden internal model survives picker narrowing. Explicit disablement still applies. |
| 14 | `tagged_relay` checks that `X-Models-Etag` carries the same catalog suffix as the list ETag. |

### HTTP logins, parent lookup and discovery

- `account::http` checks Claude revocation and organization disablement, Copilot's first 402 rest, WorkBuddy 11140, Grok 402, Google restrictions and Codex thread updates through configured HTTP endpoints. `ordinary_key_keeps_credit_failure` verifies the same response on an API key. Endpoint rewrites and continuation still use the URL and wire protocol.
- `account::review::{bare_parent,alias_parent,affinity_parent_stays_on_one_key_and_group}` exercise canonical routes. `logged_parent_from_header` and `logged_parent_metadata_precedes_header` check the history fallback with a distinct key and group. Evidence implementations match the caller key, `Session::seal_scope()` and `Session::seal_parent_id()` together.
- `account::review::{list_planless_fallback,list_unlisted_fallback}` check actual sends, model lookup, OpenAI, Gemini and Codex lists. `restricted_key_lists_match` still denies explicit exclusions. `list_missing_login_directory` covers a stale signed-in snapshot with and without a model grant.

### Runner and listener assertions

The `run` test target uses loopback upstreams, injected sign-ins, a real listener
and an isolated SQLite ledger. `account::backend` uses the listener guard, a
file-backed key store in a sandbox and the shared body reader. The host injects
only fake logins. HTTP fallbacks and upgrades use the request's pinned policy.
The listener owns one socket pool, including across settings reloads.

| Legacy behavior | Integrated assertion |
| --- | --- |
| Account selection, quota, revoked sign-in and admission | `account::{signed_success,quota_uses_next_login,revoked_never_sends}` check all five credential paths, the signed request, completion, token totals and released reservations. `failed_refresh_does_not_use_stale_token` covers timeout and transport failures. `backend::google_denial_retains_json_detail` checks the original 400 detail and a single send. |
| Account holds and sealed items | `restricted_account_stays_invisible`, `readers_before_pin` and `message_replacement_cannot_open_task` enforce eligibility before pinning and inspect the actual outgoing history. |
| Own model and pass-through | `backend::relay_and_scoped_denials` checks API routing, unknown paths, private headers, local denials and absence of network traffic after refusal. `backend::scoped_pool_keeps_model_and_resigns_compact` checks a restricted pool, signing and query preservation. |
| Subscription models | `own::listed::named_clients_keep_signed_in_subscriptions_beside_an_unlisting_group` uses `Snapshot::build_with_accounts` with signed-in provider IDs. Named clients keep subscription models hidden only by a group. The anonymous list, signed-out providers and explicitly hidden providers stay filtered. The Codex backend reads the same ordered group snapshot before applying caller restrictions. |
| Wire effort | `signed_turn_tracks_the_wire_level_and_respects_message_budgets` checks explicit off, fixed effort, caller cache keys and both sides of the Messages budget limit. `fixed_responses_updates_the_last_in_thread_pick` preserves earlier updates for OpenAI. `fixed_responses_folds_thread_picks_for_other_vendors` checks their removal for a third-party upstream. |
| Catalog and upgrade | `backend::merged_and_restricted_lists` checks scoped cache and upstream results. `backend::socket_routes_the_same_turn` checks the 426 boundary and the signed turn through the existing socket. `backend::upgrade_policy_cannot_fall_through_to_http` verifies that denial by the pinned outbound policy ends the turn without an HTTP request. |
| Guard and shutdown | `guard_precedes_shared_reader_and_never_forwards_gateway_keys` checks access before decoding, the decoded size limit, unsupported media, zstd and credential removal. `socket_routes_the_same_turn` checks a rejected key, a scoped upgrade and revocation on the next turn of the same connection. `socket_replays_only_the_clients_own_login` checks that a local client's own bearer reaches the API endpoint without refreshing a managed account. `shutdown_stops_the_listener_pool_before_forwarding` shuts the host pool before an account request. |
| Reissue and failover | `account::retry` checks fresh credentials for corrected requests, revocation before resend, an effort refusal scoped to one account and level (including a 429 with Retry-After), the only remaining account, regional failover and a short same-account wait. `account_levels_preserve_the_only_authorized_lane` reads the host's per-login model levels, and `no_matching_plan_returns_the_asked_level_and_available_choices` checks the final 400. `direct_login_replays_without_borrowing_a_host_account` keeps the client's own sign-in. `translated_account_replays_unforced_tools` verifies the learned correction on the next request. `fixed_api_never_probes_another_protocol` complements `passing::refused_channel_uses_the_other_api_without_switching_account` for configurable endpoints. |
| Vertex | `vertex_rebuilds_after_invalid_call_signature` retains the text signature, replaces rejected call signatures with the skip marker and re-signs. `account::vertex_native` checks raw IDs, explicit and stored signatures, level overrides and retry, whole JSON usage, finish reasons, and the vendor model before identity masking. `translated_vertex_claude_continues_with_new_login` checks the assistant prefill, new bearer and released reservations. Responses and Gemini cannot continue visible text. |
| Codex network failures | `account::last::{proxy_does_not_rest_codex,offline_does_not_rest_codex}` first fail a WebSocket upgrade through a loopback proxy. The final HTTP send reports a proxy failure or a failed connection without an interface. Both tests check the trace, the absence of an account cooldown and completion on the next seat. |
| Vertex Claude headers | `account::last::{native_betas,translated_betas}` check `askedBetas`, `betas` and `fitUserBetas` across the original request, the corrected retry and a later turn. `vertex_client_identity_is_scoped` covers SDK and internal user agents. The Messages allowlist also excludes credential-like header names under recognized client prefixes. |
| Vertex Gemini signatures | `account::last::empty_call_signature_is_restored` patches null and empty signatures without rewriting arguments. `unforce_keeps_rejected_signature_out` checks all three sends when the second refusal requires removing forced tool choice. |
| Compaction and delivery | `backend::sealed_only_after_whole_delivery` checks failover after an incomplete event and the final writer. `discarded_body_has_no_writer` drops a response after the first chunk. `summary_and_plain_retry` checks prompt replacement and plain retry. `own_checkpoint_and_relay` checks local history expansion and native compaction. |

- W marks a legacy integration case. The table above identifies the assertions
  covered by this batch. Search execution belongs to T4-5, host persistence and
  sign-in state to T2. The loopback fixtures do not exercise real logins.
- P means deferred to catalog/provider integration. Discovery, launches and
  per-provider flags are inputs here. The Google protocol cases are also
  indexed by `code-assist-coverage.md`. Socket cases retain their own index.
- T2 owns sign-in state and spending policy. T4-1 owns client-only behavior.

| Go file | Cases | Rust assertion or remaining owner |
| --- | --- | --- |
| `antigravity_models` | `AntigravityCatalog`, `AntigravityLevels`, `AntigravityModelStartsOnALevel`, `AntigravityCatalogFitsTheApp`, `AntigravityStartModelKeepsItsLevels` | P |
| `antigravity_models` | `AntigravityStartInWSLKeepsItsLevels`, `AntigravityUnleveledAreTheModelsListedOnce`, `AntigravityLevelsReachEveryProtocol`, `AntigravityUsedModelsHaveEffortMenus` | P |
| `antigravity_rest` | `AntigravityTurnedAwayRestsNobody`, `AntigravityTurnedAwayIsForeseen`, `AntigravityQuotaStillRests`, `AntigravityTurnedAwayIsOnlyTheRefusal`, `AntigravityTurnedAwayStillLandsInTheLedger` | W (outage and candidate order) |
| `antigravity_rest` | `AntigravityTurnedAwayLeavesItsMatesForLast`, `AntigravityTurnedAwaySaidInsideTheReply`, `AntigravityTurnedAwayLastIsNoQuota`, `AntigravityTurnedAwayInsideTheReplyLast`, `AntigravityTurnedAwayThenAQuota` | W (outage and candidate order) |
| `antigravity_rest` | `AntigravityQuotaOnAClaudeCodeTurnStaysQuota`, `AntigravityTurnedAwayHintIsTheRoutingPages`, `AntigravityQuotaRestsUntilItsReset` | W (outage and candidate order) |
| `codeassist` | `BuildCodeAssistForGemini`, `BuildCodeAssistForAntigravity`, `CodeAssistAntigravityLevels`, `CodeAssistReasoningOffAtLow` | google::google_requests + code-assist-coverage.md |
| `codeassist` | `CodeAssistDecoder`, `CodeAssistTextCalls`, `CodeAssistToolImagesAfterEveryResponse` | google::reply_adapter + code-assist-coverage.md |
| `codex_accounts` | `CodexOwnModelMovesToNextAccount`, `CodexSwitchedAccountRestsAsItself`, `CodexReviewPassesAnAccountsModelList` | W |
| `codex_accounts` | `CodexOwnModelOneAccountRelayed` | native_and_api |
| `codex_accounts` | `CodexPausedOwnAccountPassedOver`, `GatewayKeyAccountsHoldCodexCompact`, `GatewayKeyCompactOnCodexAPIKey` | routing::route_native + W (actual plan) |
| `codex_accounts` | `CodexPausedOwnAccountNotCompactedOn` | routing::rescue_and_spares |
| `codex_accounts` | `GatewayKeyAccountsHoldCodexOwnModel`, `GatewayKeyModelsHoldCodexOwnModel`, `CodexOwnModelRelayedForAFreeKey` | routing::route_native |
| `codex_accounts` | `ResetsIn` | T2 (credit resets) |
| `codex_accounts` | `CodexPoolForwardsCodexHeaders`, `CodexPoolSaysTheClientsVersion`, `CodexPoolKeepsUltrafast` | account_headers_and_body |
| `codex_accounts` | `CallKind` | session::metadata_and_parent_precedence |
| `codex_agents_v1` | `CodexModelsAgentsV1` | T4-1 (client extras) |
| `codex_app_list` | `CodexModelListKeepsUsedModelsInTheAppsHundred`, `CodexCatalogKeepsTheKeysUsedModelsFirst`, `CodexModelListKeepsOwnModelsInTheAppsHundred` | models::first_hundred |
| `codex_app_out` | `CodexUsedUpReplyAsksAtOnce`, `CodexUsedUpRelayedAsksAtOnce`, `CodexRelayedWindowsHeard` | W |
| `codex_app_out` | `CodexHeldSignInServedWithoutRestart` | routing::route_native |
| `codex_auto_review` | `CodexModelsAutoReview` | T4-1 (client extras) |
| `codex_autoreset` | `CodexAutoResetOneAccount`, `CodexAutoResetAfterEveryAccount`, `CodexAutoResetNot` | T2 (login and credit policy) |
| `codex_autoreset_held` | `CodexAutoResetAccountWithNoResetHeld`, `CodexHeldAccountSpendsItsResetFirst` | T2 (login and credit policy) |
| `codex_backend` | `CodexOwnModelPassesThrough`, `CodexOwnModelCompactionPassesThrough` | native_and_api |
| `codex_backend` | `CodexOwnModelRecordedAsCodexAccount`, `CodexAPIKeyRecordedAsOpenAI`, `CodexKeyRefusedCarriesItsRoute`, `CodexEmptyFailureCarriesItsRoute`, `CodexCompactEmptyFailureRecordsNoRoute` | W |
| `codex_backend` | `CodexServedNamesTheAccountThatSigned`, `CodexOwnRelayAnswersNoLead`, `CodexOwnModelTraced`, `CodexOwnModelRefusalPassesThrough`, `CodexOwnModelKeyRefused` | W |
| `codex_backend` | `CodexOwnModelKindAccounting`, `CodexOwnModelLogsEffort`, `RenamedProviderAnsweredItsLead`, `CodexOwnSignInTellsWhereItsTimeWent`, `CodexOwnSignInKeepsItsMaskingTime` | W |
| `side_call_kind` | `CallKindThreadSource` | session::metadata_and_parent_precedence |
| `side_call_kind` | `WebSearchCallSaysWhose` | W (search attribution) |
| `provider/codex_models` | `CodexVersionSeen`, `CodexVersionPublished` | account_headers_and_body + T2 (version discovery) |
| `provider/codex_zstd` | `CodexCompressed`, `CodexCompressedLargeImageTurn` | `native_and_api` and `account_headers_and_body` cover compression. `resizes_full_size_png_and_baseline_jpeg_with_the_scratch_budget` covers image sizing. The combined large-image zstd request still needs a Codex subscription test. |
| `provider/codex_http1` | `CodexBackendOwnRequestsOverHTTP1` | W (host transport) |
| `provider/agy_unified_signin` | `AgyUnifiedOnlyAccountSignsRequests` | google::google_requests + T2 (login) |
| `provider/google` | `GeminiModelsAsTheCLIOffersThem` | google::google_requests + P (wire aliases) |
| `provider/vertex` | `VertexAddress`, `VertexSignOnlyAtItsAddress`, `VertexClaudeRequest` | google::vertex_paths + provider_vertex::claude_count_keeps_model_and_messages_move_it_to_the_path |
| `codexcat/fit` | `FitKeepsUsedModelsWhereTheCodexAppReads`, `FitLeavesAShortListsOrder`, `CatalogUsedFits`, `FitOwnKeepsCodexsOwnInTheAppsHundred`, `CatalogUsedKeepsChatGPTOwn` | models::first_hundred + models::picks_and_order |
| `codexcat/fit` | `UsedTagIsTheSet` | models::denial_cache_and_tag + models::escaped_tag |
| `codexcat/tag` | `EntriesCarryContextWindow`, `ETagTag` | models::metadata + models::denial_cache_and_tag |
| `codexcat/codexcat_v1` | `CodexAgentsV1Entries` | T4-1 (agent version) |
| `codex_backend` | `CodexOwnModelOmitsNonemptyReasoning`, `CodexOwnModelAfterAnotherVendor`, `CodexMagpieModelKeepsReasoningInput`, `CodexOwnModelKeepsReasoningWithNullContent` | 3c-1 (codex-coverage.md) |
| `codex_backend` | `CodexMagpieModelServed` | routing::route_native + W (actual plan) |
| `codex_backend` | `CodexReadsCompressedBody` | 7-2 (incoming body) |
| `codex_backend` | `CodexCompactsMagpieModel` | compact::whole_and_stream + compact::decisions |
| `codex_backend` | `CodexModelList`, `CodexModelListNarrowedByPicks`, `CodexModelListPicksKeepHidden`, `CodexModelListHidesOnAgentsPage`, `CodexModelListKeepsOwnForGroups` | models::picks_and_order |
| `codex_backend` | `CodexModelListNotNarrowedWhileOff`, `CodexModelListOwnOnlyForFailover` | models::picks_and_order |
| `codex_backend` | `CodexModelsEtagTagged` | models::denial_cache_and_tag |
| `codex_backend` | `CodexModelsNameGroups` | models::metadata |
| `codex_backend` | `CodexNamespacedRouting`, `CodexNativeModelStaysNative`, `CodexThirdPartyCompactEndpointRejected` | routing::route_native |
| `codex_backend` | `CodexBackendKeepsNativeSession` | session::metadata_and_parent_precedence |
| `codex_byte_cap` | `CodexByteCapInStreamCompacts`, `CodexByteCapBeforeStreamCompacts`, `ByteCapBeforeStreamStaysStatusForOthers` | W (summary routing and delivery) |
| `codex_catalog` | `CodexCatalogForAGatewayKey`, `CodexCatalogFitsCodexsLimit` | models::first_hundred + W (caller selection) |
| `codex_client_headers` | `FromCodex`, `CodexHeadersReachKeyedRelay` | account_headers_and_body + W (client detection) |
| `codex_compact_404` | `CodexCompact404AsksAgainAsText`, `CodexCompact404CompactsLocally`, `CodexCompactOtherFailuresStay`, `CodexCompactUpstreamFailed400AsksAgainAsText`, `CodexCompactUpstreamFailed400CompactsLocally` | compact::decisions |
| `codex_compact_404` | `CodexCompactUpstreamFailedAccountStays` | compact::decisions |
| `codex_compact_developer` | `CodexCompactDeveloperAsSystemOnAVendorRelay`, `VendorRelayTurnKeepsItsDeveloperMessage` | W (summary routing and delivery) |
| `codex_compact_input_kind` | `CodexCompactUnsupportedInputItemAsksAgainAsText`, `CodexCompactUnsupportedInputItemCompactsLocally`, `CodexCompactUnsupportedInputWordsOnAnAccountFailureStay` | compact::decisions |
| `codex_compact_lite` | `CodexLiteCompactionOffersNoTools` | 3c-1 (codex-coverage.md) |
| `codex_compact_lite` | `CompactNoSummarySaysWhatCame` | W (summary routing and delivery) |
| `codex_compact_relay` | `CodexCompactsThroughCodexRelay` | W (summary routing and delivery) |
| `codex_compact_said` | `CodexOwnCompactFailureIsSaid`, `CodexOwnCompactErrorAsSaid`, `CodexCompactFailureSaysCompaction` | W (summary routing and delivery) |
| `codex_compact_said` | `CodexCompactNoEndpointCompactsLocally` | compact::whole_and_stream + compact::decisions |
| `codex_compact_too_large` | `CodexCompactTooLargeAsksSmaller`, `CodexCompactTooLargeCompactsLocally`, `CodexCompactOtherRefusalStays` | compact::decisions |
| `codex_compact_too_large` | `DeepSeekByteCapTurn` | W (request size before delivery) |
| `codex_compact_toolcall` | `CodexCompactToolCallAsksAgainAsText`, `CodexCompactToolCallEveryTimeCompactsLocally` | compact::decisions |
| `codex_compact_v1` | `CodexCompactionTriggerOnV1` | compact::local_turn_and_hold |
| `codex_compact_whole` | `CodexCompactCutSummaryFailsOver` | compact::stage_loopback_and_cut + W (retry) |
| `codex_compact_whole` | `CodexCompactCutSummaryIsNoSummary`, `CodexCompactCutAloneCompactsLocally`, `CodexCompactCutShapesCompactLocally` | compact::whole_and_stream + compact::decisions |
| `codex_compact_whole` | `CodexCompactKeepsFailingIsHeld` | compact::local_turn_and_hold |
| `codex_compact_xai` | `CodexCompactsThroughXAI` | W (summary routing and delivery) |
| `codex_compaction_meta` | `LocalCompactionSaysLocal`, `NativeCompactionKeepsItsMetadata`, `LocalCompactionTurn` | compact::local_turn_and_hold |
| `codex_credits` | `CodexNoCreditsMovesOn`, `CodexNoCreditsEveryAccount`, `CodexNoCreditsSpendsAReset`, `CodexNoCreditsResetAfterTheLastRefusal`, `CodexCreditsAskedAgainAtTheEdge` | T2 (login and credit policy) |
| `codex_credits` | `CodexCreditsNoLongRest`, `CodexCreditsFirstOfTheSpent` | T2 (login and credit policy) |
| `codex_credits_last` | `CodexCreditsLastAfterTheOthers`, `CodexCreditsLastAfterTheFallback`, `CodexCreditsLastNotKept` | T2 (login and credit policy) |
| `codex_dropped` | `CodexResetBigBodyAskedAgain`, `CodexResetBigBodyStays503`, `CodexResetBigBodyRelayed`, `CodexEdgeResetSmallBodyStays503`, `CodexUnbufferedAskedAgain` | W |
| `codex_dropped` | `CodexUnbufferedTold503`, `CodexUnbufferedRelayed`, `CodexOther507Stays` | W |
| `codex_empty_error` | `CodexOwnModelEmptyError`, `CodexOwnModelErrorBodyKept`, `CodexMagpieModelEmptyError` | W |
| `codex_fast_tiers` | `CodexFastOfferedWhereAMemberHasIt` | P |
| `codex_follow` | `CodexSubagentKeepsTheModelItWasNamed`, `CodexMemoriesFollowTheSession`, `CodexSideCallsKeepTheConfigsModel`, `CodexSideCallsStayOnChatGPT`, `CodexAppSideTurnsFollowTheSession` | T4-1 (client extras) |
| `codex_follow` | `CodexTitleBeforeTheFirstTurnFollowsTheSwitch`, `CodexPredictionFollowsTheThreadItForks`, `CodexTitleOfAKnownThreadDoesNotWait`, `CodexAppSideTurnsStayWithAnOwnModelSession`, `CodexMemoriesBeforeAnyTurnFollowTheConfig` | T4-1 (client extras) |
| `codex_follow` | `CodexSideCallsBeforeTheFirstTurnFollowTheSwitch`, `CodexMemoryOfASwitchedConversationFollowsTheSwitch`, `CodexMemoryStandInFollowsTheSwitch` | T4-1 (client extras) |
| `codex_leaving_model` | `CodexLeavingModelCompactsLocally` | T4-1 (client extras) |
| `codex_listed_entry` | `CodexListedEntry`, `CodexListedEntryInPlainList` | models::metadata |
| `codex_memory` | `CodexMemoryCallsGoWhereItsTurnsGo` | T4-1 (client extras) |
| `codex_model_order` | `CodexModelListInUsersOrder` | models::picks_and_order |
| `codex_models_shared` | `CodexModelListSharedWhenSlow`, `CodexModelListStaleAnsweredAtOnce`, `CodexModelListBackendAlwaysSlow` | W (shared fetch, stale cache and timeout) |
| `codex_models_shared` | `CodexModelListRefusedSignInPassed` | models::denial_cache_and_tag |
| `codex_models_wait` | `CodexModelListBackendSlow`, `CodexModelListBuildsProvidersOnce` | W (shared fetch, stale cache and timeout) |
| `codex_native_context` | `CodexNativeModelsTakeSetWindows`, `CodexCatalogOwnEntryTakesResolvedWindow` | models::picks_and_order + models::metadata |
| `codex_native_pool` | `CodexNativeCompactionPoolFailover`, `CodexNativeCompactionPoolStaysWithCodexAccounts` | seals::checkpoints + W (pool retry) |
| `codex_native_window` | `CodexNativeTurnTakesCodexWindow` | W (window on recorded turn) |
| `codex_one_account_overload` | `CodexOneAccountOverloadAskedAgain`, `CodexOneAccountStreamOverloadAskedAgain`, `CodexOneAccountOverloadBounded`, `CodexOneAccountOverloadFallsBack`, `CodexOneAccountRefusalNotAskedAgain` | W |
| `codex_one_account_overload` | `CodexOneAccountOverloadKeptAlive` | W |
| `codex_own_eof` | `CodexOwnSignInAskedAgainAfterEOF`, `CodexOwnSignInEOFTold` | W |
| `codex_own_v1` | `CodexOwnModelOnMagpieThreadGoesOnSignIn`, `CodexOwnModelOnMagpieThreadStaysHere`, `CodexOwnModelOnMagpieThreadSaysWhy` | routing::rescue_and_spares + W (sign-in) |
| `codex_pool_models` | `CodexProviderListsEveryAccountsModels` | P |
| `codex_predictions` | `CodexPredictionsSetting`, `NoPrediction`, `CodexPredictionOnMagpie`, `PredictionJSON` | T4-1 (client extras) |
| `codex_quota_group` | `CodexSpentMovesToNextGroupMember`, `CodexSpentMovesToGrokWithSealedReasoning`, `CodexSpentGrokBusyIsAskedAgain`, `CodexSpentGrokFailingIsTold` | W |
| `codex_refresh_401` | `CodexExpired401RefreshesLogin`, `CodexOther401DoesntRefresh` | T2 (login and credit policy) |
| `codex_relay` | `CodexRelayPassesOwnTurnOn` | native_and_api |
| `codex_relay` | `CodexRelayRefusesWhatNeedsMagpie` | routing::rescue_and_spares |
| `codex_relay` | `CodexRelayOnlyThisComputer`, `CodexRelayIsNotMagpie` | W (listener boundary) |
| `codex_reset_before_credits` | `CodexResetBeforeCredits` | T2 (login and credit policy) |
| `codex_resume` | `CodexResumedSubagentKeepsItsSpawnModel`, `CodexResumedSubagentHeldToTheModelSet`, `CodexSubagentThreadOf` | T4-1 (client extras) |
| `codex_revoked_list` | `CodexModelListRevokedSignIn` | models::denial_cache_and_tag |
| `codex_revoked_list` | `CodexDesktopCatalogRevokedSignIn` | T4-1 (desktop catalog) |
| `codex_search` | `CodexWebRunSearchesOnChatGPTAccount`, `CodexWebRunChatGPTFailsSearchedByMagpie`, `CodexWebRunOnOtherModelSearchedByMagpie` | declare_only_native_post + T4-5 (search handler) |
| `codex_side` | `CodexSideTurnsOnThePickedModel`, `CodexSummaryOnMagpieProvider`, `SummaryJSON` | T4-1 (client extras) |
| `codex_side_effort` | `CodexSideCallAskedAtAnEffortTheModelTakes`, `EffortRequiredRefusalAskedAgainAtLow`, `OtherBadRequestNotAskedAgainAtLow`, `EffortRequiredWords` | T4-1 (client extras) |
| `codex_spawn_models` | `SpawnAgentNamesEveryModel`, `SpawnAgentNamesEveryModelAfterToolSearch`, `SpawnAgentModelsLeavesTheRestAsSent` | T4-1 (client extras) |
| `codex_stream_cut` | `CodexStreamCutToldTheClient`, `CodexStreamCutMidLineFailureParses` | W |
| `codex_subagent` | `CodexSubagentPutOnTheModelSet`, `CodexSubagentOnAnotherProviderPutOnTheModelSet`, `CodexSubagentModelLeavesOtherRequests`, `CodexSubagentModelNotServedKeepsTheAsked`, `CodexSubagentModelHeldKeyKeepsTheAsked` | T4-1 (client extras) |
| `codex_titles` | `CodexTitlesSetting`, `CodexTitleOnMagpieProvider`, `TitleJSON`, `TitleJSONFillsTheSchema`, `CodexDescriptionsSetting` | T4-1 (client extras) |
| `codex_titles` | `CodexDescriptionFallbackOnMagpie`, `NoDescription`, `DescriptionJSON` | T4-1 (client extras) |
| `codex_unknown_levels` | `CodexPickedEffortReachesUnknownModel` | P |
| `codex_unreached` | `CodexOwnModelUnreached` | W |
| `codex_usage_only` | `CodexUsageOnlyCatalog` | W |
| `codex_zstd` | `CodexAccountTextTurnGoesZstd`, `CodexTurnAskedAgainGoesZstdAgain` | account_headers_and_body + http_only_uses_same_request |
| `codex_zstd` | `CodexRelayedTextTurnGoesZstd`, `CodexCompactAndAPIKeyStayPlain` | native_and_api |
| `codex_zstd` | `KeyProviderTurnStaysPlain`, `CodexResetJudgedByTheBytesSent` | W (delivery and accounting) |
| `foreign_compaction` | `ForeignCompactionToGrok` | seals::checkpoints + codex_compact::portable_summaries_and_foreign_reasoning + W (retry after refusal) |
| `native_compaction` | `NativeCompactionPassesTheTrigger`, `NativeCompactionCopilot`, `CodexOwnModelCompactionHonoursTheToggle`, `NativeCompactionTriggerSummarisedWhenNoListedKeyCarriesIt`, `NativeCompactionTriggerThroughTheListedKeyThatCarriesIt` | seals::carriers + compact::local_turn_and_hold |
| `native_compaction` | `NativeCompactionDecisionLeavesTheTurnsAlone` | seals::carriers + compact::local_turn_and_hold |
| `native_compaction` | `NativeCompactionRefusalGoesBack` | compact::complete_native_only + W (delivery) |
| `native_compaction` | `NativeCompactionStaysWithItsWriter`, `NativeCompactionFallbackSealStaysWithItsWriter`, `CodexNativeCompactionWriterCapUsesPool`, `NativeCompactionWriterWhoseListLacksTheModel`, `NativeCompactionWriterThroughAGroupWhoseListLacksTheModel` | seals::checkpoints + W (writer lookup and plan) |
| `native_compaction` | `CodexNativeCompactionWriterGoneUsesPool`, `NativeCompactionRouteNamesItsWriter`, `NativeCompactionCompactJudgesItsWriter`, `NativeCompactionCompactKeepsTheKeysAccounts`, `CodexNativeLegacyCompactKeepsPoolRestrictions` | seals::checkpoints + W (writer lookup and plan) |
| `sealed_agent_handoff` | `CodexSealedAgentHandoffGuidesBeforeRouting`, `CodexSealedAgentHandoffDoesNotAffectOtherMessages`, `CodexSealedAgentHandoffNativePassthrough`, `CodexSealedAgentHandoffGoesToGroupsChatGPTAccount` | seals::task_and_message + W (selection and message context) |
| `sealed_agent_live` | `LiveCodexSealedAgentGuidance` | Live test excluded by design. Use seals::task_and_message with fake accounts |
| `sealed_agent_relay` | `SealedTaskGoesBackToTheRelayThatSealedIt`, `SealedTaskRefusedByAnotherRelay`, `SealedReplyGoesBackToTheProviderThatAnsweredTheLead`, `SealedReplyRefusedWhereTheLeadWasNotAnswered`, `SealedTaskFromChatGPTLeadStillRefused` | seals::task_and_message + W (selection and message context) |
| `sealed_agent_scan` | `HasSealedAgentMessageAsListed`, `HasSealedAgentMessageDecodesNoItem` | codex_seals::native_agent_detection |
| `sealed_fork_none` | `SealedTaskWithForkTurnsNoneSaysTheTaskItselfIsSealed`, `SealedTaskNamesSubagentsOnAnyModel` | seals::task_and_message + W (selection and message context) |
| `sealed_lead_named` | `SealedTaskNotPinnedOnALeadsEarlierChatProvider` | seals::task_and_message + W (selection and message context) |
| `sealed_lead_record` | `SealedTaskStillGoesToTheLeadsProviderAfterItsReplyBrokeOff`, `SealedTaskStillGoesToTheLeadsProviderADayLater`, `SealedTaskLogDoesNotOpenItToAnotherProvider`, `SealedTaskGoesToTheLeadsLoggedAccountFirst` | W (scoped log lookup) |
| `sealed_message_left_out` | `SealedMessageToALeadOnAChatProviderIsLeftOut`, `SealedMessageToASubagentOnAChatProviderIsLeftOut`, `SealedTaskOnAChatProviderStillTurnedAway` | seals::task_and_message + W (selection and message context) |
| `vertex` | `VertexToolCallsRoundTrip`, `VertexCallsItDidNotSign`, `VertexThoughtsApart`, `VertexEffort`, `VertexMinimalTurnedAway` | google::vertex_paths + code-assist-coverage.md |
| `vertex` | `VertexGeminiClients`, `VertexOnlyForVertex`, `VertexThinkingRange`, `VertexUpstreamName`, `VertexPartnerModel` | `google::vertex_paths`, `run/account::vertex_native` and code-assist-coverage.md. Native Gemini keeps generation settings and safety fields, repairs the last turn, and chooses `generateContent` or `streamGenerateContent?alt=sse`. Native partner Chat keeps the publisher ID and client options. |
| `vertex` | `VertexClaudeModel` | `google::vertex_paths` and `account::vertex_native::claude_keeps_messages_and_uses_publisher_path`. Native Messages keeps the stream flag and uses `rawPredict` or `streamRawPredict` with the model in the path. Cross-protocol requests still use the streaming encoder for all three APIs. |
| `vertex` | `VertexMinimalRetryOnlyForVertex`, `VertexRetriesOnlyForVertex` | W (signature retry) + code_assist::signature_refusal |
