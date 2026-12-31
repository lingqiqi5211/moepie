# Fixes to port from main

`next` left `main` at `53919f2f828bb29d7b38ab32612d90db43cdb12f`. Every fix that
lands on `main` after it gets a row here (R-OPS-05). No row may be `pending`
when a beta or the release goes out.

| Commit on main | Fixes | State: ported / not needed (why) / pending |
| --- | --- | --- |
| `75456ba9fe` (#54) | Codex device sign-in and independent workspace proxies | Pending T2-2. The [management contract](contracts/management.md#signing-in-to-a-provider) defines method selection, proxy choice, callback and cancellation. |
| `c47fe4c50c` (#55) | 0.1.x refuses a data folder that a newer version has upgraded | Nothing to port: it is the 0.1.x side of the upgrade. T1-7 writes `moepie-upgraded.json` as its last step, and a rollback restores the 0.1.x files before removing it. The format is in `docs/data-directory.md` on `main`. |
| `d75ee2f0c3` (#56) | An account switch and a quota read could wait on each other's locks and stop the gateway | Pending T2-5. The quota cache there must not hold its lock while it reads accounts; add a regression that switches an account during a quota read. |
| `0e01fa3de9` (#57) | China's 2027 public holidays in DeepSeek's peak hours | Ported with T1-6: `china_holidays` in `crates/moepie-core/src/pricing.rs` has the same dates and regression cases. |
| `84d0389ac7` (#66) | Windows permissions and other hardening | [File and directory permissions](subsystems/cli-coverage.md#windows-file-permissions) ported in `fs_store` and `moepie-win-acl`. The other changes in #66 remain pending. |
