# Model catalog test map

The comparison target is `53919f2f82`. The [provider table](providers-coverage.md)
records the original provider tests individually, including mixed tests. This
page narrows each 4b assignment to the assertions checked in the library.
Names in the last column are unique test prefixes under `tests/unit-rust/tests`.
Prefixes belong to `catalog_{family,metadata,listing,http,feeds,cache,recovery,tariff}`.

## Display names and identifiers

For 0.1.20, `catalog/display_names.rs` checks nine feed formats. Skip a row
whose effective model ID contains a control character. Preserve valid neighbors.
Clean the label and the peer's plain name separately. An empty display name
falls back to the ID. Decision lists using `name` as the ID validate it too.

`providers/display_names.rs`, `cli_import.rs`, `migrate_legacy.rs` and
`group_share.rs` cover stored labels, old files, import previews and shared
groups. Normalize the display name before import truncation and collision
checks. Interior spaces in ordinary names survive. Other import values still
reject controls. Reading an old provider file leaves its bytes intact.

## Offline comparison

The reference run used the Go implementation and the archived gzip, with no
online update. It compared all 9,796 vendor/model pairs including non-chat
models, and all 326 provider lists. For each model the fields were equivalence,
spelling, name, context, output, vision, reasoning, effort levels, release date,
family decomposition and prices. The lists included vendor order, family winners
and newest-first order. Price samples used 00, 08, 12 and 22 UTC on 2026-12-24,
a 1.25 multiplier and two windows (22–08 at 0.5 and 12–14 at 1.8).

Each of the 65 presets ran with default data, a synthetic seven-model live list
and a final phase with picks and overrides. The live IDs were `demo-1`,
`demo-2`, `gpt-5.5`, `claude-sonnet-4-5`, `deepseek-v4.1-flash`, `kimi-k3` and
`gemini-3-pro`. The last phase selected `demo-2`, `demo-1` and `gpt-5.5` and
changed context, name, equivalence, image input, output, reasoning, levels
and price. Go fetched the sample from loopback. Rust received the equivalent
parsed rows. The comparison included available IDs, newest IDs, exposed chat
entries and their facts, prices and the ordered pairs of visible and canonical
IDs. It normalized absent and empty slices. No differences were found in the
195 pairs of listings or in the metadata comparison. This exercises default
regions and static data for all presets. It does not simulate account logins,
every region or a request through the new gateway.

## `internal/catalog` at 0.1.17

Each stem in this table denotes a `_test.go` file.

