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

Login environments can differ from a terminal. Check any directory warning
from `autostart on` or `daemon install`, especially if your terminal exports
`XDG_CONFIG_HOME`.

See [command reference](cli.md) for the current migration restrictions and
[the changelog](../../CHANGELOG.md) for removals.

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
- `provider test --as claude-code` exits with an error until the gateway can
  capture sanitized client headers. It will not read 0.1 client data.
- `gateway-key oidc list` shows the reason an invalid rule cannot be used.
  Copy its full `@` identifier to `gateway-key oidc remove` to delete it. The
  identifier expires whenever the rule file changes. List the rules again
  before removing another invalid entry. Valid rules keep their original IDs.
- Set provider budgets in USD until a learned exchange rate is available.
  Currency retrieval belongs to the exchange-rate work in T3.
