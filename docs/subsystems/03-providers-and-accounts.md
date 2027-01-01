# Providers and accounts

## Explicit gateway test configuration

`moepie_core::providers::Catalog` reads the explicit file supplied to
[`serve --config`](../guide/cli.md). The JSON object has a `providers` array.
The server reads this test configuration
once on startup, accepting UTF-8 with or without a byte order mark. Missing
or invalid files stop startup, and diagnostics omit
field values. Omitting the option starts with an empty catalog.

| Field | Meaning |
| --- | --- |
| `id` | Required unique provider ID, one path segment |
| `name` | Optional display name, defaults to `id` |
| `chat` | Chat base URL with version prefix. The gateway appends `/chat/completions`. |
| `responses` | Responses base URL with version prefix. The gateway appends `/responses`. |
| `anthropic` | Messages base URL. The gateway appends `/v1/messages`. |
| `models` | Array of unique upstream model names within this provider. Names may include slashes. |
| `key` | Optional bearer key with visible ASCII characters only. Empty or absent means no authorization header. |

Set at least one protocol base. Each configured URL must use
HTTPS or loopback HTTP and cannot contain user information, a query or a
fragment. The gateway prefers a matching endpoint. With only one, it
[translates](protocol-ir.md) requests from the other protocols.
A failed request is never resubmitted to the other endpoint. Model discovery
lists just the configured protocols in `native_endpoints`.

IDs and model names cannot have whitespace, control characters, empty segments,
`.` or `..` segments. A qualified ID takes precedence over a matching bare
name. If several providers advertise the same bare name, the first in the
array wins. Discovery returns the qualified IDs without credentials or base URLs.
Percent-encode reserved characters such as `?` and `#` in model lookup URLs.

Keep this file private. Unknown fields are rejected. The CLI does not scan or
update a legacy data directory.

## Private provider file, version 1

`moepie_core::providers::ProviderFile` manages a separate UTF-8 JSON file.
The library takes a path from its caller. Batch 7 will select the path and
schedule reloads. `serve --config` still uses the format above.

```json
{
  "version": 1,
  "providers": [{
    "id": "east", "name": "East", "enabled": true, "preset": "volcengine",
    "endpoints": {
      "chat": "https://example.invalid/api/v3",
      "responses": "https://example.invalid/api/v3",
      "anthropic": "https://example.invalid/anthropic",
      "gemini": "https://example.invalid/v1beta"
    },
    "models": ["demo", "lab/demo"],
    "keys": [
      {"id":"k1", "label":"Primary", "secret":"example-one", "enabled":true,
       "weight":2, "models":["demo"], "proxy":"direct", "maxConcurrency":0},
      {"id":"k2", "label":"Reserve", "secret":"example-two", "enabled":false,
       "offUntil":"2027-01-01T00:00:00Z", "protocol":"chat", "plan":"coding"}
    ],
    "headers": {"X-Thread":"${threadId}"},
    "extraBody": {"!temperature":0.2, "metadata":{"session":"${sessionId}"}},
    "proxy": "http://127.0.0.1:8080",
    "options": {"firstTokenSeconds":30, "patienceSeconds":-1, "passUserAgent":true},
    "routing": {"queueWait":8}, "discovery": {"pickedFrom":["demo", "lab/demo"]}
  }]
}
```

**Every new schema field requires a `version` bump.** A misspelling of an
on/off switch or limit must never silently select a default. The envelope,
provider, endpoint, key and option records reject unknown fields. The named
maps below are open by design. An edit preserves their JSON values, including
large numbers and nested objects. Check the envelope before interpreting any
provider fields. A newer version returns `NewerVersion` (written by a newer
version), even if the provider layout has changed. Refuse all writes, leave
that file in place and make no backup of it.

`ProviderSet::parse` accepts a UTF-8 BOM. Use `ProviderError::kind()` to
classify failures and `field()` for a path such as
`providers[2].keys[0].enabeld`. Indices start at zero. Diagnostics discard
values. For ordinary field names the path includes the spelling from the
file. Dynamic map keys and names that are unsafe to print may be private.
Use the containing field and a sorted entry index or source position in those
cases. Never log raw deserializer errors.

### Reading, editing and recovery

