# Legacy data inventory and migration boundaries

Baseline `53919f2f82`. The inventory uses `docs/reference.md` (Files), `docs/data-directory.md` and the paths in `internal`. A snapshot is a private sibling containing a copy of the data tree, including unknown files, empty directories, backups and permissions. Only known rebuildable caches are excluded. A snapshot can contain credentials. Keep it indefinitely and protect the whole parent directory.

## Ownership

| Input (including sidecars where present) | Treatment |
| --- | --- |
| `moepie-data.json`, `.portable` beside the executable | Read only. Version 1 selects `installed` or `portable`. Reject a malformed pointer or a missing selected directory. An unfinished `moepie-data-migration.json` belongs to the previous mover. Resolve it in 0.1.x first. |
| `providers.json` | 8a converts providers, ordered keys, per-key overrides, display order and attribution. Preserve invalid entries privately, out of service. Preserve the source for rollback and later steps. |
| Provider groups, group order, automatic group exclusions, `caller-keys.json`, `settings.json` | 8b. Check the file envelopes and backups now. Read usage clear marks for the ledger. Preserve all public settings in place. Search configuration belongs to tools. |
| `usage.jsonl`, `usage-computer.json`, `usage-others/<computer>/<day>.json`, `usage-others/<computer>/name` | 8a. The gateway log is authoritative for local history. Retain machine identity and peer names. Attribute peer days to their originating computer, excluding self. Do not re-export imported calls into the local log. |
| `cache/`, `system-cache/`, including `log-v1.bin`, `requests-v1.bin`, `page-v1.json`, `heat-v1.json`, `effort-v1.json`, vendor lists, model metadata, Bun, update staging | Rebuildable. `usage/log_disk.go` caches full blocks of the log and `usage/request_disk.go` caches external session shards. Neither is another source of transactions. Session history belongs to T4. No separate local SQLite source in the 0.1.17 usage package. |
| `quotas.json`, `web-page.json`, `quota-history.json`, `balance-history.json`, `credits-daily.json`, `usage-alerts.json`, `client-shapes.json` | Preserve. Public discovery and quotas stay in the same format. Service, allowance and chart owners resume updates. |
| `routing/`, `affinity.json`, `served.json`, `gateway-sessions-hidden.json`, `gemini-signatures/`, request archives | Preserve routing and session history and opaque signature files. Do not traverse external archive paths. |
| `logins.json`, `mcp-signins.json`, `cli-identity.json`, `login-returns.json`, `seats.json`, `redact.key`, credential backups, account-specific histories, checks, resets, warmup and renewal state | Preserve. T2-2 owns credential codecs and refresh comparisons. No keychain access. |
| `plugins.json`, `plugins/`, `plugins.yml`, `plugin-auth.json`, `plugin-icons.json`, `plugin-providers.json`, `plugin-updates.json`, `plugin-checkin.json`, `migrations.json`, `retired.json`, `pluginLeft` | Preserve for T2-1 including the one-time conversion of 13 retired subscriptions. No recurring conversion. |
| `stash.json`, `applied.json`, `apps.json`, agent homes and overrides, `profiles.json`, `library.json`, `library/` | Preserve inside the tree. T4-1, T4-2 and T4-4 own conversion. Do not follow external agent paths. |
| `webview2/`, `trash/`, `icons/`, `last-version`, `whatsnew-quiet-day`, `start-menu-shortcut` | Preserve persistent browser storage, deleted sessions and window state. Exclude only regenerable browser caches. |
| `sync.json`, `sync-state.json`, `sync.lock`, `hosts.json`, `daemon.pid`, `daemon-removed`, `serve.log`, logs, `.moepie-runtime/` | Preserve. Existing pending operations block import. Old runtime leases protect a running writer. A PID alone never authorizes stopping a process. |
| `install-id`, `stats-sent`, `partners.json`, `partner-counts.json` outside caches | Preserve as inert bytes. No analytics, partner feed or promotion. |
| `*.bak`, `*.bad-*`, `*.lock`, other files and subdirectories | Preserve by default. Read a valid `.bak` for a damaged required input. Never silently replace unreadable configuration with defaults. Reject links, redirected roots and special files. |

## Directory selection

Pass resolved paths explicitly. A Docker volume is the **configuration parent** (`XDG_CONFIG_HOME=/config` in the original image). Its `moepie` or old `magpie` child is the data directory. Sibling `home`, `data`, `state` and `cache` are outside it. Never move a volume mount. Without a pointer a portable marker selects `data/`. Otherwise prefer a populated portable directory, except in shared locations when installed data exists. Prefer the installed `moepie` over `magpie`. Never merge trees. Keep the other copy untouched. An empty unrelated `data/` is insufficient evidence. A missing installation is a no-op.
