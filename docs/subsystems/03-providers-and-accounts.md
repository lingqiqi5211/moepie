# Providers and accounts

`moepie-core::providers::Catalog` reads the explicit file supplied to
[`serve --config`](../guide/cli.md). The JSON object has a `providers` array.
The current format is for testing Chat and Responses providers. The server reads it
once on startup, accepting UTF-8 with or without a byte order mark. Missing
or invalid files stop startup, and diagnostics omit
field values. Omitting the option starts with an empty catalog.

| Field | Meaning |
| --- | --- |
| `id` | Required unique provider ID, one path segment |
| `name` | Optional display name, defaults to `id` |
| `chat` | Chat base URL with version prefix. The gateway appends `/chat/completions`. |
| `responses` | Responses base URL with version prefix. The gateway appends `/responses`. |
| `models` | Array of unique upstream model names within this provider. Names may include slashes. |
| `key` | Optional bearer key with visible ASCII characters only. Empty or absent means no authorization header. |

Set at least one of `chat` and `responses`. Each configured URL must use
HTTPS or loopback HTTP and cannot contain user information, a query or a
fragment. With both endpoints present the gateway chooses the matching one.
With one, it [translates](protocol-ir.md) clients of the other protocol.
A failed request is never resubmitted to the other endpoint. Model discovery
lists just the configured protocols in `native_endpoints`.

IDs and model names cannot have whitespace, control characters, empty segments,
`.` or `..` segments. A qualified ID takes precedence over a matching bare
name. If several providers advertise the same bare name, the first in the
array wins. Discovery returns the qualified IDs without credentials or base URLs.
Percent-encode reserved characters such as `?` and `#` in model lookup URLs.

Keep this file private. Unknown fields are rejected. The CLI does not scan or
update a legacy data directory. Multiple keys per provider, account tokens,
quotas and automatic model discovery are pending. The plugin host owns provider
plugins.