- Call `ProviderFile::create` only for explicit first use. `open` and
  `ProviderStore::reload` read the selected file, including edits made outside
  this process. Missing files and read failures return errors. Neither operation
  creates an empty set. On failure keep the last `snapshot()` and report the
  error. Without a valid snapshot, refuse service.
- For malformed or invalid input, copy the bytes to a private sibling
  `.bad-1` through `.bad-100`. Keep the original **at its path** so the next
  start also sees the error. Identical bytes reuse a slot. Exhaustion or a
  failed copy returns `Backup`. Repair the original and call `reload` again.
- `insert`, `update` and `delete` reread the current file under the same
  cross-process lock as `reload`. An edit checks the provider revision under
  that lock. A stale edit returns `Conflict`. The closure must do only local
  work. Before replacing the file the store checks the original bytes again
  to catch independent edits. External writers need the same `.lock` for a
  guarantee across the final check and rename.
- Keep the previous valid bytes in `.bak` before a changed write. Use
  `fs_store::write_atomic` with `Access::Private` for the file and all copies
  (0600 on Unix). Publish only after success. Requests can hold an
  `Arc<ProviderSet>` throughout. Run blocking store operations off the async
  executor. A snapshot does no file IO.

### Callers

`ProviderSettings::new` and `from_preset` produce drafts. Set resource URLs
before saving. `presets()` loads the [embedded tables](../../configs/presets.toml)
once. `select` resolves an old ID or explicit region, including its own links
and catalog. Resource, runtime, Mantle and gateway defaults fill missing
protocol bases. A saved custom URL can remain usable without a known preset.
There is no partner feed or placement. Batch 4b owns catalogs and model
preferences.

`Preset::at_address` creates a local draft. `ProviderSettings::at_address`
changes all configured protocol and decision origins together. Local classifiers
come from service capability feeds. LM Studio uses the ordinary model list.
Use `Listing::endpoint_probes` and `decision_probe` with a completed snapshot.
The caller chooses a key and handles the response.

Remote magpie uses HTTP for bare hosts. Chat, Responses and System One use
`/v1` under the same root as Messages. Use `send_remote` for peer requests.
It checks the origin before adding `x-api-key` and disables redirects. A proxy
can supply its own `Authorization` value. Discovery asks for media, decision
models and prices in one list. The host drives `Schedule::list_due`, refreshes
`LiveCache`, applies pick changes and publishes a new snapshot.

For `google-vertex`, set `discovery.vertex` to an object with `project` and
optional `location` (default `global`), `credentials` (a file path) and
`impersonate` (a service account). Version 1 rejects API keys. Use
`ProviderSettings::vertex` for normalized settings, `Vertex::request` for the
upstream request and `VertexClient::send` for authorization and dispatch.
Share the client across requests. It selects the configured file, then
`GOOGLE_APPLICATION_CREDENTIALS`, then gcloud's application default credentials.
A missing selected file is an error. Access tokens stay in memory. Inference
requests must match the configured project, location and allowed path. Token
exchanges use fixed Google endpoints. Neither client follows redirects.

When a key selects another region, use that region's official addresses if
the configured host and port belong to **any** region of the preset. Compare
without the scheme, even on a custom path. A mirror keeps its own origin
and takes the selected region's paths. Unlike 0.1.17, an unrecognized path
on a custom host still stays on that host. A root base has no trailing slash.

Version 1 also keeps a supplied Responses base when completing Azure URLs,
normalizes Mantle hosts to lowercase and never synthesizes a hostless Gemini
base such as `/v1`. It rejects unresolved `{WorkspaceId}` and query parameters
on stored bases. Resource and Gemini request URLs can first be reduced to a
base without their request parameters. Batch 8 must isolate or repair invalid
legacy addresses during import so one record cannot block all providers.

The [F2 management contract](../contracts/management.md) uses `ProviderInput::parse`
and `apply` for replacements and `CredentialInput::parse` for individual additions.
Return `view(now)` and `options_form()` only. A credential reference contains
just the stable ID and label. Never return a private record, its `generation`,
headers, body, proxy or raw key. Only the five typed `options` are public form
values. The form and the provider share a revision covering the schema and
the whole private record. Writes use a fresh random generation to distinguish
delete and recreate. Omitted or null `keys` retain credentials. `[]` clears
them. Resubmitted values retain their own metadata. Use `replace_key` to
rotate one secret while retaining the ID. Account references stay empty until
Phase 2 supplies the account service.