| Go stem | Assertions and boundary | Evidence |
| --- | --- | --- |
| `main` | Isolate user files and environment. The harness itself is language specific. | `TestSandbox` and injected clients |
| `bundled` | Offline first run, last good data and retries. With no backup, only a validated download can replace an empty, truncated or null cache. Failed downloads leave the bytes intact. | `bundled_snapshot`, `online_vendor`, `corrupt_or`, `restart_without_backup`, `retry_windows`, comparison |
| `fresh` | Future timestamps expire after clock rollback. Compare valid generations under the write lock to reject late replies. | `retry_windows`, `rollback_resets`, `rollback_allows` |
| `sync_ctx` | Go bounds lock waits and rechecks a missing cache after waiting. Rust makes no HTTP calls under the file lock. Concurrent processes may both fetch. Only a non-stale result can replace the file. No assertion of one cross-process request. | `two_processes` tests live commits |
| `load_idle`, `pricememo`, `listed_index` | Go drops idle globals, memoizes hits and misses and bounds allocations per lookup. Rust owns facts and price indexes per generation and releases them with the last owner. The comparison checks results. Parse time and RSS are measured separately. No Go allocation or timer equivalence claim. | `price_windows`, `drafts_are`, comparison |
| `livepath_once`, `live_split` | Stable path and separate endpoint membership across cache updates. Path computation belongs to `LiveCache::new`. | `corrupt_or`, `a_failed_key`, `a_whole_key` |
| `live_paged` | Cursor, ordinary final page, incomplete and repeating pages. | `pages_preserve`, `incomplete_http` |
| `live` | Endpoint types, display names, prefix removal, context, versioned URLs and media. Remote labels, prices and proxy fields are covered by `peer_keeps`, `peer_prices` and `peer_headers`. | `pages_preserve`, `null_rows_and_empty_error`, `list_headers`, `repaired_bases`, `captured_chat` |
| `kimi_facts` | Keep native API, reasoning default and levels, tools and service tiers. | `pages_preserve` |
| `catalog` | Provider levels, image votes, context and metadata getters. The comparison includes Bedrock IDs. It does not measure Go allocations or every temperature toggle. | `null_metadata_fields`, `votes_and`, `off_keys`, `bedrock_and`, comparison |
| `labs`, `window_clamp` | Lab-only facts fill gaps without replacing listed facts or adding prices. Clamp input above context. Preserve older lab data after an invalid update. | `votes_and`, `online_vendor` |
| `media_types` | Normalize MIME types and deduplicate capabilities. | `votes_and`, `pages_preserve`, `router_decisions` |
| `family`, `samemodel_plain` | Keep pinned dates, sizes, variants and regional profiles separate. Pick the best at its position and borrow unchanged slices. | `equivalent_ids`, `versions_do`, `family_winners`, comparison |
| `released` | Release vote, explicit date precedence and stable undated order. | `newest_prefers`, `votes_and`, comparison |
| `names`, `spelling`, `renamed`, `usersame` | Normalize relay names, tagged windows, canonical forms and explicit equivalents. Getter results and distinct local IDs are checked. The synthetic Go collision matrix is not repeated in full. | `votes_and`, `local_ids`, `list_headers`, comparison |
| `nearest_effort`, `effort_alias` | Vendor spellings, exact matches, upward ties, empty and unknown levels. | `nearest_effort_keeps` |
| `canonical`, `dotted_window_price` | Prefer listed prices over inferred variants. Unknown rows stay unknown. The bundled comparison covers actual IDs, not every synthetic spelling. | `vendor_endpoint`, `bedrock_region_after_a_relay_prefix`, comparison |
| `price_tiers`, `peak` | Return full rates per tier, explicit zero and peak markers. Ignore plugin URLs when deciding whether to fall back to a provider identity. Charge splitting, holiday calendars and peak arithmetic belong to 6b. | `plugin_only_endpoints`, `vendor_endpoint`, `zen_bonus`, comparison |
| `codex_home`, `codexcache` | Login cache paths and exclusion of gateway entries belong to the account plugin. The directory only enriches existing live rows. | `codex_details` for list enrichment |

## `internal/provider` assertions

