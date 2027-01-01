# Fixes to port from main

`next` left `main` at `53919f2f828bb29d7b38ab32612d90db43cdb12f`. Every fix that
lands on `main` after it gets a row here (R-OPS-05). No row may be `pending`
when a beta or the release goes out.

| Commit on main | Fixes | State: ported / not needed (why) / pending |
| --- | --- | --- |
| `75456ba9fe` (#54) | Codex device sign-in and independent workspace proxies | The backend supports device sign-in and stores proxy choices by final workspace. `device_requires_no_listener_accepts_both_spellings_and_pending_responses` checks device approval and `codex_exports_report_every_position_and_keep_workspaces_separate` covers imported workspaces. Combined proxy, cancellation and import tests await integration in T2 item 22. T3 owns the [management flow](contracts/management.md#signing-in-to-a-provider) in the client. |
| `c47fe4c50c` (#55) | 0.1.x refuses a data folder that a newer version has upgraded | Nothing to port: it is the 0.1.x side of the upgrade. T1-7 writes `moepie-upgraded.json` as its last step, and a rollback restores the 0.1.x files before removing it. The format is in `docs/data-directory.md` on `main`. |
| `d75ee2f0c3` (#56) | An account switch and a quota read could wait on each other's locks and stop the gateway | Ported in T2-17. The quota store releases its lock before writing. Account discovery, vendor requests and ledger scans run outside the store lock. The loopback regression replaces a seat during a paused vendor reply and checks that the old card stays hidden. |
| `0e01fa3de9` (#57) | China's 2027 public holidays in DeepSeek's peak hours | Ported with T1-6: `china_holidays` in `crates/moepie-core/src/pricing.rs` has the same dates and regression cases. |
| `a5d208e51c` (#58) | A restricted gateway key could see usage from other callers in quota reports | Ported in T2-17. Restricted live and kept reports skip the usage ledger. Responses also strip routed totals, estimates and their explanations from saved cards. |
| `5c64318fd2` (#59) | External usage inflated the estimate for a shared quota window | Backend ported in T2-17. Estimates exclude drops attributable to outside use and flag low confidence. Tests cover a shared week with 30 local points and 70 outside points. Local session rows in the ledger count once. Desktop display belongs to T3 and reading external session files belongs to T4. |
| `76fac27219` (#60) | Keep account visibility separate across workspaces and tabs | Pending T3. Check each account's reveal control when switching workspaces and views. |
| `8dd5fde914` (#61) | Hide account names learned after the page loaded | Pending T3. Check every visible occurrence when a refresh supplies a new name. |
| `6d98377bed` (#62) | Run macOS checks without waiting for Apple hardware | Ported. `.github/workflows/ci.yml` runs the arm64 macOS job under iDroid on Linux. The hosted Mac job remains separate. |
| `f11dddc340` (#64) | Keep session groups and their time bounds when reopening a settled usage page | The gateway groups rows from SQLite. T2 item 22 still needs to integrate the test for millisecond bounds across days, pagination, rejected rows and swaps after reopening the ledger. |
| `4c257becbe` (#65) | Routing dashboard, peak and one-hour savings, draft edits | Peak pricing and draft validation are available. Pending T3 work includes the savings comparison, draft generation and retries, preserving edits across switches and identifying saved decision models outside the catalog. |
| `84d0389ac7` (#66) | Windows permissions and other hardening | [File and directory permissions](subsystems/cli-coverage.md#windows-file-permissions) ported in `fs_store` and `moepie-win-acl`. Pending backend checks include terminal and CSV output, process startup, private storage, provider and plugin requests. Desktop startup, agent tools and updates need separate checks when those features land. |
| `db13776f89` (#67) | Privacy filters and masking performance | Pending T5 with the masking runtime and its model. |
| `5b657d1901` (#68) | Gateway isolation, cooldowns, compaction, response handling and loop limits | Pending backend comparison and regression tests for caller scope, refusal handling, retry and recovery, model and endpoint choice, streams and accounting. MCP and library changes belong to T4. |
| `68d559e3de` (#69) | Copy `third_party` before downloading Go modules in Docker | No change needed. The Rust workspace does not build the Go module tree. |
| `26262e63c1` (#70) | Keep quota cards during refresh, show slow responses and fix address and number inputs | Pending T3 with the dashboard and settings forms. |
| `b50fe316f4` (#71) | Resize model limit fields and load allowance cards with Overview | Pending T3 for model settings and Overview, with Library loading feedback in T4. |

## Additional compatibility cases

| Reference | Behavior | Evidence |
| --- | --- | --- |
| `1934164ea1` (#33) | A brief vendor glitch could look like two resets in quota history | Ported with T2-5 F1-a. History discards a short excursion when the readings return to the same fixed window. |
| `033d72c31a` (`quota_stale.go`) | Google quota replicas could report an old window after a reset | Ported with T2-5 F1-a. For Gemini and Antigravity, an older replica cannot displace a newer active window read in the previous two hours. The guard uses the last card or history and updates model families that share the pool's bucket. |
| `033d72c31a` (`quota_pin.go`) | A quota card's account name could be ambiguous | Ported with T2-5 F1-a. A local card gets the same `pin` as `/v1/magpie/accounts` when exactly one account or key matches. Quota reads check each matching account by ID, including accounts that share a name. |
| `b50fe316f4` (`remote_quotas.go`, `cards_kept.go`) | Cached quota cards include local routing readings | Ported with T2-5 F1-a. `/quotas/cards` merges authorized local routing readings before filtering the response, without vendor requests. A failed read stays visible until a fresh observation succeeds. Legacy plan and balance cards require a current key digest and account name. Legacy service-plan tags stay in `quotas.json` and are excluded from the generic key-card inventory. |
| `b50fe316f4` (`planquota.go`, `key_allowance.go`, `balance.go`, `balance_history.go`, `remote_quotas.go`, `account_seats.go`) | T2-17 F1-b key plans, wallet readings, remote cards and duplicate seats | Authorized local quota reads handle vendor plans, sub2api and wallet history. Routing uses kept windows and refreshes them in the background, with a separate refresh after a quota refusal. Trusted local control can refresh peer cards and read peer quota history. Kept cards and the public history and refresh routes stay local. |
