# Data directory

> 0.2.0 does not read or write it yet. The locations are those of 0.1.x and don't change.

| Data | Standard | Portable |
| --- | --- | --- |
| Configuration, accounts, plugins, ledger | `$XDG_CONFIG_HOME/moepie`, otherwise `~/.config/moepie` | `data/` beside the executable |
| Caches | `$XDG_CACHE_HOME/moepie`, otherwise `~/.cache/moepie` | `data/cache/` |

- On macOS, "beside the executable" is beside the app bundle.
- `moepie-data.json` beside the executable says which one is in use.
- 0.1.x also upgrades from `~/.config/magpie`; 0.2.0 has to accept it too.
- 0.2.0 upgrades a 0.1.x directory in place, following R-COMPAT-02.
