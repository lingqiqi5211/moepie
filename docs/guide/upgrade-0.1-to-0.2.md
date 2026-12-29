# Upgrade from 0.1 to 0.2

## Check which folder will open

An empty `data` folder beside the program still selects portable mode outside
shared locations, even if you have an installed copy with its own settings.
Startup and migration select the same folder. An explicit `moepie-data.json`
selection or `.portable` marker takes precedence. Complete an interrupted
folder move before upgrading.

**A change from 0.1.17 affects nonempty folders.** If the adjacent `data`
contains no recognized Moepie files, the gateway warns and uses the installed
location. This protects folders that belong to other applications. To select
such a folder intentionally, put a `.portable` file beside the executable.
The extra checks for shared locations such as Downloads, Desktop and Documents
still apply. An installed `magpie` tree remains discoverable.

Each user account has one gateway service and one login startup entry.
Uninstalling a portable copy also removes both entries for that account.

Login environments can differ from a terminal. Check any directory warning
from `autostart on` or `daemon install`, especially if your terminal exports
`XDG_CONFIG_HOME`.

See [command reference](cli.md) for the current migration restrictions and
[the changelog](../../CHANGELOG.md) for removals.

## Update clients that select an account

Version 0.2 drops the web routes `GET /api/providers` and
`POST /api/login/{switch,on,off}` on port `3430`. Use `GET /v1/magpie/accounts`
on the gateway (default port `3425`) to list accounts and API keys, including
those without quota reports. Append `?provider=ID&models=1` for model IDs or
`?models=full` for details. Treat `id` and `pin` as opaque strings.

To use one account for a request, copy its `pin` into `X-Magpie-Account`.
This leaves the default login and the account's enabled state unchanged.
There is no public HTTP operation to switch the default login or toggle an
account. Web sign-in and the `paseo-moepie` client update are separate work.

Existing read-only gateway keys can read the list. A key with model, account
or spending limits needs permission to read quotas and sees only its scope.
See [public compatibility](../contracts/public-compat.md#account-discovery-and-selection-in-02)
for the restrictions on testing a stopped account.

## Manage providers and keys from the terminal

Run `moepie serve` to initialize the selected folder before using management
commands. They require existing 0.2 files. If a concurrent editor changes the
same record, read it again before retrying the change.

- `provider set ID name=...` changes the display name. Changing `id=` must
  wait for coordinated updates to agent files, groups and key scopes. For now,
  create a provider, update its references and then remove the old provider.
  Removing or disabling a provider does not rewrite agent files yet.
- Provider details show masked credentials and endpoint origins. Command
  summaries use plain text and tab-separated columns. Errors omit supplied
  arguments, credential paths and upstream response bodies. Use `-` in place
  of the secret in `provider key ID -`, `key=-` or `gateway-key add NAME --key -`
  to read one line from stdin. Save the secret when you create, issue or
  rotate a gateway key. A later listing shows only a masked value.
- `gateway-key add` and `gateway-key issue` still reject `--read-only`. The
  0.1.17 help advertised this unsupported flag. It has been removed from help.
- Both `magpie://` and `moepie://` import links work. The HTTPS wrapper must
  have the exact `usemagpie.ai` host, `/import` path, no user information and
  no port. The preview is local. Importing an existing ID replaces that
  provider including its credentials. Confirm interactively or pass `-y`.
  Imported icon URLs are never fetched. After saving, both add and import try
  to fetch models from the provider for up to 15 seconds. A failed fetch
  leaves the saved provider in place. Retry with `provider refresh ID`.
- `provider test --as claude-code` requires a Messages relay with an active
  provider key. It can reuse compatible Claude Code headers saved in the 0.1
  `client-shapes.json` after filtering them. If the sample is missing, send a
  Claude Code request through the gateway before retrying. Codex simulation
  uses built-in client defaults. Provider refresh saves any change in model
  selection before publishing the cache. A cache error can leave the new
  selection in place.
- `gateway-key oidc list` shows the reason an invalid rule cannot be used.
  Copy its full `@` identifier to `gateway-key oidc remove` to delete it. The
  identifier expires whenever the rule file changes. List the rules again
  before removing another invalid entry. Valid rules keep their original IDs.
- Set provider budgets in USD until a learned exchange rate is available.
  Currency retrieval belongs to the exchange-rate work in T3. With `cny`
  selected, `usage` estimates amounts at 7.2 CNY per USD and warns on stderr.
  CSV amounts stay in USD.

## Model and routing settings

- `model id PROVIDER/MODEL` and `model ids` show existing local IDs. Changing
  or resetting a local ID and changing `group set ID id=...` are unavailable
  until all references can be moved together. Editing a display name leaves
  the ID unchanged.
- `model spec` validates the entire edit, then saves output, vision and
  reasoning in gateway settings before saving context on the provider. If the
  second write fails, the error lists the fields that were saved. Retry the
  context change after resolving the provider error.
- `visible` lists existing restrictions. Agent-specific `visible`, `models`
  and `model suffix` require the T4 Agent registry. Global suffix settings
  still apply. Subscription account pools, caps and weights require T2.
  Use `provider account-models` and `provider account-concurrency` for API
  keys, selecting a key by its stable ID or display label.
- `model alias` changes the model label used for usage totals. The original
  model still determines routing, billing and CSV rows. Lists and command
  confirmations use shorter text and omit terminal styling.
