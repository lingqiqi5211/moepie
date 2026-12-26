# Gateway-owned handlers (7-5a)

Offline handler inventory against 0.1.17 (`53919f2f82`). Nothing here registers a route. Paths without a leading slash in the table sit under `/v1/magpie/`. GET includes HEAD. All entries require the outer guard, including unknown paths. Remote means sharing enabled, peer allowed and a valid key, except for the two explicit credential exceptions. A restricted caller has an effective model, account or budget restriction, including inherited restrictions. Locality never clears one. Browser-extension credentials cannot use these endpoints.

| Request | Local access | Remote and restricted access | Gateway source |
| --- | --- | --- | --- |
| GET `/`, `/v1`, `/v1/`, `/api/hello` | Identity, catalog size and API inventory, process fields on info only | Same, omit process fields remotely | `own/info.rs` |
| GET `/models`, `/v1/models`, `/v1/models/{id...}` | JSON or text list, individual model | Filter before aliases, labels, first/last and lookup. Require model or group permission and a permitted serving account. Hidden lookup returns 404 | `own/models.rs` |
| GET `usage` | Summary with ledger path | No remote path. Restricted gets 403 | `own/usage.rs` |
| GET `usage/requests` | Filtered ledger | Restricted always queries its own key, including options, totals, groups and charts | `own/usage.rs` |
| POST `usage/requests` | Native caller or enabled key for browsers, JSON only | Unrestricted key only. 32 MiB decoded, 5,000 records, deduplicate by reported request ID | `own/usage.rs` |
| GET `quotas`, `quotas/history`, `quotas/cards` | Report or kept snapshot, history, cached cards | Restricted needs quota grant, all provider models and matching accounts. No forwarded cards or window holds/spend. Empty selection from nonempty cards gives 403 | `own/quotas.rs` |
| POST `quotas/refresh` | Local cards only, 30 s cooldown | Same scope before refresh and on return. No forwarding | `own/quotas.rs` |
| GET `limit` | Own balance or anonymous unlimited | Own windows, expiry and issuer windows only | `own/limit.rs` |
| Inference preflight | Disabled model and group checks, reserve using decoded bytes | Same, including issuer. Refusal before upstream, reset headers on 429, 503 when unavailable | `own/disabled.rs`, `own/limit.rs` |
| POST, GET `keys`, DELETE `keys/{id}` | Local native request to loopback host without key, or eligible issuer | Only non-issued issuer, only its children. Full secret once at creation. 1 MiB body | `own/keys.rs` |
| Change or disable a key | Local native administration only | No remote or named-key administration. No HTTP edit route exists in the reference | `own/keys.rs` |
| POST `keys/oidc` | Verified bearer and configured rule, lifetime capped by rule | Same with sharing and peer checks, no gateway credential required. Throttle remote failures. 1 MiB body | `own/keys.rs`, `own/oidc.rs` |
| GET `/me` | Static page without credentials | No key required after peer checks. Never accept URL keys or render a secret in setup examples | `own/me.rs` |
| GET `me` | Enabled key required, header only | Own totals, top eight, limits and visible models only | `own/me.rs` |
| GET `/api/version`, `/api/tags`, POST `/api/show` | Ollama identity and discovery | Same filtered inventory. Hidden models return 404 | `ollama.rs` |
| POST `/api/chat`, `/api/generate` | Convert to Chat and adapt reply | Same guard, account checks and model scope, including load-only calls | `ollama.rs`, `ollama/` |

## Wiring outside this change

7-5 registration must use one guard and its `Caller`, one pinned generation, the listener's shared body room, limiter and key store. Run blocking storage calls on the blocking pool. Use the filtered inventory for Gemini, Muse, Codex and agent-specific renderers before formatting. 5d-5 owns candidate enforcement, settlement and rejected-call recording. T2-5 supplies the actual quota readers and refresh operations. Keep reads bounded to 12 seconds and refresh to 30 seconds.

Return the old Chat 404 for unmounted paths and methods. Registration and client-path enumeration belong to the wiring pass. `route`, `trace`, `concurrency` belong to the session and diagnostics work (5d-3 and registration), `restart` to 7-4 and the updater, `claude-runs` to T2-4, `mcp`, `browser`, `browser/extension` to their MCP and browser batches. `omarchy`, `heap`, `cpu` and `goroutines` are retired (N3 and N6).
