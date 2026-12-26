# Changelog

## 0.2.0 (unreleased)

A rewrite. 0.1.x data is upgraded in place, after a full copy is kept.

### Removed

| Removed | Use instead |
| --- | --- |
| The hourly mover of the 13 retired built-in subscriptions | Their community plugins; accounts not moved yet are moved once, on upgrade |
| Partner and sponsor slots, plugin marketplace promotions, the Windows self-installer | — |
| Omarchy theme | The light and dark themes |
| Custom window buttons, scrollbars and drop-downs | The system's own |
| The window's private `/api/*` routes | The documented management API; routes known to be used by others are kept |
| `heap`, `cpu` and `goroutines` commands | Diagnostics for the new runtime |
| OpenCode Zen free models, off by default: OpenCode refused the request made to check them | Paid Zen models, or another provider |
| Anonymous usage counting | Nothing; 0.2.0 sends no usage statistics |
