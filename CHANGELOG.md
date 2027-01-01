# Changelog

## 0.2.0 (unreleased)

A rewrite. 0.1.x data is upgraded in place, after a full copy is kept.

### Fixed

- Claude Code subscription replies now include tool usage reported on an
  earlier line of the same message when the tool call omits it.

### Removed

| Removed | Use instead |
| --- | --- |
| The hourly mover of the 13 retired built-in subscriptions | Their community plugins; accounts not moved yet are moved once, on upgrade |
| Partner and sponsor slots, plugin marketplace promotions, the Windows self-installer | — |
| Omarchy theme | The light and dark themes |
| Custom window buttons, scrollbars and drop-downs | The system's own |
| The web panel's `GET /api/providers` and `POST /api/login/{switch,on,off}` routes | List accounts with `GET /v1/magpie/accounts` on the gateway. Pass an account's `pin` in `X-Magpie-Account` to select it for one request. See [the upgrade guide](docs/guide/upgrade-0.1-to-0.2.md#update-clients-that-select-an-account). |
| `heap`, `cpu` and `goroutines` commands | Diagnostics for the new runtime |
| OpenCode Zen free models, off by default: OpenCode refused the request made to check them | Paid Zen models, or another provider |
| Anonymous usage counting | Nothing; 0.2.0 sends no usage statistics |
