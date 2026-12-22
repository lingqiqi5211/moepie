# Fixes to port from main

`next` left `main` at `53919f2f828bb29d7b38ab32612d90db43cdb12f`. Every fix that
lands on `main` after it gets a row here (R-OPS-05). No row may be `pending`
when a beta or the release goes out.

| Commit on main | Fixes | State: ported / not needed (why) / pending |
| --- | --- | --- |
| `75456ba9fe` (#54) | Codex device sign-in and independent workspace proxies | Pending T2-2. The [management contract](contracts/management.md#signing-in-to-a-provider) defines method selection, proxy choice, callback and cancellation. |
| `c47fe4c50c` (#55) | 0.1.x refuses a data folder that a newer version has upgraded | Nothing to port: it is the 0.1.x side of the upgrade. T1-7 writes `moepie-upgraded.json` as its last step, and a rollback restores the 0.1.x files before removing it. The format is in `docs/data-directory.md` on `main`. |