| Go stems or test groups | Catalog result checked | Evidence and remaining owner |
| --- | --- | --- |
| `host_speaking`, `opencode_endpoints` | `Vendor::new` reads the first configured host and falls back to the decision URL. Go and Zen keep separate API hints. | `bedrock_and`, `zen_offers`, 4a endpoint tests. No assertion of zero allocations or exhaustive coverage of custom bases. |
| `native`, `messages_first` | Carry API restrictions alongside the local model and any explicit override. | `pages_preserve`, `bedrock_and`. The dispatch owner chooses the native protocol, including the preference for Messages on Claude. |
| `autoref` | Canonical spellings are available to group builders. | `equivalent_ids` and the offline comparison. Generating `auto/` names and resolving old group references belong to batch 5. |
| `models`, `models_perkey`, `account_models`, `keys_thousand` | Enabled keys only, conservative shared image facts, one membership index for 1,001 keys, explicit lists and unknown keys. Per-key listing follows saved order. | `off_keys`, `membership_preserves`, `a_failed_key`. The eight-slot Go tests concern balance, quota and plan cards in Phase 2. Plugin account identities and hidden Codex requests also belong there. |
| `multiproto_models`, `multiproto_paged`, `multiproto_dedup`, `paged_single_base`, `modelsurl` | Keep the successful endpoint, retain failed key rows and remove stale provenance on recovery. Preserve explicit URLs and query parameters. | `a_failed_key`, `a_whole_key`, `repaired_sides`, `pages_preserve`, `router_decisions`, `openrouter_anthropic_only`. The full matrix of alternative bases and refusal counts is not repeated. |
| `authheader`, `userheader_case`, `conversation`, `extrabody` | Retry only a dual-header refusal and reuse a learned choice. Lowercase user headers replace defaults. Each list gets its own session. | `learns_only`, `plan_key_learns`, `list_headers`, `pages_preserve`. Sending a generation probe with a matching body is outside directory retrieval. |
| `fixv1`, `store_errors`, `refetch_picks`, `autolist` | Require the original revision, save the repaired `/v1` base for one or multiple keys and retain its models across partial outages. Keep manual picks, handle dropped IDs, validate interval and rules and preserve an implicit list on auto-inclusion. | `repaired_bases`, `repaired_sides`, `retry_windows`, `auto_include` and provider store tests. `remote_schedule` covers peer automation and preserves typed picks after failures. |
| `fetch_new`, `fetch_new_soon`, `fetching_new`, `hold`, `listing_kept` | One-minute initial retry and coherent generations. | `router_decisions`, `drafts_are`. Worker start, wakeups and publication are host responsibilities. |
| `modelprefs`, `modelprefs_save`, `modelprefs_price`, `model_prefs_shared` | Separate local, display and upstream names. Move all twelve model maps, preserve agent keys and apply explicit prices. | `local_ids`, `null_selections`, `rename_moves`, `price_windows`. A settings editor still owns validation of edit commands, deletion by raw key and persistence. |
| `modelspec`, `modelkind`, `list_drawers` | Exact and wildcard overrides, reset context, output, vision and reasoning independently of other preferences. Classify marked media. | `local_ids`, `rename_moves`, `pages_preserve`. Text command parsing and editor errors require the caller. |
| `localid`, `modelsame`, `model_names`, `same_as_specs`, `rename` | Local ID shadowing, provider rename, canonical identity and price fallback. | `local_ids`, `membership_preserves`, `rename_moves`, `vendor_endpoint`. Group references and migration are 5 and 8. |
| `modellist`, `visible`, `disabled`, `model_order_join`, `provider_order`, `off`, `no_models`, `model_limit` | Explicit empty sets, hidden and picked IDs, disabled leaves, stable sibling placement and bare precedence after rebuild. | `ordered_agent`, `unplaced_models`, `drafts_are`, `implicit_limits`. No routing groups are constructed. |
| `exposed_apis`, `model_api_preset`, `native_compaction`, `family_efforts`, `maker_efforts` | Available protocol hints, user API override, compaction option and model levels. | `codex_account_does_not_synthesize`, `bedrock_and`, `local_ids`, `votes_and`, comparison. Native protocol selection remains with dispatch. |
| `key_plans`, `volcengine`, `qianfan`, `huaweicloud`, `teleai`, `tencent`, `qwenplan`, `xiaomi_price` | Static versus metered selection, region and key membership, case, image facts, vendor names and pricing. | `mixed_plans`, `captured_chat`, preset comparison and 4a preset data. The live HTTP test uses Ark. It does not contact each vendor. |
| `commandcode_plan` | Clamp the 384,000-token output to 200,000 on the subscription only. | `command_code`. The ordinary API keeps the original limit. The Go case below the cap has no separate assertion here. |
| `gemini_api`, `azure`, `aiand`, `nvidia_modelscope`, `pipellm`, `bedrock`, `bedrock_mantle` | Native pagination, deployment preference and fallback, output caps, target APIs and Bedrock model hints. | `gemini_uses`, `azure_prefers`, `captured_chat`, `pages_preserve`, `bedrock_and`. Only AiAnd uses the archived complete response. |
| `clinepass`, `cline_asked`, `kilo`, `opencode_zen`, `opencode_go_zen`, `opencode_listed` | Public feed headers, pagination, maker hints, free entries, deprecation, host scope and schedule. | `kilo_pages`, `bedrock_and`, `zen_offers`, `zen_bonus`. Generation probes and handling a 410 during a request require dispatch. |
| `decide`, `decide_facts`, `decide_copy`, `decide_openrouter`, `decide_openrouter_variant` | Separate chat and classifier facts, restrict variants, retain previous facts and resolve by reference. | `router_decisions`, `decision_only`. Named group filtering and routing are 5. |
| `endpoint_price`, `effort_price`, `price_same_as`, `peak` | Match host and path, distinguish free and unavailable, resolve aliases and historical IDs, retain peak markers. | `price_windows`, `vendor_endpoint`, `zen_bonus`, `plugin_only_endpoints`, `fast_contexts_and_effort_lookalikes`, comparison. Cost arithmetic is 6b. |

