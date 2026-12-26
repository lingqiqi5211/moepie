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
