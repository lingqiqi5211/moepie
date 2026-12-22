# Public compatibility

What programs outside this repository rely on. 0.2.0 has to keep every entry;
none is implemented yet. "0.1.x" means `main` at `53919f2f82`. The list is not
complete: the environment variables, import link parameters and settings fields
still have to be enumerated.

## Network

| What | Contract |
| --- | --- |
| Gateway address | `127.0.0.1:3425` |
| Web UI address | port `3430` |
| Placeholder key | `magpie`; `magpie-<app-id>` names the app in usage |
| Model routes | those of 0.1.x, with and without `/v1` |
| `/v1/magpie/*`, `/me`, `GET /api/hello` | as in 0.1.x |
| Web UI sign-in | `GET /?k=<key>` answers with the session cookie |
| `GET /api/providers`, `POST /api/login/{switch,on,off}` | on the web UI port; used by paseo-moepie |

## Files in the data directory

Written atomically in the 0.1.x format. They are output for others, not where
0.2.0 keeps its state.

| File | Contract |
| --- | --- |
| `web-page.json` | `mode`, `port` and `key`; mode 0600 |
| `settings.json` | at least `port`, `lang`, `agentsHidden`, `trayUsages`, `trayUsage` |
| `quotas.json` | the 0.1.x quota snapshot, kept up to date |
| `moepie-data.json` | the pointer of a portable install, beside the executable |

## Release files

The 0.1.x updater looks for these names. Without them its users can't upgrade.
`<arch>` is `amd64` or `arm64`.

| File | Contract |
| --- | --- |
| `moepie-darwin-<arch>.zip` | unpacks to `moepie.app`; passes `codesign --verify` and has the signing team of the app it replaces |
| `moepie-windows-<arch>.exe`, `moepie-linux-<arch>` | the desktop app as one file that can replace the old one |
| `moepie-cli-<os>-<arch>` (`.exe` on Windows) | the terminal build as one file |
| `SHA256SUMS` | covers all of them |

A preview must be marked as a prerelease on GitHub: that flag is all that keeps
0.1.x from installing it.

## Others

| What | Contract |
| --- | --- |
| `MAGPIE_*` environment variables | keep working; `MOEPIE_*` may be added beside them |
| `magpie://import?…` and `https://usemagpie.ai/import#…` | parsed locally; `moepie://` is added |
| Commands | names, arguments and exit codes of 0.1.x |
| Plugins | `@magpie-community/*` provider, tool and middleware packages |
| `magpie-bun` | the plugin host's process name, used in proxy rules |

## Deprecated

Nothing yet.