The rows for `test`, `test_unreached`, `test_protocol_headers`, `openai_probe`,
`cline_probe`, `probelog`, `zhipu_coding`, `decide_ark`, `decide_bailian` and
`decide_cloudflare` involve active model requests, vendor error bodies, logging
or credential detection. The protocol and gateway owners still need to test
active generation, streaming and error handling when they wire the directory.
The partner feed, placements and anonymous reporting remain removed.

## Vendor list redirects

The transport must opt in. The server does so for ordinary vendor lists.
Each GET may follow up to nine responses with status 301, 302, 303, 307 or
308. Resolve `Location` against the most recent URL, drop the fragment and
check the scheme, host and effective port against the first request. Reject
user information, missing or invalid locations and other origins. This also
rejects the default-port HTTP to HTTPS exception in 0.1.20. On refusal, the
caller receives the HTTP status without the target URL.

`catalog/redirect.rs` exercises the following cases.

- Loopback requests preserve credentials and custom headers without adding
  `Referer`. After a dual-header refusal, each new choice starts at the page
  URL. A different port receives no connection, even after a valid first hop.
  A failed refresh preserves the last cache file byte for byte.
- Every hop uses `execute_for` with the same proxy and TLS policy. Skip the
  bodies of intermediate responses. The final response counts against the
  page limit. The original deadline covers redirects, pages and auth choices.
  A repeated cursor fails the refresh.
- The default transport policy, peer lists, public supplements, metadata and
  local capability probes refuse even a relative redirect. The server test
  `fixed_catalog_endpoints_reject_even_same_origin_moves` checks a fixed
  endpoint on loopback. `live_outbound` checks the shared URL rules with the
  gateway's separate method, body and replay rules.

## Peer, local and Vertex discovery

See [provider coverage](providers-coverage.md) for the individual Go cases.
The names below are Rust test prefixes.

| Behavior | Tests |
| --- | --- |
| Reject cross-origin redirects, refuse all-disabled keys and do not learn from an ordinary 401. Preserve the previous list after 20 unfinished pages. | `redirect_never`, `disabled_keys_never`, `ordinary_unauthorized`, `twenty_unfinished` |
| Reject empty lists even with a timestamp. Reject a second refresh in flight. Preserve alias facts when an earlier row uses the alias. | `valid_timestamp_cannot`, `overlapping_refresh`, `an_alias_replaces`, `equivalent_ids_keep` |
| Keep version repairs from a key's plan off the provider. The shipped plan is versioned. The fallback exercise uses a copy with the StepFun API Chat path shortened to the origin. | `key_region_version` |
| Keep the peer's plain and qualified names, native endpoints, context, explicit classifier and media kinds. Apply local price overrides before peer prices. | `peer_keeps`, `peer_prices` (6b integration), `only_peer` |
| Pin a peer key to its origin, preserve proxy authorization and generate a list session. Refresh after ten minutes unless overridden. | `peer_headers`, `peer_rejects`, `remote_schedule` |
| Move five local services atomically. Separate classifiers, retain old capabilities after failures and accept valid empty feeds. | `local_origins`, `refused_moves`, `ollama_uses`, `omlx_status`, `mlx_capabilities`, `empty_capabilities` |
| Recover from clock rollback and damaged caches without a backup. Accept null fields and an empty error string. | `peer_and_local` |
| List Vertex models without discovery traffic. Use the model's protocol and prepare a small probe. | `project_locations`, `gemini_and_partner`, `claude_count` |

The host schedules work and publishes completed snapshots. Batch 5 resolves
routes. Batches 5 and 7 handle peer caller identity. Balance, quota and key
limit cards are covered by the [quota tests](quotas-coverage.md).
