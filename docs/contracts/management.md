# Management API contract

The [OpenAPI document](openapi.json) defines 51 management operations including
two [event streams](sse-events.md#management-events). All 51 currently have
`x-moepie-implemented: false`. The development CLI does not listen on port 3430.
See [the integration guide](../integrating.md) for the nine operations it serves.

## Choosing the backend

Use `x-moepie-listener` to choose the service and `x-moepie-scope` to choose the
machine. The management service uses port 3430 by default. Of its operations,
40 use `/api/v2/gateway` on the selected gateway's management service and 11 use
`/api/v2/local` on the user's machine. Changing gateways must leave the local
client, its credentials and its subscriptions alone. Use separate caches per
origin, scope and signed-in session. Never copy a local cookie to a remote host.

| Scope | Resources | Operations |
| --- | --- | ---: |
| Gateway | Status and restart | 2 |
| Gateway | Keys, policies and rotation | 5 |
| Gateway | Providers, credentials, options, probe, accounts and allowances | 18 |
| Gateway | Routing groups and attempts | 7 |
| Gateway | Usage, requests and request details | 3 |
| Gateway | Settings, modules and events | 5 |
| Local | Settings, modules and events | 5 |
| Local | Agents and library | 4 |
| Local | Sessions and messages | 2 |

The `webSession` cookie comes from the [web sign-in flow](public-compat.md#web-sign-in-and-paseo-moepie).
Authorize each request on its destination, including a reconnect. Check browser
origins on writes. A provider API key is never a management credential. Keep
legacy web routes and payloads separate from these versioned paths.

## Requests and replies

Use the operation ID and request and response types in the generated
[TypeScript definitions](../../web/src/api/openapi.ts). Encode each path ID as
one component. Use `application/json` for bodies except for event streams.
Successful reads and writes return 200 with the documented result. Deletion
returns 204 with no body. Collection reads take `limit` (1 to 200, default 50)
and an optional opaque `cursor`. Pass the previous page's `nextCursor` back to
the same collection. Stop on a missing or null cursor.

Errors carry `code`, `message`, `requestId` and an optional `field`. Handle
`invalid_input` (400), `unauthorized` (401), `forbidden` (403), `not_found`
(404), `conflict` (409), `precondition_failed` (412), `rate_limited` (429), `internal` (500) and
`unavailable` (503) by code. Never log a secret or echo a submitted value in
an error. Do not retry a write on an ambiguous transport failure.

## Editing a resource

Read `revision` from the provider, group, key or module state. Send that value
as a strong, quoted `If-Match` tag (e.g. `"r27"`) on replacement and deletion.
The same rule covers rotation, account changes, starting a login, submitting a
callback and credential changes. Use the parent provider's revision for accounts
and credentials. Compare and
write under one lock. Reject missing, wildcard or weak tags as invalid input.
Return 412 on mismatch. Reload the resource before editing again, including
after a change that returns no new revision. Never automatically overwrite a
concurrent edit. Settings patches use the body revision described below.

Copy `name`, `enabled`, `models`, `endpoints`, `preset` and non-secret `options`
from `Provider` into `ProviderInput`. Preserve unmanaged settings. A missing or
null `keys` retains credentials. An empty array clears them. To edit one key,
use `addCredential` with a write-only secret or `deleteCredential` with the
opaque ID from `credentials`. The same key value cannot be recovered by GET.

Only creation and rotation return `IssuedKey.secret`. Rotation invalidates the
old secret and retains the key ID, policy and usage. `ttlSeconds` on creation
sets `expiresAt` relative to issuance. Reject both together. Empty model or
account lists impose no extra scope restriction. Enforce both lists when set.
List results and events
exclude keys and recorded prompts. Request details may include bodies only when
both recording and access have been enabled. Local message reads require the
session reader's permission even when a session appears in a list.

## Signing in to a provider

Use an existing account ID or call `addAccount` and reload the provider. Call
`loginAccount` with `method` set to `browser` or `device`. For Codex, default to
browser on the desktop and loopback web pages and to device on remote pages.
Only the initiating web session may read or change this attempt. Bind its
`loginId` to the gateway, provider and target account. Keep challenges out of
logs, events, caches and account lists.

Omit `proxy` to inherit the account, provider or global setting in that order.
To choose explicitly, set `proxy.source` to `global`, `direct`, `provider`,
`account` (with `accountId` on this provider) or `custom` (with a write-only
`url`). Show only `proxyLabel`. Apply the choice to all server-side login
requests and save it only for the connected workspace. Reject a choice that
would overwrite a sibling workspace's proxy.

- Poll `accountLoginStatus` while `state` is `pending`. For device sign-in show
  `signInUrl` and the user-facing `deviceCode`. The server holds the polling
  secret and checks for approval until `expiresAt` (up to 15 minutes for Codex).
  Device sign-in opens no callback port.
- For browser sign-in, offer `signInUrl` and respect `linkOnly`. When
  `pasteCallback` is true, `submitAccountCallback` accepts a write-only
  `callbackUrl` from the browser, including on remote and Docker installations.
  Validate the expected redirect destination and OAuth state for this attempt
  and consume it once. Never fetch the pasted URL. A busy or reserved Codex
  port sets `callbackBlocked` and `callbackPort` (1455) and leaves paste available.
- `cancelAccountLogin` stops only this attempt and needs no provider revision.
  To switch method or proxy, cancel the pending attempt and start a new one
  with the same target and any unchanged proxy selection. Discard late replies
  from the previous attempt.
- Stop polling on `connected`, `failed`, `expired` or `canceled`. Clear the
  challenge on exit. Recheck the starting provider revision before saving,
  even after device approval. A concurrent edit must leave stored accounts
  unchanged. Reload the provider and use the returned `accountId` on success.

## Routing and usage

`RouteGroup.config` is a complete `GroupInput`. `strategy` includes `manual`
with `pick` as well as the ten automatic modes. Retain ordered rules and
members, `stays`, the three states of `sink` and the signed timeout values.
Zero inherits the default. A value of -1 disables the first-token deadline or
turns off the patience wait, respectively.

`usageTotals` and `listRequests` accept an inclusive `from` and exclusive `to`
(RFC 3339), plus exact filters for `providerId`, `model`, `app`, `agent`,
`accountId` and `keyId`. Combine filters with AND. With no bounds include all
retained rows. `groupBy` on `usageTotals` partitions the filtered totals by one
of those dimensions. Totals cover the whole selection. Pagination applies to
buckets or individual request rows. A null bucket value means unattributed.
`cacheWrite1h` is a subset of `cacheWrite`. Keep unknown cache tokens and calls
separate from misses. See the [parity checklist](management-coverage.md) for
which operations are defined and where later work belongs.

## Settings and provider forms

`SettingsForm` carries a revision, a flat JSON Schema 2020-12 object, current
non-secret values and the names of configured secrets. For example

```json
{
  "revision": "r1",
  "schema": {
    "type": "object",
    "additionalProperties": false,
    "required": ["enabled"],
    "x-moepie-order": ["enabled", "token"],
    "properties": {
      "enabled": {"type": "boolean", "title": "proxy.enabled", "default": false},
      "token": {"type": "string", "title": "proxy.token", "writeOnly": true, "maxLength": 256}
    }
  },
  "values": {"enabled": true},
  "configuredSecrets": ["token"]
}
```

`x-moepie-order` lists every property once. `required` contains only property
names. Titles are translation keys. Boolean fields may have a default, strings
may have an `enum`, `maxLength` or `writeOnly`, and integers and numbers have
inclusive `minimum` and `maximum` bounds. Render no scripts, markup, remote
schemas or executable instructions. A write-only field is always blank on read.

For either settings scope, send a `SettingsPatch` such as
`{"revision":"r1","set":{"enabled":false},"clear":["token"]}`. Keep omitted
fields, including secrets. Reject unknown fields, overlapping edits and results
that fail the schema. A schema or value change advances the revision. A stale
revision returns 409, requiring a fresh form before resubmission. Provider
options use the same form vocabulary with `ProviderInput.options` on write.

## Built-in module switches

`PUT /api/v2/{scope}/modules` replaces the preference for the addressed scope.
The wire format is `ModuleConfig`. A new installation starts with
`{"preset":"all","overrides":{}}`. An example with explicit overrides is

```json
{"preset":"essentials","overrides":{"usage":false,"sessions":true}}
```

The 14 IDs and the `Essential` flags come from `plugins/*/*.go` at `53919f2f82`.

| Enabled in `all` | Enabled in `essentials` |
| --- | --- |
| `budget`, `gateway`, `middleware`, `redact`, `rotation`, `routing`, `search`, `tools`, `usage` | Yes |
| `groups`, `library`, `otel`, `sessions`, `warmups` | No |

Apply the preset first. An omitted or null entry inherits it. A boolean overrides
it, including explicit `false`. Reject unknown IDs and presets. Both reads and
writes return `ModuleState` with `revision`, `config` and `heldOn`. An in-use module listed
in `heldOn` stays active until released, without changing the saved preference.
A module switch grants no permissions. The local and gateway stores are
independent. The runner for third-party packages has a separate [plugin host
contract](plugin-host-rpc.md).