Check `enabled` independently of `ready(now)`. A file may hold a draft with
no keys, including one cleared through F2. Such a provider reports ready only
for a key-optional preset or when every configured host is local or on a
private network, including link-local and carrier-grade NAT. Version 1 parses
host names and treats `localhost.invalid` as an external address. The old
`keyOptional` checked the first host and matched some names by prefix. This
is a configuration status. It does not change the running gateway. Project
credentials and subscription sign-ins need their own readiness checks.

Iterate `enabled_keys(now)` in stored order. The first key must be enabled
if there are any. `set_key_order`
requires a complete permutation. `use_key` explicitly enables and promotes.
Single-key stops and removals protect the last enabled key. Timed stops use
RFC 3339. An unreadable deadline on a stopped key counts as due, as in 0.1.17.
`wake_keys` can persist that state. Use `endpoints_for`, `proxy_for` and
`effective_weight` for a selected key. Batch 5 owns actual routing, limits,
model eligibility, fallback and rotation.

`request_headers` and `with_extra_body` expand `${sessionId}`, `${threadId}`
(falling back to session) and `${subagentId}` in values once. Header expansion
strips control characters from IDs. Extra fields fill missing top-level names.
A leading `!` replaces an existing value. Model, stream, conversation, system
instructions and tools are protected. Bodies without changes keep their bytes.
The library makes no requests.

### Provider integration points for batch 4c

- `Preset::at_address(&self, address: &str) -> Result<ProviderSettings, ProviderError>`
  creates a local draft. `ProviderSettings::at_address(&mut self, address: &str)`
  updates a draft or a stored record inside `ProviderStore::update`.
- `providers::vertex::Vertex` maps to the private `discovery.vertex` object.
  `ProviderSettings::vertex()` will return validated project settings.
  `Vertex::request` will build the model URL and body. `VertexClient::send`
  will own authorization and transport so a signed request cannot be redirected.
- Remote and local discovery will use `Fetcher::fetch`, `LiveCache`,
  `Schedule::list_due` and `Refresh::apply`. Resolve classifiers through
  `Listing::decision` and consult `Entry::model.apis` for conversation requests.

### 0.1.17 field destinations

Batch 8 owns import and rollback. The table lists storage destinations, including
settings that 4a carries without executing them. Map entries retain their old
spelling unless indicated. Keep old fingerprint-to-ID associations for usage
history. Never expose imported map contents through an F2 options form.
The file accepts previously stored IDs such as `b.ai` and `auto`. Batch 7
must distinguish existing IDs from new names and enforce reservations for
new providers, including `auto` and subscription IDs. `group` and `magpie`
are reserved in the file itself.

| Version 1 destination | Old fields and interpretation |
| --- | --- |
| `providers[]` | Preserve addition order, `id`, `name`, `preset`, `models` and `enabled = !off`. Account-only picks can set `accountOnly` without any URL. |
| `endpoints`, `decide`, `baseAPI` | Move `chat`, `responses`, `anthropic`, `gemini` under `endpoints`. Keep the decision URL and editor selection separate. |
| `keys[]` | First `key`, `keyName`, `keyProtocol`, `keyWeight`, `keyPlan`, then each old `keys[]` entry. Generate independent IDs. Map `key` to `secret`, `name` to `label`, `off` to inverse `enabled`. Keep `offUntil`, `protocol`, `weight` (0 means 1) and `plan` (region ID). |
| `keys[].models`, `.proxy`, `.maxConcurrency` | Join `accountModels`, `accountProxies`, `accountConcurrency` by old key fingerprint. Omission inherits. Explicit concurrency 0 removes the limit. Keep unmatched and subscription entries in `accounts`. |
| `proxy`, `authHeader`, `headers`, `extraBody` | Preserve provider-level proxy (`direct` bypasses inheritance), authentication choice, custom headers and JSON overlay. |
| `options` | `firstToken` → `firstTokenSeconds` (0–600), `patience` → `patienceSeconds` (−1–240). Zero follows the default. −1 disables patience. Keep `passUserAgent`, `nativeCompaction`, `pinUpstream`. |
| `discovery` | `modelsURL`, `noModels`, `bestInFamily`, `pickedFrom`, `delisted`, `refreshEvery`, `autoInclude`, `unlisted`, `hiddenDrawers`, `contexts`, `family`, `catalog` (4b). `vertex` belongs to 4c. |
| `routing` | `fallback`, `routing`, `sink`, `affinity`, `maxConcurrency`, `maxAccounts`, `queueLimit`, `queueWait`, `maxRPM`, `quotaRest`, `quotaResetAt`, `restCap`, `limitRestOff` (5). |
| `billing` | `priceRate`, `countFree`, `rateWindows`, `budgets`, `accountCaps`, `accountWindowCaps`, `capStop`, `capCareful` (6b and subscription limits). |
| `accounts` | `accessKeyID`, `secretAccessKey`, `balanceURL`, `balancePath`, `balanceMethod`, `balanceToken`, `zhipuTeam`, `accountNames`, `accountWeights`, `accountModes`, `keepLogin`, `keepLoginAs`, `switchOnly`, `defaultMode`, `hidden`, `quiet`, `tucked` (Phase 2). |
| `transport` | `searches`, `codexAsSent`, `promptAsWritten`, `additionalTools`, `additionalToolsOff`, `unredacted`, `insecureTLS`. These are private preferences. Storage never grants a TLS or masking exemption. |
| `display` | `icon`, `iconFrom`, `website`, `keysUrl`, `thisDevice`, `syncLocal` for presentation and sync. |
| `history` | `was`, `gave` for attribution after renames. The store keeps provider IDs fixed during ordinary edits. |

