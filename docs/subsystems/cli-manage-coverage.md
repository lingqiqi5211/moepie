# Management commands, 0.1.17 to 0.2.0

This is the implementation and test map for T12b, based on `internal/cli` at
`53919f2f82`. Destinations are relative to `crates/moepie-cli/src/management/`.
It records scope, including pending work. A destination alone does not imply
that the command has shipped. `main.go` returns 0 on success and 1 on command
errors (including failed probes). `help_cli.go` intercepts `-h`, `--help`
anywhere and `help` immediately after a command before IO. T12a owns that
interception, direct link dispatch and redaction of parser errors.

| Old command and aliases | Arguments | Exit | Destination |
| --- | --- | --- | --- |
| `providers`, `presets` | none | 0/1 | providers.rs |
| `provider` | id | 0/1 | providers.rs |
| `provider add`, `set` | preset [key] [k=v …] or name k=v …, set takes id k=v … | 0/1 | providers.rs, fields.rs |
| `provider key`, `icon` | id key, id picture-or-name | 0/1 | providers.rs |
| `provider fallback` | id [provider/model … or group/id … or none] | 0/1 | providers.rs |
| `provider rm`, `remove`, `delete`, `off`, `on`, `listed` | id, listed requires yes/no | 0/1 | providers.rs |
| `provider models`, `refresh`, `fetch` | id, models also takes ids, +id -id changes, all, none or best | 0/1 | providers.rs, network.rs |
| `provider test` | id [--as codex or claude-code] [model …] | 0/1 | network.rs |
| `provider refresh-every`, `auto-include` | id [duration or off], id [rules … or none] | 0/1 | fields.rs |
| `provider budget`, `budgets`, `queue` | id [day/week/month amount or off], id [length [seconds]] | 0/1 | fields.rs |
| `provider rpm`, `first-token`, `at-once`, `accounts-at-once` | id [n or off], at-once also takes default | 0/1 | fields.rs |
| `provider quota-rest`, `rest-cap` | id [duration, default, off], quota-rest also takes until HH:MM[+hh:mm] | 0/1 | fields.rs |
| `import` | [-y or --yes] magpie://import?… or https://usemagpie.ai/import#… | 0/1 | import.rs, core providers |
| `gateway-key`, `gateway-key list` | none | 0/1 | keys.rs |
| `gateway-key add`, `rotate`, `remove` | name [--key value or --key -], rotate/remove take id | 0/1 | keys.rs |
| `gateway-key move`, `models`, `accounts` | id place (from 1), id [all or scoped identifiers …] | 0/1 | keys.rs |
| `gateway-key quotas`, `issuer` | id [on/off] | 0/1 | keys.rs |
| `gateway-key limit` | id [list, off, reset [n], remove n, [add] day/week/month/Nd/Nh [--tokens N] [--cost USD] [--cache-reads]] | 0/1 | limits.rs |
| `gateway-key issue` | --ttl duration [--name name] [--models csv] [--accounts csv] [--tokens n] [--cost usd] [--from id] [--json] | 0/1 | keys.rs |
| `gateway-key oidc` | [list], remove id, add --key id [--repo owner/name] [--owner o] [--ref r] [--environment e] [--claim k=v]… [--issuer url] [--audience aud] [--ttl duration] | 0/1 | oidc.rs (batch 2), shared core access::oidc owned by the management API |
| `models`, `sync` | [agent], sync takes no arguments | 0/1 | models.rs, network.rs (batch 2) |
| `model name/rename`, `efforts/effort/levels`, `context/ctx`, `output/max-output`, `wire/upstream`, `id`, `alias` | model [value or --reset], efforts also accepts off | 0/1 | models.rs (batch 2) |
| `model spec/specs-of` | model [--reset or --context/--ctx/--window n, --output/--max-output n, --vision/--images/--multimodal on/off, --reasoning/--efforts/--effort/--levels csv] | 0/1 | models.rs (batch 2) |
| `model price/cost`, `names/ls/list`, `prices`, `wires`, `ids`, `aliases`, `specs` | price takes model [rates [--tier threshold rates] or --reset], others list | 0/1 | models.rs (batch 2) |
| `model enable/disable`, `disabled/list-disabled`, `suffix/suffixes`, `compact/full-context` | model …, list, [agent] [mode], [on/off/size] respectively | 0/1 | models.rs (batch 2) |
| `visible` | [agent [csv, all, --only-picked or --show-new]] | 0/1 | models.rs (batch 2) |
| `groups`, `group [show]`, `group add/new`, `set/edit`, `rm/remove/delete` | list, id, name k=v …, id k=v …, id … | 0/1 | groups.rs (batch 2) |
| `group pick/use`, `copy/duplicate/dup/clone`, `template/templates/tpl`, `auto/found`, `restore/unhide` | id model, id [name], [kind [name]], [on/off/skip providers… or none], id | 0/1 | groups.rs (batch 2) |
| `group rule/rules` | group, add/new group words…, rm/remove/delete group n, mv/move group n to, classifier/classify group model | 0/1 | groups.rs (batch 2) |
| `provider pool` | id [--accounts csv [--for duration]] [--cap percent/off] [--stop on/off] [--careful on/off] | 0/1 | pool.rs (batch 2), subscription state T2-5 |
| `provider account-models/account-model`, `account-cap/account-caps`, `account-concurrency/account-limit`, `account-weight/account-weights` | id [account or key [ids/all, percent/off [--window name], n/off/default, weight/default]] | 0/1 | pool.rs (batch 2), subscription state T2-5 |
| `usage` | [--csv [--account name]] [today/day, 7d/week, 30d/month, all, --days n or --last duration] | 0/1 | usage.rs (batch 2) |
| `sessions`, `account/accounts`, `quota/quotas` | all forms | 1 pending support | T4-6 sessions, T2-5 subscription accounts and quotas |

`providers_cli.go` accepts `id name url/chat/openai responses address anthropic
gemini decide workspace project location credentials impersonate region/plan key
catalog models website keys balance balance.path balance.method balance.token
access.key access.secret models.url codex prompt additional-tools patience
user-agent/ua search compaction unmasked free context context.MODEL family/tag
routing/strategy icon header.NAME`. `gateway_keys_cli.go` accepts `accounts`
and custom `--key` values. Its parser rejects `--read-only` on both add and
issue despite the main help text. Never interpret an unknown switch as data.

## Test map

The first batch covers `providers_cli.go`, `gateway_keys_cli.go` and import.
`TestGatewayKeyListWithReadOnlyMigration` belongs to migration (T1-8). The
CLI only opens the selected 0.2 directory. Subscription discovery, signed-out
and moved-plugin messages belong to T2-5 and plugin integration. `help_cli.go`
interception is shared with T12a. The model, visibility, group, pool and usage
CLI tests follow their corresponding batch 2 rows above.
