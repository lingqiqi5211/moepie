# Public compatibility

The reference is the moepie fork's `main` at `53919f2f82` (0.1.17). This
register specifies what an upgrade must preserve for clients, scripts and the
0.1.x updater. The [account discovery changes](#account-discovery-and-selection-in-02)
document the 0.2 additions and the web routes retired for this upgrade.
[OpenAPI](openapi.json) tracks a subset of gateway operations. The
[management contract](management.md) covers a separate, versioned API.

[Run the development gateway](../guide/cli.md) with `serve --config PATH` and
probe it with `healthcheck`. Both honor `MAGPIE_ADDR`. Only direct loopback
connections work. Any local client can use the configured upstream keys.
The [test catalog](../subsystems/03-providers-and-accounts.md) is read once.
This build does not migrate accounts, write compatibility files, sign in web
clients or offer updates. The [black-box suite](../../tests/conformance/README.md)
distinguishes shared behavior from cases exercised only on the reference.

## Gateway and discovery

- The default gateway is `127.0.0.1:3425`. For a standard install read `port`
  from `settings.json` without writing the file. Zero or absent means 3425.
  `MAGPIE_ADDR` overrides that address. Probe `GET /api/hello` for
  `{"name":"magpie","version":"…"}`. Claude Desktop checks this identity.
- Keep `magpie` as the placeholder key. On the reference a local caller can
  use `magpie-<app-id>` as a bearer token or API key for attribution. Otherwise
  the first User-Agent word identifies the client. A recognized restricted key
  keeps its restrictions on loopback. Remote callers need a gateway key.
- Keep catalog fields `id`, `display_name`, `owned_by`, `reasoning`,
  `supported_reasoning_levels`, `reasoning_levels`, `context_window`,
  `max_output_tokens` and `modalities` where available. Support `?format=text`.
- Accept `X-Magpie-Session` and preserve the session route lookup below.
  A gateway key is distinct from the cookie on the web listener.
- `GET /v1/codex/models` uses the gateway's caller and seat authorization and
  returns a Codex catalog as `application/json` with a `models` array. For
  catalogs with more than 100 models, prioritize the current key's own Codex
  usage within the first 100 entries. The response fits within 1 MiB by skipping
  entries that do not fit while still considering later entries.
  `X-Magpie-Left-Out` counts authorized entries omitted for size.

### Route inventory

Source: `internal/gateway/gateway.go`, `routes()`. A leading `[/v1]` means
both paths exist. Only use that shorthand where shown. The model listener
owns Ollama's `/api/*` and `/api/hello`. The web listener has its own `/api/*`
namespace even when it also forwards model requests.

| Method | Paths on the reference |
| --- | --- |
| GET | `/`, `/v1`, `/v1/`, `/api/hello`, `[/v1]/models`, `/v1/models/{id...}`, `/v1beta/models`, `/v1/codex/models`, `/muse-code/models` |
| POST | `[/v1]/chat/completions`, `[/v1]/responses`, `[/v1]/messages`, `/v1/messages/count_tokens`, `/v1/systemone`, `[/v1]/alpha/search` |
| GET with WebSocket upgrade | `[/v1]/responses` |
| POST | `/v1beta/models/{model}:generateContent`, `:streamGenerateContent`, `:countTokens`, `/v1beta/interactions` |
| POST | `[/v1]/images/generations`, `[/v1]/images/edits`, `[/v1]/embeddings`, `[/v1]/rerank`, `[/v1]/audio/transcriptions`, `[/v1]/audio/translations`, `[/v1]/videos` |
| GET | `[/v1]/videos/{id}`, `[/v1]/videos/{id}/content`, `/api/version`, `/api/tags`, `/me` |
| POST | `/api/show`, `/api/chat`, `/api/generate` (both chat routes work on the pinned binary) |
| Codex backend | `/backend-api/codex/…` |
| Streamable HTTP | `/mcp/{name}`, `/mcp/run/{name}`, `/mcp/magpie/{web-search,vision,sessions,image,browser,tools}`, `/mcp/magpie/tools/{plugin}`, `/mcp/magpie/hub`, `/mcp/magpie/hub/{agent}` |
| Image files | `/mcp/magpie/image/files/{name}` |

These additional routes have the literal prefix `/v1/magpie/`. Retain the
reference's access restrictions, including loopback-only diagnostics and
restart. A route in the register grants no permission to use it.

| Method | Suffixes |
| --- | --- |
| GET | `quotas`, `quotas/history`, `quotas/cards`, `usage`, `usage/requests`, `route`, `trace`, `concurrency`, `limit`, `mcp`, `keys`, `me` |
| GET | `claude-runs`, `heap`, `cpu`, `goroutines`, `browser`, `browser/extension` |
| GET, OPTIONS | `omarchy` |
| POST | `quotas/refresh`, `usage/requests`, `keys`, `keys/oidc`, `restart` |
| DELETE | `keys/{id}` |

## Account discovery and selection in 0.2

The gateway on port `3425` adds `GET /v1/magpie/accounts` following upstream
`bd86391015fb`. It returns `{"object":"list","data":[]}` when nothing matches.
Each row carries `provider`, `id`, `pin`, `kind`, `label`, `on` and, when
available, `providerName`, `user` and `plan`. A key ID is its legacy fingerprint.
Rows include stopped credentials and providers without quota reports. `provider`
filters by ID, ignoring case and surrounding spaces.

`models=1`, `true` or `yes` adds provider-local model IDs. `models=full` adds
model rows with qualified IDs, display metadata and available prices. Both
forms include compatible models beyond the first 24. The field is absent
when no model qualifies. The format of `GET /v1/models` stays unchanged.

The same local and shared LAN access checks apply as for quotas. A read-only
key may list accounts. A key restricted by models, accounts or budget also
needs permission to read quotas. The response only includes accounts and
models in scope.

Pass a row's `pin` unchanged as `X-Magpie-Account` on a model request.
`provider` and `id` keep the original text. To support ASCII headers and
avoid choosing another login, `pin` escapes literal `%`, non-ASCII and
non-printable bytes. For example, the IDs `next`, `%6Eext` and `Étage`
produce `a/next`, `a/%256Eext` and `a/%C3%89tage` under provider `a`.
A literal `+` stays unchanged. A single raw UTF-8 header is also accepted.
Repeated headers or invalid wire bytes return 400 after authorization.
A single empty or whitespace-only header acts like an omitted header,
including on Codex inference requests.

A pin selects a credential for that request only. With a regular route available, an
unrestricted caller can test a stopped credential once. A failed test leaves
normal routing and cooldowns unchanged. Read-only keys cannot send model
requests. A restricted key cannot test a stopped credential.

## Web sign-in and paseo-moepie

The default web port is `3430`. In 0.1.x `paseo-moepie/server/moepie.ts` uses
the following eight HTTP operations and three files. Its `MAGPIE_GATEWAY_URL` and
`MAGPIE_DATA_DIR` select the gateway and data directory in the caller. It
signs in to the local web port.

**The four provider and login operations below are historical only.** In 0.2
there is no compatibility route for `GET /api/providers` or for POST to
`/api/login/switch`, `/api/login/on` or `/api/login/off`. Use account discovery
on the gateway for reads. A pin never changes the selected login or turns an
account on or off. Web sign-in belongs to T3. Support for both versions in
`paseo-moepie` belongs to F2. The following shapes document the old client.

| Listener | Method and path | Data the caller relies on |
| --- | --- | --- |
| Gateway | `GET /v1/magpie/quotas?kept=1` | `data[]` of quota snapshots, including kept readings |
| Gateway | `GET /v1/magpie/usage/requests?period=30d&limit=500` | `rows[]` with `t`, `agent`, `provider`, `model`, `req`, `served`, `in`, `out`, `cache_read`, `cache_write`, `effort`, `ms`, `ttft_ms`, `status`, `session`, `cost` when known |
| Gateway | `GET /v1/magpie/route?session=<id>` | `route` or `null`. Keep `after=<seq>&wait=<seconds>` for long polling. |
| Web | `GET /?k=<url-encoded-key>` | 303 to `/` at the root mount. Return `Set-Cookie` on the redirect itself. |
| Web | `GET /api/providers` | `providers[]` with `id`, `name`, `off`, `ready` and `account` when present |
| Web | `POST /api/login/switch` | Select the login identified by `{"agent":"…","user":"…"}` |
| Web | `POST /api/login/on` | Enable that login with the same JSON body |
| Web | `POST /api/login/off` | Disable that login with the same JSON body |

The cookie is `magpie_web_<port>` with `HttpOnly`, `SameSite=Lax` and the
mount path (`/` by default). The client takes the first cookie pair before
following redirects and retries sign-in once after a 401. Protect the entire
URL and cookie as credentials. With accounts disabled the three signed-in
writes return 400 with an `error` string. Success is a 2xx response.

An `account` can include `user`, `plan`, `agent`, `agentName` and `logins[]`
with `agent`, `user`, `plan`, `active`, `on`. The client filters `off: true`,
`ready: false` and hidden providers. Keep the route's `id`, `time`, `asked`,
`asked_effort`, `asked_tier`, `group`, `model`, `effort`, `tier`, `tier_served`,
`served`, `done`, `status`, `error`, `ms`, `ttft_ms` and `tries[]` when known.

## Files in the data directory

Preserve the [standard and portable locations](../data-directory.md) across
migration. External programs are readers only. Publish complete snapshots by
atomic replacement at the original path, with private file permissions.
Never mirror unrelated credentials into a public response. The first three
files below are the ones read by `paseo-moepie`.

| File | Wire contract |
| --- | --- |
| `web-page.json` | Private to this machine, mode 0600 or equivalent. `mode` is absent or empty when off, `local` or `lan` when on. `port` defaults to 3430 if absent or zero. `key` is the secret for sign-in. Exclude it from sync. |
| `settings.json` | Integer `port`, language string `lang`, `agentsHidden` as an array of IDs, `trayUsages` as an ordered array of `provider\|account` strings, `trayUsage` as the first entry for older readers. Accept the singular value alone. Preserve omitted defaults. |
| `quotas.json` | Map keyed by `provider/lowercase-user`. Each entry has `at` (RFC 3339), `quota` and optional `spans[]` with `span`, `model`, `aside`. Keep the latest readings available after restart. |
| `moepie-data.json` | Beside the executable or Mac app bundle. `{"version":1,"mode":"installed"}` or `{"version":1,"mode":"portable"}`. Portable data lives in `data/` beside it. Preserve 0.1.x detection when the pointer is absent. |

The public settings fields above are the external read contract. The complete
198-key `internal/settings/settings.go` record is migration input, including
private values. Never export the entire record through the management API.

Use the same `quota` shape for file and gateway readings. These are the JSON
field names from `internal/provider/subscription_usage.go`. Preserve absent
optional fields and the original nested objects. Keep `spans` in the file
wrapper as defined in `internal/provider/quota_last.go`, in window order.

| Object | Always serialized | Optional fields |
| --- | --- | --- |
| `SubscriptionQuota` | `provider`, `name`, `icon`, `windows` | `plan`, `accessSku`, `user`, `balance`, `balanceParts`, `balanceSplit`, `balanceTrend`, `sharedBalance`, `until`, `renew`, `error`, `pluginError`, `needsAccessKey`, `seeAt`, `asOf`, `readDeferred`, `readAt`, `resets`, `resetsUsed`, `held`, `daily`, `moreDaily`, `checkins`, `checkinBy`, `checkin`, `checkinOff`, `off`, `kind`, `from`, `lastServedAt`, `alias`, `seat`, `named`, `gatewayKey` |
| `QuotaWindow` | `name`, `used` | `unlimited`, `resetsAt`, `resetSecs`, `notReadSince`, `display`, `text`, `amount`, `limit`, `unit`, `runsOutAt`, `runsOut`, `balance`, `family`, `pool`, `credits`, `capped`, `capsSome`, `capId`, `holds`, `holdsWhy`, `routed`, `spend`, `spendWhy`, `startsAt`, `trayKind` |

`paseo-moepie` uses `pool` or `name` as the window label and keeps the highest
rounded `used` for each label. It accepts `remaining` if supplied and otherwise
computes `max(0, 100 - round(used))`. Its file reader can recover missing
identity and time information from the map key and `at`.

### Usage records

Keep writing **`usage.jsonl`** as a compatibility export. The reference
manual lists the file under Files and promises one line per request. Keep
complete newline-delimited records in the format of `internal/usage/usage.go`
(`Record`), even when the primary ledger is SQLite. A reader must never have
to open the database. Do not include raw credentials, prompts or responses.
The file has the following field groups. Keep the exact casing, millisecond
units and distinction between unknown and zero, especially for cache and cost.

| File fields | Names |
| --- | --- |
| Always serialized | `t`, `agent`, `provider`, `model`, `in`, `out`, `cache_read`, `cache_write`, `ms`, `status` |
| Optional routing and account context | `operation`, `route_id`, `host`, `providerKeyId`, `providerKeyName`, `providerAccount`, `callerKeyId`, `callerKeyName`, `callerIssuerId`, `session_provider`, `session_account`, `session_official_login`, `req`, `served`, `upstream` |
| Optional usage and pricing | `cache_write_1h`, `cache_unknown`, `reasoning`, `effort`, `tier_asked`, `tier_sent`, `tier_served`, `compaction`, `reasoning_hidden`, `cost`, `credits` |
| Optional timing | `ttft_ms`, `first_text_ms`, `first_reasoning_ms`, `sent_ms`, `own_ms`, `masking_ms`, `retried_ms`, `queued_ms`, `flow_ms` |
| Optional result and origin | `err`, `err_type`, `rid`, `response_id`, `ep`, `stop`, `session`, `native_session`, `subagent`, `parent_agent`, `rejected`, `tries`, `handed_on`, `ws`, `kind`, `via`, `archive`, `computer`, `source` |
| Optional sizes and images | `up_bytes`, `plain_bytes`, `down_bytes`, `image_files_saved`, `image_files`, `up_parts` |

The reporting API accepts a subset of file fields and requires a request ID.
For `POST /v1/magpie/usage/requests`, accept one JSON record or up to 5000
records in an array, at most 32 MiB. Require `t` (RFC 3339), `agent`, `provider`,
`model`, `rid`. Preserve optional `in`, `out`, `cache_read`, `cache_write`,
`cache_write_1h`, `reasoning`, `ms`, `ttft_ms`, `first_text_ms`, `flow_ms`,
`status`, `cost` (USD), `effort`, `session` and `err`. Reject a bad batch as a
unit with 400 and `error.index` and `error.param`. Skip repeated `rid` values
across restarts. Return `accepted`, `skipped` and `records[]` with `index`,
`rid`, `status`. Reported usage has `source: "reported"` and does not spend
a live gateway key's allowance. See 0.1.17 `docs/reference.md`, Usage and Files.

## Environment variables

Retain existing `MAGPIE_*` spellings. Future `MOEPIE_*` aliases can coexist.
This inventory includes identifiers used by helper processes and tooling so
that a rename cannot silently break them. Only `MAGPIE_ADDR` is part of the
current CLI's public runtime configuration.

| Area | Names in 0.1.x |
| --- | --- |
| Gateway and remote tools | `MAGPIE_ADDR`, `MAGPIE_PUBLIC_URL`, `MAGPIE_ALLOW_IPS`, `MAGPIE_TRUST_PROXY`, `MAGPIE_TLS_CERT`, `MAGPIE_TLS_KEY`, `MAGPIE_GATEWAY` |
| Web and accounts | `MAGPIE_WEB_KEY`, `MAGPIE_WEB_URL`, `MAGPIE_WEB_RUNKEY`, `MAGPIE_NO_ACCOUNTS` |
| Privacy and telemetry | `MAGPIE_NO_STATS`, `DO_NOT_TRACK`, `MAGPIE_STATS_HOST`, `MAGPIE_OTEL_ENABLED`, `MAGPIE_OTEL_ENDPOINT`, `MAGPIE_OTEL_HEADERS`, `MAGPIE_OTEL_METRICS`, `MAGPIE_OTEL_SESSIONS`, `MAGPIE_OTEL_BODIES`, `MAGPIE_OTEL_BODIES_WHOLE` |
| Installer, updates and mirrors | `MAGPIE_BIN_DIR`, `MAGPIE_MIRRORS`, `MAGPIE_NPM_REGISTRY`, `MAGPIE_GITHUB_MIRROR`, `MAGPIE_MIRROR`, `MAGPIE_PROXY`, `MAGPIE_UPDATE_FEED`, `MAGPIE_NOTES_FEED`, `MAGPIE_NO_SHORTCUT`, `MAGPIE_NO_HANDOVER` |
| Plugins, icons and discovery | `MAGPIE_BUN`, `MAGPIE_PLUGIN_MARKET`, `MAGPIE_ICON_PROXY`, `MAGPIE_PARTNERS`, `MAGPIE_SITE_ORIGIN`, `MAGPIE_EFFORT_UPDATES` |
| Appearance and platform | `MAGPIE_THEME`, `MAGPIE_OMARCHY`, `MAGPIE_OMARCHY_THEME`, `MAGPIE_OMARCHY_FONT`, `MAGPIE_WSL_RUN` |
| Agent integration | `MAGPIE_GATEWAY_KEY`, `MAGPIE_QWEN_API_KEY`, `MAGPIE_REASONIX_API_KEY`, `MAGPIE_API_KEY` (legacy reference), `MAGPIE_ZED_BIN`, `MAGPIE_ZED_CONFIG_DIR`, `MAGPIE_ZED_PROCESS_NAMES`, `MAGPIE_CLAUDE_TUI_ONLY`, `MAGPIE_CLAUDE_TUI_TRUST`, `MAGPIE_CLAUDE_TUI_WSL`, `MAGPIE_ASIDE_STATE`, `MAGPIE_ASIDE_OK` |
| Helper processes | `MAGPIE_COM`, `MAGPIE_STARTED`, `MAGPIE_REPLACES`, `MAGPIE_WV2_TRY`, `MAGPIE_OPENED_URL`, `MAGPIE_CLIP_PNG`, `MAGPIE_SHELL_PROBE`, `MAGPIE_CLAUDE_TAP`, `MAGPIE_MCP_CALLBACK`, `MAGPIE_MCP_TOOLS` |
| Development, probes and tests | `MAGPIE_DEV_UI`, `MAGPIE_DEV_BACKEND`, `MAGPIE_DEV_CONTROL`, `MAGPIE_DEV_ROLE`, `MAGPIE_DEBUG`, `MAGPIE_DRY_PROVIDERS`, `MAGPIE_TEST_SANDBOX`, `MAGPIE_ONLY`, `MAGPIE_FLOW_BIG` |

`MAGPIE_OTEL_` alone is a prefix. The last two rows record implementation
interfaces. Do not expose them as general settings or forward arbitrary
environment variables to plugins.

## Import links

Parse `magpie://import?…` and the fragment of `https://usemagpie.ai/import#…`
locally. Add `moepie://import?…` as an alias. Preserve `import [-y] <link>`.
Preview the provider, hosts and models before saving unless the user explicitly
confirms via `-y`. Never log the link. Source: `internal/provider/importurl.go`.

| Parameter | Meaning |
| --- | --- |
| `preset`, `region` | Take endpoints from the preset and selected region. Reject unknown regions and `google-vertex`, which needs the user's own project. |
| `name`, `id` | Name is required without a preset. Derive a slug if a custom provider has no ID. Reserve `magpie` and avoid collisions with subscriptions. Limit the name to 80 UTF-8 bytes at a character boundary. |
| `key` | Optional single key, up to 4096 bytes, without control characters. Prompt when missing. |
| `chat`, `responses`, `anthropic`, `gemini` | Require at least one base URL without a preset. Chat and Responses use `/v1`, Anthropic the root, Gemini `/v1beta`. Require HTTPS except for localhost, `.local`, loopback or private IPs. Reject user info, queries and fragments. |
| `models` | Comma-separated model IDs, up to 200 nonempty entries |
| `catalog` | models.dev provider ID for names and capabilities |
| `website`, `keys` | HTTPS home and API-key page URLs without user info |
| `icon` | Public HTTPS image without user info or fragment, at most 1 MB. Fetch only after confirmation. |

## Dependencies on usemagpie.ai

An upgrade must work without reaching the upstream site. The fork's code and
its inherited help text differ in several places.

| Reference use | Upgrade requirement |
| --- | --- |
| `internal/iconproxy`, provider icons and library icons | Replace the default `/api/icon` relay with local retrieval. Honor `MAGPIE_ICON_PROXY` when configured. Avoid requests to the old favicon URL for built-in MCP entries. |
| `internal/gui` website, help, plugin docs, translations, installer examples and routing share cards | Keep optional links separate from startup, import, install and update logic. Parse import fragments offline. |
| `internal/gateway/omarchy.go` | The site and its `www` origin can request a local theme. Keep this permission specific to Omarchy, including the `MAGPIE_SITE_ORIGIN` override. |
| `internal/gateway/image_mcp.go`, `internal/mcpauth`, `internal/library/market.go` | Preserve `usemagpie.ai/pending` and `usemagpie.ai/files` as metadata keys. OAuth `client_uri` and library site labels are metadata. They require no startup fetch. |
| `internal/update`, `internal/plugin/market.go`, `internal/provider/partners.go`, `internal/stats` | Releases and notes already use GitHub. The plugin registry is `magpie-community/plugins` on GitHub. Sponsored discovery defaults to off. The reference stats host is PostHog. None needs an upstream-site proxy. |

## Release files

`internal/update/update.go` and `internal/update/github.go` read GitHub releases
from `lingqiqi5211/moepie`. Preserve these exact asset names for the installed
updater. `<arch>` is `amd64` or `arm64`. `<os>` is `darwin`, `windows` or `linux`.

| File | Contract |
| --- | --- |
| `moepie-darwin-<arch>.zip` | Unpacks to `moepie.app`, passes `codesign --verify` and has the signing team of the app it replaces |
| `moepie-windows-<arch>.exe`, `moepie-linux-<arch>` | Single replaceable desktop executable |
| `moepie-cli-<os>-<arch>` (append `.exe` on Windows) | Single replaceable terminal executable |
| `SHA256SUMS` | One SHA-256 hex digest and filename per line for every asset. The old reader accepts an optional `*` before the name and reads at most 1 MiB. |

Mark every preview as a GitHub prerelease so 0.1.x skips it. Verify an actual
upgrade from 0.1.x before shipping a stable release.

## Commands and plugins

Preserve 0.1.x command names, arguments and exit codes. Keep
`@magpie-community/*` provider, tool and middleware packages, the
`package.json` `magpie.agent` entry and standalone `*.agent.js` discovery.
Keep `magpie-bun` as the plugin host's cached executable name for proxy
process rules. The [built-in module switches](management.md#built-in-module-switches)
are separate from extension installation.

## Deprecated

Nothing yet.