The old file also contains non-provider records. Migrate `groups`, `groupOrder`,
`noAutoGroups` and `autoGroupSkip` with routing, `searches` with search tools,
`order` with provider display order, `deleted` with usage history and `pluginLeft`
with plugins. `iconUrl` was import-only. `Account` and the selected key view
were derived. Retired subscription accounts need a one-time plugin conversion
in batch 8. Do not reinstate the periodic migration, partner promotions or
anonymous statistics. See [Go test coverage](providers-coverage.md) for exact
assertions, deliberate differences and remaining work.

## Reading and refreshing the model catalog

`moepie_core::catalog` builds a generation from a `ProviderSet`, `Preferences`,
`Metadata`, successful `Live` lists keyed by provider ID and a timestamp.
`Snapshot::build_shared` returns the directory and the same `Arc<Metadata>` for
pricing. Prepare both on a worker and publish them together. Retain the previous
generation when an input fails. Holding an `Arc<Snapshot>` across a request gives
consistent lookup, display, key membership and ordering without file or network
access. The host owns startup, periodic tasks and publication. The existing
`providers::Catalog` and gateway entry points are unchanged.

1. Load `MetadataCache` from a private cache root. An unreadable or absent
   vendor database falls back to `configs/api.json.gz`, copied byte for byte
   from `internal/catalog/bundled/api.json.gz` at `53919f2f82`. The online
   `api.json` replaces the vendor database only after validation. Its sibling
   `models.json` supplies missing lab facts. A failed lab update retains the
   previous labs. Lab facts alone never establish a price or an offering.
2. Use one `LiveCache` per provider. Supply an `Outbound` policy for each URL
   including fallback paths. The worker checks response limits, pagination
   and usable IDs before committing. `Outbound` denies redirects by default.
   When the transport opts in, each vendor list GET may follow up to nine
   [same-origin redirects](catalog-coverage.md#vendor-list-redirects).
   Fixed endpoints, peer lists, public metadata and local discovery still
   use a single exchange. A list has an eight-second deadline by default,
   Kilo has ten seconds and a provider
   refresh has one minute. A partial outage retains the last rows for the
   affected key or endpoint. Failed and empty refreshes leave the file alone.
   `StateFile` serializes commits. Older timestamps cannot replace newer ones.
3. `Schedule` checks scheduled lists after 30 seconds and then each minute.
   Configured intervals start at ten minutes. OpenCode defaults to six hours.
   Explicit off wins. Failures retry after the shorter of 15 minutes and the
   configured interval. Check initial account and missing decision facts every
   15 seconds with a one-minute retry. A normal metadata check runs hourly for
   a daily update. Missing facts use six hours. Metadata failures back off from
   two minutes to one hour. `Refresh::apply` requires the original revision for
   base repair, learned authentication, returning picks and auto-inclusion.
4. Live rows take precedence. Provider catalogs fill missing facts. Static
   plans use their own lists. Azure uses deployment names. The management
   `Listing` separates available, newest, exposed, media and decision rows.
   `Snapshot::models` publishes ready, enabled, listed conversation entries in
   provider order. `lookup` uses a qualified ID. `resolve` tries that first and
   then the first matching bare ID. `Listing::serves` checks observed membership
   and explicit picks. Key health, rotation and routing remain caller decisions.

## F7 settings projection

The legacy JSON spelling is also the serialized spelling of each `Preferences`
field. The host supplies this projection and retains other settings separately.
Model maps use `provider/local-id`. A present empty agent selection means none.
The settings editor, plugin pickers and gateway must consume the fields assigned
below when those surfaces are integrated.

| 0.1.17 setting | Rust field | Effect |
| --- | --- | --- |
| `modelNames` | `model_names` | Replace the display name only. |
| `modelEfforts` | `model_efforts` | Narrow known levels in their original order or supply missing levels. |
| `modelReasonless` | `model_reasonless` | Clear reasoning, levels, always-on and default effort. |
| `modelImages` | `model_images` | Override image input, including explicit false. |
| `modelPrices` | `model_prices` | USD per million, exact key before provider wildcard and global model wildcard. |
| `modelOutputs` | `model_outputs` | Reply cap, with provider wildcard. Published output also respects context. |
| `modelCompacts` | `model_compacts` | Per-model compaction threshold, then provider wildcard. |
| `modelWires` | `model_wires` | Exact wire substitution uses the local ID. A provider pattern uses the original ID. |
| `modelIDs` | `model_ids` | Local ID to upstream ID, including shadowing and per-key membership. |
| `modelAPIs` | `model_apis` | Prefer an available API on a multi-protocol provider. |
| `modelSameAs` | `model_same_as` | Canonical equivalence, missing facts and fallback maker price. |
| `modelKinds` | `model_kinds` | Mark image and video entries for eligible providers. |
| `defaultModelLimit` | `default_model_limit` | Bound implicit picks, default 24, zero unlimited. |
| `visible` | `visible` | Restrict providers or families by agent. |
| `disabledModels` | `disabled_models` | Exclude matching qualified, raw or leaf IDs before publication. |
| `hiddenModels` | `hidden_models` | Hide selected IDs for an agent without an explicit allowlist. |
| `pickedModels` | `picked_models` | Replace the agent denylist with an allowlist. |
| `orderedModels` | `ordered_models` | Stable agent order. New entries follow their last placed sibling. |
| `ownModelsHidden` | `own_models_hidden` | Agents whose pickers hide their own models, consumed by the picker. |
| `agentEfforts` | `agent_efforts` | Default reasoning request by agent, consumed at dispatch. |
| `fastPicks` | `fast_picks` | Requested fast tier per agent and model, consumed at dispatch. |
| `ultraPicks` | `ultra_picks` | Ultrafast subset of fast picks, consumed at dispatch. |
| `plainNames` | `plain_names` | Omit the provider on unique labels. |
| `plainOwnNames` | `plain_own_names` | Omit it only for unique user labels. |
| `providerFirst` | `provider_first` | Put the provider before the model name. |
| `idNames` | `id_names` | Prefer qualified IDs, retaining unique custom labels. |
| `agentSuffix` | `agent_suffix` | Per-agent label mode takes precedence. |
| `bareModelIDs` | `bare_model_ids` | Gateway option to append `bare_entries` for already visible rows. |
| `compactAt` | `compact_at` | Global threshold suppresses the implicit context threshold. |
| `fullContext` | `full_context` | Pass through the full-context preference to the request owner. |
| `contexts` | `ProviderSettings.discovery` → `Discovery.contexts` | Local ID wins over `*`. Only the wildcard is capped at the known window. |

The ledger adapter in `catalog/tariff.rs` implements `pricing::PriceLookup`.
Build `PriceBook` with the shared metadata, configuration, preferences, snapshot
and an explicit local time zone. Historical lookup resolves `history.was` only
when the original ID is unused. Provider markups apply to sourced prices and the
first applicable rate window also applies to overrides. `offered_price` includes
current free offers. Unknown and zero remain distinct. The ledger computes the
charge from the returned tiers, cache rates and peak marker. See the
[catalog test map](catalog-coverage.md) for verification boundaries.
